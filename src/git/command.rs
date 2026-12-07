//! Spawning `git`: the hardened base command (C locale, no prompts, no
//! redirects under a source policy), failure capture, and the option-injection
//! guard every remote entry point applies to its arguments.

#[cfg(unix)]
use super::group;
#[cfg(windows)]
use super::job;
use anyhow::{bail, Context, Result};
use std::fmt;
use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// A failed `git` invocation. Keeps stderr so callers can tell a connection or
/// authentication failure (worth retrying over another protocol) from a genuine
/// "not found" error. `remote` records whether the failing command actually
/// contacted the remote (`ls-remote`, `fetch`): only a *remote-stage* failure
/// is eligible for connectivity classification, so a local `init`,
/// `remote set-url`, or `checkout` error whose stderr happens to contain a
/// connectivity marker (e.g. "no such file or directory") is never mistaken for
/// a remote reachability failure and retried over the other protocol.
#[derive(Debug)]
pub(super) struct GitFailure {
    pub(super) args: String,
    pub(super) stderr: String,
    pub(super) remote: bool,
}

impl fmt::Display for GitFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "git {} failed: {}", self.args, self.stderr)
    }
}

impl std::error::Error for GitFailure {}

/// Run `git` with the given args, returning trimmed stdout. Errors on non-zero exit.
///
/// SSH remotes (`git@host:org/repo.git`, `ssh://…`) work transparently through
/// the user's ssh-agent/keys. `GIT_TERMINAL_PROMPT=0` stops git from blocking on
/// an interactive username/password prompt for private repos — credential
/// helpers and ssh-agent still supply auth non-interactively; only the hanging
/// TTY fallback is disabled, so auth failures surface as errors instead of hangs.
pub(super) fn git_command(args: &[&str]) -> Command {
    let mut cmd = Command::new("git");
    // `core.longpaths=true` lets git on Windows write paths longer than the
    // legacy 260-char MAX_PATH (deep object/checkout paths under the store).
    // The setting is a no-op on other platforms.
    cmd.args(["-c", "core.longpaths=true"]);
    // Under a source policy, git must not follow HTTP redirects: the policy
    // judged the URL spm handed over, and a redirect (a transferred repo, a
    // hostile server) would land on a host or namespace it never checked.
    if crate::policy::restricts() {
        cmd.args(["-c", "http.followRedirects=false"]);
    }
    cmd.args(args);
    cmd.env("GIT_TERMINAL_PROMPT", "0");
    // Pin git (and the ssh/curl helpers it spawns) to the C locale so failure
    // diagnostics are stable English text. The connectivity/auth classifier
    // (`CONNECTIVITY_MARKERS`) matches those messages verbatim; without this a
    // localized host would emit translated stderr, the markers would miss, and
    // `--protocol-fallback` would give up instead of retrying over the other
    // protocol. `LC_ALL` overrides every other locale category and `LANGUAGE`;
    // clearing `LANGUAGE` defends against gettext ignoring `LC_ALL` when it is
    // set.
    cmd.env("LC_ALL", "C");
    cmd.env_remove("LANGUAGE");
    cmd
}

pub(super) fn git(args: &[&str], cwd: Option<&Path>) -> Result<String> {
    run_git(&[], args, cwd, false)
}

/// Like [`git`], but tags any failure as a *remote-stage* failure so the
/// transport fallback classifier may consider it (see
/// [`is_connectivity_failure`](super::transport::is_connectivity_failure)).
/// Use only for commands that actually contact the remote — `ls-remote` and
/// `fetch` — never for local store/config steps.
/// `url` is the remote being contacted (for `fetch`, what `origin` points at).
pub(super) fn git_remote(url: &str, args: &[&str], cwd: Option<&Path>) -> Result<String> {
    let pin = redirect_pin(url, |mut cmd| {
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        let out = cmd.output().context("failed to spawn `git config`")?;
        Ok(out
            .status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned()))
    })?;
    let pin: Vec<&str> = pin.iter().map(String::as_str).collect();
    run_git(&pin, args, cwd, true)
}

/// Under a source policy, make sure git won't follow HTTP redirects (or
/// dumb-HTTP `http-alternates`, which git gates on the same setting) for `url`.
///
/// The generic `-c http.followRedirects=false` from [`git_command`] loses to a
/// URL-scoped `http.<url>.followRedirects` in the user's git config, because
/// git applies the most specific URL match. So pin the key for this exact URL
/// (no config entry can match it more specifically, and command-line config
/// wins ties), then ask git for the value it will actually use and refuse
/// unless it is `false` — that also covers a URL `-c` can't carry (one with
/// `=`, which ends a `-c` key). `run` runs that `git config` (its stdout, or
/// `None` when it failed). Returns the extra `-c` arguments to pass.
fn redirect_pin(
    url: &str,
    run: impl FnOnce(Command) -> Result<Option<String>>,
) -> Result<Vec<String>> {
    let http = url.split_once("://").is_some_and(|(scheme, _)| {
        matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https")
    });
    if !http || !crate::policy::restricts() {
        return Ok(Vec::new());
    }
    let mut pin = Vec::new();
    if !url.contains('=') {
        pin.push("-c".to_string());
        pin.push(format!("http.{url}.followRedirects=false"));
    }
    let mut args: Vec<&str> = pin.iter().map(String::as_str).collect();
    args.extend([
        "config",
        "--bool",
        "--get-urlmatch",
        "http.followRedirects",
        url,
    ]);
    let value = run(git_command(&args))?;
    if value.as_deref().map(str::trim) != Some("false") {
        bail!(
            "refusing to contact {url}: a source policy is in force, but git config enables \
             `http.followRedirects` for this URL and spm can't override it; remove that setting \
             (see `git config --get-urlmatch http.followRedirects {url}`)"
        );
    }
    Ok(pin)
}

