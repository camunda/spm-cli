//! The update notice (`src/selfupdate.rs`): a debug build checks only when
//! `SPM_TEST_RELEASE_REPO` points it at a hermetic `file://` release repo.

use crate::common::{git_in, make_repo, Sandbox};
#[cfg(unix)]
use std::path::Path;
#[cfg(unix)]
use std::process::{Child, Stdio};
use std::process::{Command, Output};
#[cfg(unix)]
use std::sync::mpsc;
#[cfg(unix)]
use std::time::Duration;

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
    let mut cmd = checking_command(sb, repo, args);
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.output().unwrap()
}

fn checking_command(sb: &Sandbox, repo: &str, args: &[&str]) -> Command {
    let mut cmd = sb.command(args);
    cmd.env("SPM_TEST_RELEASE_REPO", repo)
        .env_remove("CI")
        .env_remove("SPM_NO_UPDATE_CHECK")
        .env_remove("SPM_INSTALL_CHANNEL");
    cmd
}

#[cfg(unix)]
fn mkfifo(path: &Path) {
    assert!(Command::new("mkfifo").arg(path).status().unwrap().success());
}

/// The output of `child` once it exits, or `None` (and it is killed) when it
/// is still running after a bound far past the check's deadline.
#[cfg(unix)]
fn exited(child: Child) -> Option<Output> {
    let pid = child.id().to_string();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    match rx.recv_timeout(Duration::from_secs(60)) {
        Ok(out) => Some(out.unwrap()),
        Err(_) => {
            let _ = Command::new("kill").args(["-KILL", &pid]).status();
            None
        }
    }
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

/// A run that cannot record its check (the cache path is a directory here)
/// does not check at all: it would otherwise check, and delay the command, on
/// every run.
#[test]
fn a_cache_that_cannot_be_saved_skips_the_check() {
    let sb = Sandbox::new();
    let repo = release_repo(&sb, &["v99.0.0"]);
    std::fs::create_dir_all(cache_file(&sb)).unwrap();
    let out = spm_checking(&sb, &repo, &["list"], &[]);
    assert!(!stderr(&out).contains("is available"), "{}", stderr(&out));
}

/// The cache is read off the command's thread, under the deadline: a cache
/// file that blocks (a FIFO here, a hung network home) cannot hold the command.
#[cfg(unix)]
#[test]
fn a_cache_file_that_blocks_cannot_hold_the_command() {
    let sb = Sandbox::new();
    let repo = release_repo(&sb, &["v99.0.0"]);
    std::fs::create_dir_all(&sb.spm_home).unwrap();
    mkfifo(&cache_file(&sb));
    let plain = sb.spm(&["list"]);
    let child = checking_command(&sb, &repo, &["list"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let out = exited(child).expect("the update cache held the command");
    assert_eq!(out.status.code(), plain.status.code());
    assert_eq!(out.stdout, plain.stdout);
    assert!(!stderr(&out).contains("is available"), "{}", stderr(&out));
}

/// Under a source policy, an HTTP check first asks git whether redirects stay
/// off for the URL; that preflight is bounded and killed like the check
/// itself, so a git config that blocks (an include of a FIFO here) can neither
/// hold the command nor outlive it. The test holds the FIFO's write end (open
/// only once the preflight reads it) and writes comment lines until the reader
/// is gone.
#[cfg(unix)]
#[test]
fn a_git_config_that_blocks_cannot_outlive_the_command() {
    use std::io::Write;
    let sb = Sandbox::new();
    let fifo = sb.root.join("included");
    mkfifo(&fifo);
    std::fs::write(
        sb.home.join(".gitconfig"),
        format!("[include]\n\tpath = {}\n", fifo.display()),
    )
    .unwrap();
    let policy = sb.root.join("policy.json");
    std::fs::write(&policy, "{\"allowedSources\": [\"127.0.0.1:9/*\"]}\n").unwrap();
    let (opened, is_open) = mpsc::channel();
    let (closed, reader_gone) = mpsc::channel();
    std::thread::spawn(move || {
        let mut held = std::fs::OpenOptions::new().write(true).open(fifo).unwrap();
        opened.send(()).unwrap();
        while held.write_all(b"# spm\n").is_ok() {}
        closed.send(()).unwrap();
    });
    let child = checking_command(&sb, "http://127.0.0.1:9/camunda/spm-cli.git", &["list"])
        .env("SPM_POLICY", &policy)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let wait = Duration::from_secs(60);
    is_open
        .recv_timeout(wait)
        .expect("the preflight never read the config");
    let out = exited(child).expect("git config held the command");
    assert!(!stderr(&out).contains("is available"), "{}", stderr(&out));
    reader_gone
        .recv_timeout(wait)
        .expect("git config outlived the command");
}

/// `spm list` whose check's helper holds a FIFO open, signalled with
/// `signal` once the helper holds it (a check `timeout` seconds long; `ignored`
/// is inherited as ignored, as under `nohup`): spm's output, and whether the
/// FIFO then reached EOF (every process holding it is dead).
#[cfg(unix)]
fn signalled_mid_check(signal: &str, timeout: &str, ignored: Option<&str>) -> (Output, bool) {
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;
    let sb = Sandbox::new();
    let fifo = sb.root.join("held");
    mkfifo(&fifo);
    let helper = sb.root.join("helper.sh");
    std::fs::write(
        &helper,
        format!(
            "#!/bin/sh\nexec 3>'{}'\nexec tail -f /dev/null\n",
            fifo.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (opened, is_open) = mpsc::channel();
    let (closed, eof) = mpsc::channel();
    std::thread::spawn(move || {
        let mut held = std::fs::File::open(fifo).unwrap();
        opened.send(()).unwrap();
        let _ = closed.send(held.read_to_end(&mut Vec::new()).is_ok());
    });
    let mut spm = checking_command(&sb, &format!("ext::{}", helper.display()), &["list"]);
    spm.env("SPM_TEST_CHECK_TIMEOUT", timeout)
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "protocol.ext.allow")
        .env("GIT_CONFIG_VALUE_0", "always")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(ignored) = ignored {
        // `sh` ignores it, then becomes spm, which inherits the disposition.
        let mut sh = Command::new("sh");
        sh.args(["-c", &format!("trap '' {ignored}; exec \"$0\" \"$@\"")])
            .arg(spm.get_program())
            .args(spm.get_args())
            .current_dir(spm.get_current_dir().unwrap())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (key, value) in spm.get_envs() {
            match value {
                Some(value) => sh.env(key, value),
                None => sh.env_remove(key),
            };
        }
        spm = sh;
    }
    let child = spm.spawn().unwrap();
    let ready = is_open.recv_timeout(Duration::from_secs(60));
    let signalled = Command::new("kill")
        .args([&format!("-{signal}"), &child.id().to_string()])
        .status()
        .unwrap();
    let out = exited(child).expect("spm outlived its signal and its check");
    assert_eq!(ready, Ok(()), "the helper never opened the FIFO");
    assert!(signalled.success());
    (out, eof.recv_timeout(Duration::from_secs(30)) == Ok(true))
}

/// Interrupting spm kills the check's git and the helpers it spawned, though
/// they run in a process group of their own (out of the terminal's Ctrl-C):
/// spm forwards every signal that would end it, then dies of it as before.
/// The check's deadline is far past the test's bound.
#[cfg(unix)]
#[test]
fn a_terminating_signal_kills_the_check_in_flight() {
    use std::os::unix::process::ExitStatusExt;
    for (signal, number) in [("INT", 2), ("TERM", 15), ("HUP", 1), ("QUIT", 3)] {
        let (out, killed) = signalled_mid_check(signal, "600", None);
        assert_eq!(
            out.status.signal(),
            Some(number),
            "{signal}: {}",
            stderr(&out)
        );
        assert!(killed, "{signal}: the check's helper outlived spm");
    }
}

/// A signal spm inherited as ignored (`nohup`, `trap ''`) stays ignored: spm
/// does not die of it, and the check still ends at its deadline, its
/// helpers killed.
#[cfg(unix)]
#[test]
fn an_ignored_signal_stays_ignored_during_a_check() {
    use std::os::unix::process::ExitStatusExt;
    let (out, killed) = signalled_mid_check("INT", "3", Some("INT"));
    // It ran to its end (no ai.json here), as without the signal.
    assert_eq!(out.status.signal(), None, "{}", stderr(&out));
    assert!(
        stderr(&out).contains("no ai.json found"),
        "{}",
        stderr(&out)
    );
    assert!(killed, "the check's helper outlived its deadline");
}
