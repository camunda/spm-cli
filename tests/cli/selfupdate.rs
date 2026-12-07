//! The update notice (`src/selfupdate.rs`): a debug build checks only when
//! `SPM_TEST_RELEASE_REPO` points it at a hermetic `file://` release repo.

use crate::common::{git_in, make_repo, Sandbox};
use std::process::Output;

const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// A release repo whose tags are `tags`; returns its URL.
fn release_repo(sb: &Sandbox, tags: &[&str]) -> String {
    let dir = sb.root.join("spm-releases");
    let url = make_repo(&dir, &[("README.md", "spm\n")]);
    for tag in tags {
        git_in(&dir, &["tag", tag]);
    }
    url
}

/// `spm <args>` with the check pointed at `repo`, outside CI and with no
/// channel or opt-out inherited from the host.
fn spm_checking(sb: &Sandbox, repo: &str, args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut cmd = sb.command(args);
    cmd.env("SPM_TEST_RELEASE_REPO", repo)
        .env_remove("CI")
        .env_remove("SPM_NO_UPDATE_CHECK")
        .env_remove("SPM_INSTALL_CHANNEL");
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.output().unwrap()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn cache_file(sb: &Sandbox) -> std::path::PathBuf {
    sb.spm_home.join("update-check.json")
}

#[test]
fn a_newer_release_is_noticed_on_stderr_without_changing_stdout_or_the_exit_code() {
    let sb = Sandbox::new();
    let repo = release_repo(&sb, &["v99.1.0", "v99.0.0", "v100.0.0-rc.1"]);
    let plain = sb.spm(&["list"]);
    let out = spm_checking(&sb, &repo, &["list"], &[]);

    assert_eq!(out.status.code(), plain.status.code());
    assert_eq!(out.stdout, plain.stdout);
    let err = stderr(&out);
    assert!(err.starts_with(&stderr(&plain)), "{err}");
    assert!(
        err.contains(&format!(
            "spm 99.1.0 is available (you have {CURRENT}). Update with:\n  gh release download \
             --repo camunda/spm-cli --pattern spm-"
        )),
        "{err}"
    );
    assert_eq!(err.matches("is available").count(), 1, "{err}");
}

#[test]
fn the_npm_launcher_channel_suggests_npm() {
    let sb = Sandbox::new();
    let repo = release_repo(&sb, &["v99.0.0"]);
    let out = spm_checking(&sb, &repo, &["list"], &[("SPM_INSTALL_CHANNEL", "npm")]);
    assert!(
        stderr(&out).contains("Update with:\n  npm i -g @camunda8/spm@latest\n"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn no_notice_when_this_is_the_newest_release() {
    let sb = Sandbox::new();
    let repo = release_repo(&sb, &[&format!("v{CURRENT}"), "v99.0.0-rc.1", "99.0.0"]);
    let out = spm_checking(&sb, &repo, &["list"], &[]);
    assert!(!stderr(&out).contains("is available"), "{}", stderr(&out));
    let cache = std::fs::read_to_string(cache_file(&sb)).unwrap();
    assert!(
        cache.contains(&format!("\"latest\": \"{CURRENT}\"")),
        "{cache}"
    );
}

#[test]
fn a_fresh_cache_answers_without_the_network_and_a_failure_is_cached() {
    let sb = Sandbox::new();
    let repo = release_repo(&sb, &["v99.0.0"]);
    assert!(stderr(&spm_checking(&sb, &repo, &["list"], &[])).contains("spm 99.0.0"));

    // The remote is gone: a fresh cache still answers.
    let moved = sb.root.join("spm-releases-moved");
    std::fs::rename(sb.root.join("spm-releases"), &moved).unwrap();
    assert!(stderr(&spm_checking(&sb, &repo, &["list"], &[])).contains("spm 99.0.0"));

    // A stale cache is refreshed; the failure is silent and cached.
    std::fs::write(
        cache_file(&sb),
        "{\"checkedAt\": 0, \"latest\": \"99.0.0\"}\n",
    )
    .unwrap();
    let failed = spm_checking(&sb, &repo, &["list"], &[]);
    assert!(
        !stderr(&failed).contains("is available"),
        "{}",
        stderr(&failed)
    );
    let cache = std::fs::read_to_string(cache_file(&sb)).unwrap();
    assert!(cache.contains("\"latest\": null"), "{cache}");

    // ...so the restored remote is not asked again until the cache is stale.
    std::fs::rename(&moved, sb.root.join("spm-releases")).unwrap();
    let cached = spm_checking(&sb, &repo, &["list"], &[]);
    assert!(
        !stderr(&cached).contains("is available"),
        "{}",
        stderr(&cached)
    );
}

/// Extra environment variables of a run.
type Env<'a> = &'a [(&'a str, &'a str)];

#[test]
fn silenced_runs_neither_check_nor_notice() {
    let sb = Sandbox::new();
    let repo = release_repo(&sb, &["v99.0.0"]);
    let silenced: [(&[&str], Env); 9] = [
        (&["list"], &[("CI", "true")]),
        (&["list"], &[("CI", "")]),
        (&["list"], &[("CI", "false")]),
        (&["list"], &[("SPM_NO_UPDATE_CHECK", "1")]),
        (&["list", "--json"], &[]),
        (&["status", "--json"], &[]),
        (&["install", "--locked"], &[]),
        (&["doctor"], &[]),
        (&["doctor", "--online", "--json"], &[]),
    ];
    for (args, env) in silenced {
        let out = spm_checking(&sb, &repo, args, env);
        assert!(!stderr(&out).contains("is available"), "{args:?} {env:?}");
        assert!(!cache_file(&sb).exists(), "{args:?} {env:?} checked");
    }
}

#[test]
fn a_machine_policy_denying_the_release_repo_skips_the_check() {
    let sb = Sandbox::new();
    let repo = release_repo(&sb, &["v99.0.0"]);
    let policy = sb.root.join("policy.json");
    std::fs::write(&policy, "{\"allowedSources\": [\"github.com/acme/*\"]}\n").unwrap();
    let policy = policy.to_str().unwrap();
    let out = spm_checking(&sb, &repo, &["list"], &[("SPM_POLICY", policy)]);
    assert!(!stderr(&out).contains("is available"), "{}", stderr(&out));
    let cache = std::fs::read_to_string(cache_file(&sb)).unwrap();
    assert!(cache.contains("\"latest\": null"), "{cache}");
}