pub(super) fn run_git(
    pre: &[&str],
    args: &[&str],
    cwd: Option<&Path>,
    remote: bool,
) -> Result<String> {
    let full: Vec<&str> = pre.iter().chain(args).copied().collect();
    let mut cmd = git_command(&full);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let out = cmd
        .output()
        .with_context(|| format!("failed to spawn `git {}`", args.join(" ")))?;
    if !out.status.success() {
        return Err(GitFailure {
            args: args.join(" "),
            stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
            remote,
        }
        .into());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Like [`git_remote`] (run without a working directory), but bounded: every
/// git it runs (the redirect preflight included) is killed when they have not
/// all finished within `timeout`, so a hung connection or config can never
/// hold the caller, nor outlive it. Its stderr is discarded: callers only need
/// success and stdout.
pub(super) fn git_remote_within(url: &str, args: &[&str], timeout: Duration) -> Result<String> {
    let deadline = Instant::now() + timeout;
    let left = || deadline.saturating_duration_since(Instant::now());
    let pin = redirect_pin(url, |cmd| {
        let (status, out) = run_within(cmd, "config", left())?;
        Ok(status.success().then_some(out))
    })?;
    let full: Vec<&str> = pin
        .iter()
        .map(String::as_str)
        .chain(args.iter().copied())
        .collect();
    let what = args.join(" ");
    let (status, out) = run_within(git_command(&full), &what, left())?;
    if !status.success() {
        bail!("git {what} failed ({status})");
    }
    Ok(out.trim().to_string())
}

/// Run `cmd` (`git <what>`) as a [`Tree`], killed when it has not finished
/// within `timeout`: its exit status and stdout.
fn run_within(mut cmd: Command, what: &str, timeout: Duration) -> Result<(ExitStatus, String)> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut tree = Tree::spawn(cmd).with_context(|| format!("failed to spawn `git {what}`"))?;
    let pid = tree.child.id();
    let mut stdout = tree
        .child
        .stdout
        .take()
        .context("git's stdout was not captured")?;
    let (tx, rx) = mpsc::channel();
    // Waits for git to exit while another thread drains its stdout, so the
    // timeout bounds the exit, not only the output (git may close stdout
    // early, then hang); then for the output, keeping git registered and
    // unreaped meanwhile, so its group (a helper still holding the pipe) can
    // still be killed; then reaps it. Never joined: a helper outliving even a
    // kill (one that left the group) cannot block the caller.
    let waiter = std::thread::Builder::new().spawn(move || {
        let (read_tx, read) = mpsc::channel();
        // Without this thread `read` reports the output lost.
        let _ = std::thread::Builder::new().spawn(move || {
            let mut out = String::new();
            let _ = read_tx.send(stdout.read_to_string(&mut out).map(|_| out));
        });
        let out = tree
            .exited()
            .and_then(|()| read.recv().map_err(std::io::Error::other)?);
        let done = tree
            .release()
            .and_then(|status| out.map(|out| (status, out)));
        let _ = tx.send(done);
    });
    // Without the waiter the `Tree` it took is dropped: killed and reaped.
    waiter.with_context(|| format!("failed to wait for `git {what}`"))?;
    match rx.recv_timeout(timeout) {
        Ok(done) => done.with_context(|| format!("failed to run `git {what}`")),
        Err(_) => {
            kill_live(pid);
            bail!("git {what} timed out after {timeout:?}");
        }
    }
}

/// The bounded gits still running. Registering, unregistering + reaping and
/// killing each hold it, briefly (never across a launch, which may stall),
/// so a kill never signals a git already reaped (whose pid may be reused).
struct Live {
    gits: Vec<Registered>,
}

/// Whether spm gave up on its bounded gits. Set before an abandonment takes
/// [`LIVE`], read by a spawner after it registered its git: either the
/// abandonment sees the git registered, or the spawner sees the flag and
/// kills the git itself.
static ABANDONED: AtomicBool = AtomicBool::new(false);

/// A bounded git: its pid and, on Windows, its job ([`job::Job::id`], open
/// while registered: its [`Tree`] closes it only once unregistered).
struct Registered {
    pid: u32,
    #[cfg(windows)]
    job: usize,
}

static LIVE: Mutex<Live> = Mutex::new(Live { gits: Vec::new() });

fn live() -> MutexGuard<'static, Live> {
    LIVE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Give up on every bounded git still running (`git_remote_within`), killing
/// it with its helpers, and refuse to start more: spm is about to exit.
pub fn abandon_remotes() {
    ABANDONED.store(true, Ordering::SeqCst);
    let live = live();
    // Launches not registered yet included, stalled ones too.
    #[cfg(unix)]
    group::abandon();
    for git in &live.gits {
        kill_tree(git);
    }
}

/// Kill the bounded git `pid` with its helpers, unless it was already reaped
/// (its pid may be reused): it is still in [`LIVE`] until then.
fn kill_live(pid: u32) {
    let live = live();
    if let Some(git) = live.gits.iter().find(|git| git.pid == pid) {
        kill_tree(git);
    }
}

/// Kill a git and every process it spawned: on Unix the process group it
/// leads (see `group`), on Windows its job (see `job`; a console Ctrl-C
/// reaches every process there anyway). Only for one in [`LIVE`], so not yet
/// reaped.
fn kill_tree(git: &Registered) {
    #[cfg(unix)]
    if let Ok(pid) = i32::try_from(git.pid) {
        group::kill_group(pid);
    }
    #[cfg(windows)]
    job::kill(git.job);
}

/// A git spm may give up on, registered in [`LIVE`] until reaped.
/// One dropped unreleased (no thread could be started to wait for it) is
/// killed and reaped.
struct Tree {
    child: Child,
    /// Its group, registered for the signal handlers (Unix): a git is not
    /// started without one.
    #[cfg(unix)]
    group: Option<group::Slot>,
    /// Its job (Windows): every process it spawns is in it, killed when the
    /// job is closed.
    #[cfg(windows)]
    job: Option<job::Job>,
    released: bool,
}

impl Tree {
    fn spawn(mut cmd: Command) -> std::io::Result<Tree> {
        let abandoned = || std::io::Error::other("spm is exiting: git not started");
        if ABANDONED.load(Ordering::SeqCst) {
            return Err(abandoned());
        }
        #[cfg(unix)]
        let group = group::Slot::reserve()
            .ok_or_else(|| std::io::Error::other("too many gits running: no process group free"))?;
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
            let launch = group.launch();
            // SAFETY: runs in the forked child after std's `setpgid`, so the
            // child leads its group; `publish` is async-signal-safe.
            unsafe { cmd.pre_exec(move || launch.publish()) };
        }
        #[cfg(windows)]
        job::contain_spm()?;
        #[cfg(windows)]
        let job = job::Job::new()?;
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut cmd, job::SUSPENDED);
        #[cfg(unix)]
        let child = cmd.spawn()?;
        #[cfg(windows)]
        let mut child = cmd.spawn()?;
        #[cfg(unix)]
        group.hold(child.id());
        #[cfg(windows)]
        if let Err(err) = job.adopt(&child) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(err);
        }
        live().gits.push(Registered {
            pid: child.id(),
            #[cfg(windows)]
            job: job.id(),
        });
        let tree = Tree {
            child,
            #[cfg(unix)]
            group: Some(group),
            #[cfg(windows)]
            job: Some(job),
            released: false,
        };
        if ABANDONED.load(Ordering::SeqCst) {
            // Dropped unreleased: killed and reaped.
            return Err(abandoned());
        }
        Ok(tree)
    }

    /// Wait for git to exit, leaving it registered and unreaped: until
    /// reaped, its pid (and group id) cannot be reused — on Unix it is waited
    /// for without reaping, on Windows the `Child` keeps its handle open.
    fn exited(&mut self) -> std::io::Result<()> {
        #[cfg(unix)]
        group::exited(self.child.id())?;
        #[cfg(windows)]
        self.child.wait()?;
        Ok(())
    }

    /// Unregister and reap git together (it has exited, or is being given up
    /// on): nothing can signal its pid once reused. What it left running is
    /// killed first — on Unix its group (git, unreaped, still names it), on
    /// Windows by closing its job — as nothing could reach it afterwards.
    fn release(&mut self) -> std::io::Result<ExitStatus> {
        self.released = true;
        let mut live = live();
        let pid = self.child.id();
        live.gits.retain(|git| git.pid != pid);
        #[cfg(unix)]
        if let Ok(group) = i32::try_from(pid) {
            group::kill_group(group);
        }
        #[cfg(unix)]
        drop(self.group.take());
        let status = self.child.wait();
        #[cfg(windows)]
        drop(self.job.take());
        status
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        if !self.released {
            kill_live(self.child.id());
            let _ = self.exited();
            let _ = self.release();
        }
    }
}

