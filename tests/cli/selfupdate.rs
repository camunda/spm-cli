//! The update notice (`src/selfupdate.rs`): a debug build checks only when
//! `SPM_TEST_RELEASE_REPO` points it at a hermetic `file://` release repo.

use crate::common::{git_in, make_repo, Sandbox};
use std::process::{Command, Output};

const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// A command that checks for updates (it contacts remotes anyway).
const CHECKING: &[&str] = &["outdated"];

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

/// The command waits for the check far longer than any test, so a missing
/// notice is never a slow git.
fn checking_command(sb: &Sandbox, repo: &str, args: &[&str]) -> Command {
    let mut cmd = sb.command(args);
    cmd.env("SPM_TEST_RELEASE_REPO", repo)
        .env("SPM_TEST_CHECK_WAIT", "600")
        .env_remove("CI")
        .env_remove("SPM_NO_UPDATE_CHECK")
        .env_remove("SPM_INSTALL_CHANNEL");
    cmd
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn a_newer_release_is_noticed_on_stderr_without_changing_stdout_or_the_exit_code() {
    let sb = Sandbox::new();
    let repo = release_repo(&sb, &["v99.1.0", "v99.0.0", "v100.0.0-rc.1"]);
    let plain = sb.spm(CHECKING);
    let out = spm_checking(&sb, &repo, CHECKING, &[]);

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
    let out = spm_checking(&sb, &repo, CHECKING, &[("SPM_INSTALL_CHANNEL", "npm")]);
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
    let out = spm_checking(&sb, &repo, CHECKING, &[]);
    assert!(!stderr(&out).contains("is available"), "{}", stderr(&out));
}

/// Extra environment variables of a run.
type Env<'a> = &'a [(&'a str, &'a str)];

/// Commands that stay offline (or quiet) and silenced environments never
/// check: the release repo would announce a newer version to any that did.
#[test]
fn silenced_runs_never_notice() {
    let sb = Sandbox::new();
    let repo = release_repo(&sb, &["v99.0.0"]);
    let silenced: [(&[&str], Env); 11] = [
        (CHECKING, &[("CI", "true")]),
        (CHECKING, &[("CI", "")]),
        (CHECKING, &[("CI", "false")]),
        (CHECKING, &[("SPM_NO_UPDATE_CHECK", "1")]),
        (&["list"], &[]),
        (&["status"], &[]),
        (&["doctor"], &[]),
        (&["outdated", "--json"], &[]),
        (&["install", "--locked"], &[]),
        (&["doctor", "--online", "--json"], &[]),
        (&["init"], &[]),
    ];
    for (args, env) in silenced {
        let out = spm_checking(&sb, &repo, args, env);
        assert!(!stderr(&out).contains("is available"), "{args:?} {env:?}");
    }
}

#[test]
fn a_machine_policy_denying_the_release_repo_skips_the_check() {
    let sb = Sandbox::new();
    let repo = release_repo(&sb, &["v99.0.0"]);
    let policy = sb.root.join("policy.json");
    std::fs::write(&policy, "{\"allowedSources\": [\"github.com/acme/*\"]}\n").unwrap();
    let policy = policy.to_str().unwrap();
    let out = spm_checking(&sb, &repo, CHECKING, &[("SPM_POLICY", policy)]);
    assert!(!stderr(&out).contains("is available"), "{}", stderr(&out));
}

/// A git that does not answer cannot hold the command: spm exits after its
/// short wait and leaves git to finish on its own. The release repo's
/// transport is a helper that opens `gate`, announces itself through `ready`,
/// then blocks reading `gate` until the test closes it once spm has exited.
#[cfg(unix)]
#[test]
fn a_git_that_does_not_answer_cannot_hold_the_command() {
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::mpsc;
    use std::time::Duration;
    let sb = Sandbox::new();
    let (ready, gate) = (sb.root.join("ready"), sb.root.join("gate"));
    for fifo in [&ready, &gate] {
        assert!(Command::new("mkfifo").arg(fifo).status().unwrap().success());
    }
    let helper = sb.root.join("helper.sh");
    std::fs::write(
        &helper,
        format!(
            "#!/bin/sh\nexec 4<'{}' 3>'{}'\nexec cat <&4 >/dev/null\n",
            gate.display(),
            ready.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (opened, is_open) = mpsc::channel();
    let (closed, helper_gone) = mpsc::channel();
    std::thread::spawn(move || {
        let mut held = std::fs::File::open(ready).unwrap();
        opened.send(()).unwrap();
        let _ = closed.send(held.read_to_end(&mut Vec::new()).is_ok());
    });
    // The test holds the gate's only write end (opened read-write, so the open
    // does not wait for the helper): the helper's `cat` blocks reading it until
    // the test drops it, however the test ends.
    let release = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&gate)
        .unwrap();
    let plain = sb.spm(CHECKING);
    let child = checking_command(&sb, &format!("ext::{}", helper.display()), CHECKING)
        .env("SPM_TEST_CHECK_WAIT", "1")
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "protocol.ext.allow")
        .env("GIT_CONFIG_VALUE_0", "always")
        .spawn_output();
    let bound = Duration::from_secs(60);
    is_open
        .recv_timeout(bound)
        .expect("the check never started");
    let out = child
        .recv_timeout(bound)
        .expect("the check held the command");
    assert_eq!(
        helper_gone.try_recv(),
        Err(mpsc::TryRecvError::Empty),
        "the helper did not block: spm had nothing to wait for"
    );
    // Released, the git spm left behind finishes on its own.
    drop(release);
    assert_eq!(helper_gone.recv_timeout(bound), Ok(true));
    assert_eq!(out.status.code(), plain.status.code());
    assert_eq!(out.stdout, plain.stdout);
    assert!(!stderr(&out).contains("is available"), "{}", stderr(&out));
}

/// Runs a command on a thread, so the test can bound how long it waits.
#[cfg(unix)]
trait SpawnOutput {
    fn spawn_output(&mut self) -> std::sync::mpsc::Receiver<Output>;
}

#[cfg(unix)]
impl SpawnOutput for Command {
    fn spawn_output(&mut self) -> std::sync::mpsc::Receiver<Output> {
        let child = self
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(child.wait_with_output().unwrap());
        });
        rx
    }
}