/// Reject a value that git could misinterpret as a command-line option.
///
/// Repository URLs and refspecs come straight from (possibly hostile) manifests
/// and are passed to `git` as positional arguments. git parses with getopt, which
/// treats **any** argument beginning with `-` as an option no matter where it sits
/// on the line — so a value like `--upload-pack=touch /tmp/pwned` would run an
/// attacker-chosen command instead of being read as a repository or ref. No
/// legitimate URL or git ref name begins with `-`, so refusing that shape at
/// every remote entry point (`ls_remote`, `remote_ref_names`, `default_branch`,
/// `fetch_commit`) closes option injection for every caller (root,
/// nested/transitive, and plugin specs alike), independent of the git version.
pub(super) fn reject_option_like(kind: &str, value: &str) -> Result<()> {
    if value.starts_with('-') {
        bail!(
            "refusing to pass option-like {kind} `{value}` to git: values beginning with `-` \
             could be misinterpreted as git options"
        );
    }
    Ok(())
}

/// The installed git's version line (e.g. `git version 2.45.1`), or why git
/// could not be run.
pub fn version() -> Result<String> {
    git(&["--version"], None)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An `ext::` remote whose helper runs `script` (then hangs), in a fresh
    /// scratch dir; returns the dir and the URL.
    #[cfg(unix)]
    fn hanging_remote(script: &str) -> (std::path::PathBuf, String) {
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::testutil::scratch_path("spm-hanging-remote");
        std::fs::create_dir_all(&dir).unwrap();
        let helper = dir.join("helper.sh");
        std::fs::write(
            &helper,
            format!("#!/bin/sh\n{script}\nexec tail -f /dev/null\n"),
        )
        .unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
        let url = format!("ext::{}", helper.display());
        (dir, url)
    }

    #[cfg(unix)]
    fn ls_remote_args(url: &str) -> [&str; 4] {
        ["-c", "protocol.ext.allow=always", "ls-remote", url]
    }

    /// A git that does not finish in time is given up on, whenever it got
    /// stuck (its helper's startup included).
    #[cfg(unix)]
    #[test]
    fn a_hung_git_times_out() {
        let (dir, url) = hanging_remote("");
        let err =
            git_remote_within(&url, &ls_remote_args(&url), Duration::from_millis(200)).unwrap_err();
        assert!(err.to_string().contains("timed out"), "{err:#}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// With every group slot taken, a git is not started at all rather than
    /// in spm's group, where a timeout or an interruption would leave its
    /// helpers running. Its helper would record that it ran.
    #[cfg(unix)]
    #[test]
    fn a_git_without_a_group_slot_is_not_started() {
        let dir = crate::testutil::scratch_path("spm-no-slot");
        std::fs::create_dir_all(&dir).unwrap();
        let ran = dir.join("ran");
        let (helper_dir, url) = hanging_remote(&format!("touch '{}'", ran.display()));
        group::slots_full_on_this_thread();
        let err =
            git_remote_within(&url, &ls_remote_args(&url), Duration::from_secs(5)).unwrap_err();
        assert!(
            format!("{err:#}").contains("no process group free"),
            "{err:#}"
        );
        assert!(!ran.exists(), "git was started without a group");
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_dir_all(&helper_dir).unwrap();
    }

    /// Starts a helper outliving its git on Windows (a `ping` that `cmd`
    /// starts in the background before exiting), ends the git with `end` once
    /// it has exited, and returns whether the helper then died. The helper
    /// holds the stdout pipe, which reaches EOF only once every process
    /// holding it is dead; every wait is bounded.
    #[cfg(windows)]
    fn helper_killed_by(end: fn(&mut Tree)) -> bool {
        use std::io::BufRead;
        const BOUND: Duration = Duration::from_secs(60);
        let mut cmd = Command::new("cmd");
        cmd.args(["/d", "/c", "start /b ping -n 600 127.0.0.1"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut tree = Tree::spawn(cmd).unwrap();
        let pid = tree.child.id();
        let out = tree.child.stdout.take().unwrap();
        let (read_tx, read) = mpsc::channel();
        std::thread::spawn(move || {
            let mut out = std::io::BufReader::new(out);
            let mut line = String::new();
            while line.trim().is_empty() {
                line.clear();
                if out.read_line(&mut line).unwrap() == 0 {
                    break;
                }
            }
            let _ = read_tx.send(line);
            let _ = read_tx.send(format!("{:?}", out.read_to_end(&mut Vec::new())));
        });
        let (exit_tx, exit) = mpsc::channel();
        std::thread::spawn(move || {
            tree.exited().unwrap();
            let _ = exit_tx.send(tree);
        });
        let started = read.recv_timeout(BOUND);
        let exited = exit.recv_timeout(BOUND);
        let (Ok(first), Ok(mut tree)) = (started, exited) else {
            kill_live(pid);
            panic!("the helper never started, or its parent never exited");
        };
        assert!(
            first.contains("127.0.0.1"),
            "not the helper's output: {first:?}"
        );
        end(&mut tree);
        let eof = read.recv_timeout(BOUND);
        if !tree.released {
            tree.release().unwrap();
        }
        eof.as_deref().is_ok_and(|eof| eof.starts_with("Ok("))
    }

    /// A helper outliving its git is killed with it on Windows too: it is in
    /// git's job, which a kill by parent pid (`taskkill /T`) cannot reach once
    /// git has exited.
    #[cfg(windows)]
    #[test]
    fn a_helper_outliving_its_git_is_killed_with_its_job() {
        let kill = |tree: &mut Tree| kill_live(tree.child.id());
        assert!(helper_killed_by(kill), "the helper outlived the kill");
    }

    /// Releasing a finished git closes its job, killing what it left there,
    /// as killing its group does on Unix.
    #[cfg(windows)]
    #[test]
    fn a_helper_left_by_a_finished_git_is_killed_with_its_job_on_release() {
        let release = |tree: &mut Tree| {
            tree.release().unwrap();
        };
        assert!(helper_killed_by(release), "the helper outlived the release");
    }

    /// Set for [`unadopted_launch_in_a_helper`] (unset: a no-op test).
    #[cfg(windows)]
    const UNADOPTED: &str = "SPM_TEST_UNADOPTED_LAUNCH";

    /// Launches a git the bounded way (so spm joins its job), then a process
    /// created suspended and never adopted, as one cut off by spm's exit
    /// between its creation and its adoption; prints its pid, and exits. The
    /// cut-off process holds the stdout pipe it inherited.
    #[cfg(windows)]
    #[test]
    fn unadopted_launch_in_a_helper() {
        use std::os::windows::process::CommandExt;
        if std::env::var_os(UNADOPTED).is_none() {
            return;
        }
        let mut cmd = Command::new("cmd");
        cmd.args(["/d", "/c", "exit 0"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        Tree::spawn(cmd).unwrap().release().unwrap();
        let mut cut = Command::new("cmd");
        cut.args(["/d", "/c", "exit 0"])
            .stdin(Stdio::null())
            .stdout(Stdio::inherit())
            .stderr(Stdio::null())
            .creation_flags(job::SUSPENDED);
        let cut = cut.spawn().unwrap();
        println!("\ncut-off pid {}", cut.id());
        // Left to spm's job, as a launch cut off before its adoption is.
        std::mem::forget(cut);
    }

    /// A launch cut off by spm's exit before joining its own job dies with
    /// spm's job rather than stay suspended forever: the pipe it inherited
    /// reaches EOF once spm has exited.
    #[cfg(windows)]
    #[test]
    fn a_launch_cut_off_by_spm_exiting_dies_with_it() {
        use std::io::BufRead;
        let mut helper = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "git::command::tests::unadopted_launch_in_a_helper",
                "--nocapture",
            ])
            .env(UNADOPTED, "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let out = helper.stdout.take().unwrap();
        let (line_tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(out).lines() {
                let _ = line_tx.send(line.unwrap_or_default());
            }
        });
        let mut pid = None;
        let closed = loop {
            match lines.recv_timeout(Duration::from_secs(60)) {
                Ok(line) => {
                    if let Some((_, id)) = line.trim().split_once("cut-off pid ") {
                        pid = Some(id.to_owned());
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break true,
                Err(mpsc::RecvTimeoutError::Timeout) => break false,
            }
        };
        if !closed {
            if let Some(pid) = &pid {
                let _ = Command::new("taskkill")
                    .args(["/F", "/PID", pid])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
        let status = helper.wait().unwrap();
        assert!(pid.is_some(), "the helper never launched: {status:?}");
        assert!(status.success(), "the helper failed: {status:?}");
        assert!(closed, "a launch cut off by spm's exit outlived it");
    }

    /// A git whose launch stalls (its executable on a hung filesystem) does
    /// not hold the registry while it does, so an abandonment at the deadline
    /// is not held behind it. The launch is stalled in `pre_exec`, which
    /// reports it has begun, then waits for the test to let it go (a byte,
    /// not EOF: a process another test forks meanwhile may hold the pipe).
    #[cfg(unix)]
    #[test]
    fn a_stalled_launch_does_not_hold_the_registry() {
        use std::os::unix::process::CommandExt;
        let pipe = || {
            let mut fds = [0; 2];
            // SAFETY: `pipe` fills the two descriptors it is given, then they
            // are closed on exec: a git another test starts never holds them.
            unsafe {
                assert_eq!(libc::pipe(fds.as_mut_ptr()), 0);
                for fd in fds {
                    libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
                }
            }
            (fds[0], fds[1])
        };
        let (began_read, began_write) = pipe();
        let (go_read, go_write) = pipe();
        let mut cmd = Command::new("true");
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // SAFETY: only async-signal-safe calls on descriptors the child owns.
        unsafe {
            cmd.pre_exec(move || {
                let mut byte = 0u8;
                libc::close(began_read);
                libc::close(go_write);
                libc::write(began_write, std::ptr::from_ref(&byte).cast(), 1);
                libc::read(go_read, std::ptr::from_mut(&mut byte).cast(), 1);
                Ok(())
            });
        }
        let (spawned_tx, spawned) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = spawned_tx.send(Tree::spawn(cmd).map(drop).is_ok());
        });
        let mut byte = 0u8;
        // SAFETY: a blocking read of one byte from this test's pipe.
        let began = unsafe { libc::read(began_read, std::ptr::from_mut(&mut byte).cast(), 1) } == 1;
        let (free_tx, free) = mpsc::channel();
        std::thread::spawn(move || {
            drop(live());
            let _ = free_tx.send(());
        });
        let registry_free = free.recv_timeout(Duration::from_secs(30)).is_ok();
        // SAFETY: a byte lets the launch go on; then this test's descriptors
        // are closed.
        unsafe {
            libc::write(go_write, std::ptr::from_ref(&byte).cast(), 1);
            libc::close(go_write);
            libc::close(go_read);
            libc::close(began_write);
            libc::close(began_read);
        }
        assert!(began, "the launch never began");
        assert!(registry_free, "a stalled launch held the registry");
        assert_eq!(spawned.recv_timeout(Duration::from_secs(30)), Ok(true));
    }

    /// Where [`stalled_launch_in_a_helper`] runs its stalled launch (unset: a
    /// no-op test).
    #[cfg(unix)]
    const STALLED_LAUNCH: &str = "SPM_TEST_STALLED_LAUNCH";

    /// The process [`stalled_launch_ended_by`] ends: it launches `sh`
    /// stalled in its `pre_exec`, which opens `began` for writing (left
    /// open, so its reader sees EOF only once the child is gone), then
    /// waits for a writer on `go`. With an `abandon` FIFO, the launch runs
    /// on a thread, and a writer on `abandon` makes it abandon its gits and
    /// exit, as spm does at the update check's deadline.
    #[cfg(unix)]
    #[test]
    fn stalled_launch_in_a_helper() {
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::process::CommandExt;
        let Some(dir) = std::env::var_os(STALLED_LAUNCH).map(std::path::PathBuf::from) else {
            return;
        };
        let path =
            |name: &str| std::ffi::CString::new(dir.join(name).as_os_str().as_bytes()).unwrap();
        let (began, go) = (path("began"), path("go"));
        let mut cmd = Command::new("sh");
        cmd.arg("-c")
            .arg(format!("echo ran > '{}'", dir.join("ran").display()))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // SAFETY: only async-signal-safe calls on paths built before the fork.
        unsafe {
            cmd.pre_exec(move || {
                let byte = 0u8;
                let held = libc::open(began.as_ptr(), libc::O_WRONLY);
                libc::write(held, std::ptr::from_ref(&byte).cast(), 1);
                libc::close(libc::open(go.as_ptr(), libc::O_RDONLY));
                Ok(())
            });
        }
        let abandon = dir.join("abandon");
        if !abandon.exists() {
            let _ = Tree::spawn(cmd).map(drop);
            return;
        }
        std::thread::spawn(move || drop(Tree::spawn(cmd)));
        drop(std::fs::File::open(abandon).unwrap());
        abandon_remotes();
    }

    /// Run [`stalled_launch_in_a_helper`], end it with `end` (given its pid
    /// and dir) once its launch has stalled, then let the launch go on.
    /// Returns how the helper exited (`None`: it did not, within the bound)
    /// and whether the launch exec'd git after all.
    #[cfg(unix)]
    fn stalled_launch_ended_by(
        abandon: bool,
        end: fn(u32, &std::path::Path),
    ) -> (Option<ExitStatus>, bool) {
        let dir = crate::testutil::scratch_path("spm-stalled-launch");
        std::fs::create_dir_all(&dir).unwrap();
        let fifos: &[&str] = if abandon {
            &["began", "go", "abandon"]
        } else {
            &["began", "go"]
        };
        for fifo in fifos {
            assert!(Command::new("mkfifo")
                .arg(dir.join(fifo))
                .status()
                .unwrap()
                .success());
        }
        /// Kills an unreaped helper and lets a stalled launch go on, on
        /// every path out of the test.
        struct Cleanup {
            helper: Option<std::process::Child>,
            go: std::path::PathBuf,
        }
        impl Drop for Cleanup {
            fn drop(&mut self) {
                if let Some(mut helper) = self.helper.take() {
                    let _ = helper.kill();
                    let _ = helper.wait();
                }
                let go = self.go.clone();
                std::thread::spawn(move || drop(std::fs::OpenOptions::new().write(true).open(go)));
            }
        }
        let helper = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "git::command::tests::stalled_launch_in_a_helper"])
            .env(STALLED_LAUNCH, &dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let pid = helper.id();
        let mut cleanup = Cleanup {
            helper: Some(helper),
            go: dir.join("go"),
        };
        let (began_tx, began) = mpsc::channel();
        let (gone_tx, gone) = mpsc::channel();
        let began_path = dir.join("began");
        std::thread::spawn(move || {
            let mut held = std::fs::File::open(began_path).unwrap();
            let _ = began_tx.send(held.read_exact(&mut [0u8]).is_ok());
            let _ = gone_tx.send(held.read_to_end(&mut Vec::new()).is_ok());
        });
        assert_eq!(began.recv_timeout(Duration::from_secs(30)), Ok(true));
        end(pid, &dir);
        let (exited_tx, exited) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = exited_tx.send(group::exited(pid).is_ok());
        });
        let ended = match exited.recv_timeout(Duration::from_secs(30)) {
            Ok(true) => cleanup
                .helper
                .take()
                .and_then(|mut helper| helper.wait().ok()),
            _ => None,
        };
        drop(cleanup);
        let child_gone = gone.recv_timeout(Duration::from_secs(30));
        let ran = dir.join("ran").exists();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(child_gone, Ok(true), "the launching child never ended");
        (ended, ran)
    }

    /// A terminating signal ends spm even while a launch is stalled before
    /// git is exec'd (its group not known yet), and the launch then gives
    /// up rather than exec git after spm is gone.
    #[cfg(unix)]
    #[test]
    fn a_signal_during_a_stalled_launch_ends_spm() {
        use std::os::unix::process::ExitStatusExt;
        let (ended, ran) = stalled_launch_ended_by(false, |pid, _| {
            // SAFETY: signals the helper, unreaped until the driver reaps it.
            unsafe { libc::kill(libc::pid_t::try_from(pid).unwrap(), libc::SIGTERM) };
        });
        assert_eq!(
            ended.and_then(|status| status.signal()),
            Some(libc::SIGTERM),
            "a stalled launch kept spm alive"
        );
        assert!(!ran, "a launch exec'd git after spm died");
    }

    /// Abandoning the bounded gits at the update check's deadline reaches a
    /// launch still stalled before git is exec'd (not registered yet): spm
    /// exits, and the launch then gives up rather than exec git.
    #[cfg(unix)]
    #[test]
    fn abandoning_during_a_stalled_launch_stops_it() {
        let (ended, ran) = stalled_launch_ended_by(true, |_, dir| {
            let abandon = dir.join("abandon");
            std::thread::spawn(move || drop(std::fs::OpenOptions::new().write(true).open(abandon)));
        });
        assert!(
            ended.is_some_and(|status| status.success()),
            "abandoning did not let spm exit: {ended:?}"
        );
        assert!(!ran, "a launch exec'd git after spm abandoned it");
    }

    /// Set for [`abandoned_first_in_a_helper`] (unset: a no-op test).
    #[cfg(unix)]
    const ABANDONED_FIRST: &str = "SPM_TEST_ABANDONED_FIRST";

    /// In a fresh process, gives up on its gits before any launch has
    /// mapped the shared page, then launches one (past the registry's
    /// check, as a spawner that passed it before abandonment would).
    #[cfg(unix)]
    #[test]
    fn abandoned_first_in_a_helper() {
        if std::env::var_os(ABANDONED_FIRST).is_none() {
            return;
        }
        group::abandon();
        let mut cmd = Command::new("true");
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        assert!(
            Tree::spawn(cmd).is_err(),
            "a launch after abandoning exec'd git"
        );
    }

    /// Abandoning before any launch still stops one that starts after it:
    /// the shared page is mapped by whichever comes first.
    #[cfg(unix)]
    #[test]
    fn abandoning_before_any_launch_stops_a_later_one() {
        let mut helper = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "git::command::tests::abandoned_first_in_a_helper",
            ])
            .env(ABANDONED_FIRST, "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let pid = helper.id();
        let (exited_tx, exited) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = exited_tx.send(group::exited(pid).is_ok());
        });
        let done = exited.recv_timeout(Duration::from_secs(30));
        if done != Ok(true) {
            let _ = helper.kill();
        }
        let status = helper.wait().unwrap();
        assert_eq!(done, Ok(true), "the helper never exited");
        assert!(status.success(), "a launch after abandoning exec'd git");
    }

    /// The handler spares a group whose leader spm already reaped: a launch
    /// whose exec failed is reaped while its group is still published, and
    /// the id may name another process's group by then. Here the reaped
    /// leader left a member behind, which must live on to answer `go`.
    #[cfg(unix)]
    #[test]
    fn the_handler_spares_a_group_whose_leader_was_reaped() {
        use std::os::unix::process::CommandExt;
        let dir = crate::testutil::scratch_path("spm-reaped-leader");
        std::fs::create_dir_all(&dir).unwrap();
        for fifo in ["go", "out"] {
            assert!(Command::new("mkfifo")
                .arg(dir.join(fifo))
                .status()
                .unwrap()
                .success());
        }
        let (go, out) = (dir.join("go"), dir.join("out"));
        let mut leader = Command::new("sh");
        leader
            .arg("-c")
            .arg(format!(
                "(read x < '{}'; echo alive > '{}') &",
                go.display(),
                out.display()
            ))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0);
        let mut leader = leader.spawn().unwrap();
        let group = i32::try_from(leader.id()).unwrap();
        assert!(leader.wait().unwrap().success());
        group::kill_child_group(group);
        let (said_tx, said) = mpsc::channel();
        std::thread::spawn(move || {
            let mut said = String::new();
            let _ = std::fs::File::open(out).and_then(|mut out| out.read_to_string(&mut said));
            let _ = said_tx.send(said);
        });
        std::thread::spawn(move || {
            let _ = std::fs::OpenOptions::new()
                .write(true)
                .open(go)
                .and_then(|mut go| std::io::Write::write_all(&mut go, b"go\n"));
        });
        let said = said.recv_timeout(Duration::from_secs(30));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            said.as_deref(),
            Ok("alive\n"),
            "the handler killed a reaped leader's group"
        );
    }

    /// Killing an abandoned git kills the helpers it spawned too: one left
    /// behind would keep the connection open. The helper holds a FIFO open,
    /// and the tree is killed only once it has opened it; the FIFO then
    /// reaches EOF only when every process holding it is dead.
    #[cfg(unix)]
    #[test]
    fn killing_a_tree_kills_the_helpers_git_spawned() {
        let dir = crate::testutil::scratch_path("spm-kill-tree");
        std::fs::create_dir_all(&dir).unwrap();
        let fifo = dir.join("held");
        assert!(Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success());
        let (remote, url) = hanging_remote(&format!("exec 3>'{}'", fifo.display()));
        let (opened, is_open) = mpsc::channel();
        let (closed, eof) = mpsc::channel();
        std::thread::spawn(move || {
            let mut held = std::fs::File::open(fifo).unwrap();
            opened.send(()).unwrap();
            let _ = closed.send(held.read_to_end(&mut Vec::new()).is_ok());
        });
        let mut cmd = git_command(&ls_remote_args(&url));
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut tree = Tree::spawn(cmd).unwrap();
        let ready = is_open.recv_timeout(Duration::from_secs(30));
        kill_live(tree.child.id());
        let _ = tree.exited();
        let _ = tree.release();
        assert_eq!(ready, Ok(()), "the helper never opened the FIFO");
        assert_eq!(eof.recv_timeout(Duration::from_secs(30)), Ok(true));
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_dir_all(&remote).unwrap();
    }

    /// Runs `sh -c script` through [`run_within`] (timing out after `timeout`),
    /// `script` holding the FIFO `$1` open with every process it leaves:
    /// whether it timed out, and whether the FIFO then reached EOF (all of
    /// them were killed). The FIFO is opened (without blocking) before the
    /// command starts, then made blocking: one no writer holds reads EOF,
    /// whether the command was killed before it opened the FIFO or after.
    #[cfg(unix)]
    fn timed_out_and_killed(name: &'static str, script: &str, timeout: Duration) -> (bool, bool) {
        let (dir, cmd, held) = holding_fifo(name, script);
        let (done, finished) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = done.send(run_within(cmd, name, timeout).is_err());
        });
        let timed_out = finished.recv_timeout(Duration::from_secs(30)) == Ok(true);
        let killed = all_closed(held);
        std::fs::remove_dir_all(&dir).unwrap();
        (timed_out, killed)
    }

    /// A scratch dir with a FIFO, `sh -c script` given it as `$1`, and the
    /// FIFO's read end (opened without blocking, then made blocking).
    #[cfg(unix)]
    fn holding_fifo(name: &str, script: &str) -> (std::path::PathBuf, Command, std::fs::File) {
        let dir = crate::testutil::scratch_path(name);
        std::fs::create_dir_all(&dir).unwrap();
        let fifo = dir.join("held");
        assert!(Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success());
        let held = std::os::unix::fs::OpenOptionsExt::custom_flags(
            std::fs::OpenOptions::new().read(true),
            libc::O_NONBLOCK,
        )
        .open(&fifo)
        .unwrap();
        // SAFETY: `fcntl` on a descriptor this test owns.
        unsafe {
            let fd = std::os::fd::AsRawFd::as_raw_fd(&held);
            libc::fcntl(
                fd,
                libc::F_SETFL,
                libc::fcntl(fd, libc::F_GETFL) & !libc::O_NONBLOCK,
            );
        }
        let mut cmd = Command::new("sh");
        cmd.args(["-c", script, "sh"]).arg(&fifo);
        (dir, cmd, held)
    }

    /// Whether the FIFO `held` reads from reaches EOF (no process holds it).
    #[cfg(unix)]
    fn all_closed(mut held: std::fs::File) -> bool {
        let (closed, eof) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = closed.send(held.read_to_end(&mut Vec::new()).is_ok());
        });
        eof.recv_timeout(Duration::from_secs(30)) == Ok(true)
    }

    /// A git dropped without being released (a thread to wait for it could
    /// not be started) is killed with its group and reaped, not left behind.
    #[cfg(unix)]
    #[test]
    fn a_dropped_tree_is_killed_and_reaped() {
        let script = "exec 3>\"$1\"; exec tail -f /dev/null";
        let (dir, mut cmd, held) = holding_fifo("spm-dropped-tree", script);
        drop(held);
        let fifo = dir.join("held");
        let (opened, is_open) = mpsc::channel();
        let (closed, eof) = mpsc::channel();
        std::thread::spawn(move || {
            let mut held = std::fs::File::open(fifo).unwrap();
            opened.send(()).unwrap();
            let _ = closed.send(held.read_to_end(&mut Vec::new()).is_ok());
        });
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let tree = Tree::spawn(cmd).unwrap();
        let pid = tree.child.id();
        let ready = is_open.recv_timeout(Duration::from_secs(30));
        drop(tree);
        assert_eq!(ready, Ok(()), "the command never opened the FIFO");
        assert!(
            !live().gits.iter().any(|git| git.pid == pid),
            "the dropped git stayed registered"
        );
        assert_eq!(eof.recv_timeout(Duration::from_secs(30)), Ok(true));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The timeout bounds git's exit, not only its output: a git closing its
    /// stdout early, then hanging, is killed too rather than waited for.
    #[cfg(unix)]
    #[test]
    fn a_git_closing_its_output_early_still_times_out() {
        let script = "exec >&-; exec 3>\"$1\"; exec tail -f /dev/null";
        assert_eq!(
            timed_out_and_killed("spm-early-eof", script, Duration::from_millis(200)),
            (true, true)
        );
    }

    /// A git exiting while a helper it spawned still holds its stdout stays
    /// registered (unreaped) until the output is collected, so the timeout
    /// still kills its group, the helper included.
    #[cfg(unix)]
    #[test]
    fn a_helper_outliving_git_is_killed_on_timeout() {
        let script = "exec 3>\"$1\"; tail -f /dev/null & exit 0";
        assert_eq!(
            timed_out_and_killed("spm-orphan", script, Duration::from_millis(200)),
            (true, true)
        );
    }

    /// A helper left behind by a git that exited and whose output was
    /// collected (it let go of stdout) is killed when git is released, as
    /// closing its job does on Windows: once unregistered, neither a timeout
    /// nor an abandonment could reach it. The deadline is generous: git
    /// finishes at once, and must not be mistaken for a hung one.
    #[cfg(unix)]
    #[test]
    fn a_helper_left_by_a_finished_git_is_killed_on_release() {
        let script = "exec 3>\"$1\"; tail -f /dev/null >/dev/null & exit 0";
        assert_eq!(
            timed_out_and_killed("spm-left", script, Duration::from_secs(30)),
            (false, true)
        );
    }

    /// The connectivity/auth classifier matches English stderr verbatim, so git
    /// (and the ssh/curl helpers it spawns) must run under a fixed message
    /// locale — otherwise a localized host emits translated diagnostics, the
    /// markers miss, and `--protocol-fallback` never retries.
    #[test]
    fn git_command_pins_the_c_locale_for_stable_diagnostics() {
        let cmd = git_command(&["ls-remote"]);
        let lc_all = cmd
            .get_envs()
            .find(|(k, _)| *k == std::ffi::OsStr::new("LC_ALL"))
            .and_then(|(_, v)| v);
        assert_eq!(lc_all, Some(std::ffi::OsStr::new("C")));
        // LANGUAGE must be cleared so gettext cannot override LC_ALL=C.
        let language = cmd
            .get_envs()
            .find(|(k, _)| *k == std::ffi::OsStr::new("LANGUAGE"));
        assert_eq!(language, Some((std::ffi::OsStr::new("LANGUAGE"), None)));
    }
}
