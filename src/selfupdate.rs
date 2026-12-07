//! The update notice: tell the user, on stderr, when a newer spm release
//! exists and what to run to get it, for the way *this* binary was installed.
//!
//! The newest release is the highest `vX.Y.Z` tag of spm's repository (one
//! bounded `git ls-remote`, pre-releases ignored), cached for a day in
//! `$SPM_HOME/update-check.json` — a failed check included, so an offline
//! machine does not retry on every run. Everything runs on a background
//! thread while the command runs, cache reads included (any file may block):
//! a stale cache is first claimed (under a non-blocking lock,
//! `update-check.lock`: a run finding it busy does not check, nor does one
//! finding the cache refreshed once it holds it; its check time is moved to
//! now, so a run killed mid-check is not retried at once), then refreshed.
//! The thread also builds the notice (detecting the install channel, which
//! touches the filesystem too, only when a newer release exists);
//! [`Check::finish`] waits for it until [`DEADLINE`] after the start at most
//! (git itself is killed after [`TIMEOUT`]) and prints it. The check never
//! changes a command's output on stdout or its exit status.

use crate::{git, jsonfile, paths, shell, version};
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Set (to anything but `0`/`false`/`no`/`off`) to turn the check off.
pub const OPT_OUT_ENV: &str = "SPM_NO_UPDATE_CHECK";

/// How a launcher tells the binary which channel installed it: the npm
/// launcher (`npm/launcher/spm.js`) sets it to `npm`.
pub const CHANNEL_ENV: &str = "SPM_INSTALL_CHANNEL";

/// The repository spm is released from: tags name versions, releases carry
/// the binaries. Derived from `Cargo.toml`, like the crate name below.
const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");

/// The npm package the launcher is published as (see `npm/build.mjs`).
const NPM_PACKAGE: &str = "@camunda8/spm";

/// The cache file, under `$SPM_HOME`.
const CACHE_FILE: &str = "update-check.json";

/// The lock one refresh at a time holds, under `$SPM_HOME`.
const LOCK_FILE: &str = "update-check.lock";

/// How long a check (successful or not) is trusted before the next one.
const TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// The longest the `git ls-remote` of a refresh may run: it is killed after.
const TIMEOUT: Duration = Duration::from_secs(2);

/// The longest the check may hold a command, counted from [`Check::start`]:
/// past it the notice is dropped, whatever the check is stuck on (a cache
/// file that blocks, a refresh).
const DEADLINE: Duration = Duration::from_millis(2500);

/// The target table of the release binaries, the one `npm/targets.mjs` reads.
const TARGETS: &str = include_str!("../npm/targets.json");

/// The check of one command run: started before the command, finished after.
/// One dropped unfinished (a panic unwinding past it) abandons its gits.
pub struct Check(Option<Started>);

/// The worker reading (and, when stale, refreshing) the cache: every file it
/// touches may block (a FIFO, a hung network home), so none is touched on the
/// command's thread.
struct Started {
    deadline: Instant,
    notice: Receiver<Option<String>>,
    /// Kills the gits the worker still runs ([`git::abandon_remotes`]).
    abandon: fn(),
}

impl Started {
    fn new(notice: Receiver<Option<String>>, abandon: fn()) -> Started {
        Started {
            deadline: Instant::now() + deadline(),
            notice,
            abandon,
        }
    }
}

impl Check {
    /// Start the check unless something silences it: `command_allows` is false
    /// for the commands that must stay quiet or offline (`--json` output,
    /// `install --locked`, `doctor` without `--online`); the environment
    /// silences it too (see [`Gates`]). A fresh cache costs no network.
    pub fn start(command_allows: bool) -> Check {
        let hook = test_hook();
        let gates = Gates {
            command_allows,
            opted_out: flag(std::env::var_os(OPT_OUT_ENV).as_deref()),
            ci: std::env::var_os("CI").is_some(),
            interactive: hook.is_some() || std::io::IsTerminal::is_terminal(&std::io::stderr()),
            released: hook.is_some() || !cfg!(debug_assertions),
        };
        if !gates.enabled() {
            return Check(None);
        }
        let Ok(cache) = paths::spm_home().map(|home| home.join(CACHE_FILE)) else {
            return Check(None);
        };
        let url = hook.unwrap_or_else(|| REPOSITORY.to_string());
        let (tx, notice_rx) = mpsc::channel();
        let started = Started::new(notice_rx, git::abandon_remotes);
        let deadline = started.deadline;
        let worker = std::thread::Builder::new().spawn(move || {
            let latest = match claim(&cache, now) {
                Claim::Known(latest) => latest,
                Claim::Refresh { lock: _lock, now } => {
                    // git is killed before the deadline, however long the
                    // cache took: spm never exits leaving it running.
                    let left = deadline
                        .saturating_duration_since(Instant::now())
                        .saturating_sub(DEADLINE - TIMEOUT);
                    (!left.is_zero())
                        .then(|| refresh(&url, &cache, now, left))
                        .flatten()
                }
            };
            // Channel detection touches the filesystem too, so it runs here,
            // bounded by the deadline, and only when there is news.
            let current = semver::Version::parse(env!("CARGO_PKG_VERSION")).ok();
            let _ = tx.send(notice(current.as_ref(), latest.as_ref(), || {
                update_command(&channel(), &target())
            }));
        });
        // No worker (the system refused a thread): no check, the command runs.
        Check(worker.is_ok().then_some(started))
    }

    /// Wait for the worker (until [`DEADLINE`] after the start) and print the
    /// notice it built, if any — a newer release exists — to stderr. A failed
    /// write (a closed terminal) is ignored.
    pub fn finish(mut self) {
        let Some(started) = self.0.take() else { return };
        let left = started.deadline.saturating_duration_since(Instant::now());
        match started.notice.recv_timeout(left) {
            Ok(Some(text)) => {
                let _ = std::io::stderr().write_all(text.as_bytes());
            }
            Ok(None) => {}
            Err(_) => (started.abandon)(),
        }
    }
}

impl Drop for Check {
    fn drop(&mut self) {
        if let Some(started) = self.0.take() {
            (started.abandon)();
        }
    }
}

/// Everything that decides whether a run checks at all.
struct Gates {
    command_allows: bool,
    /// [`OPT_OUT_ENV`] is set.
    opted_out: bool,
    /// `CI` is set (to anything): nobody reads the notice there.
    ci: bool,
    /// stderr is a terminal, so a person may read it.
    interactive: bool,
    /// A release build, not a developer's debug build.
    released: bool,
}

impl Gates {
    fn enabled(&self) -> bool {
        self.command_allows && !self.opted_out && !self.ci && self.interactive && self.released
    }
}

/// An environment flag: set to anything but empty, `0`, `false`, `no` or `off`.
fn flag(value: Option<&OsStr>) -> bool {
    value.is_some_and(|v| {
        let v = v.to_string_lossy().trim().to_ascii_lowercase();
        !matches!(v.as_str(), "" | "0" | "false" | "no" | "off")
    })
}

/// Debug builds only, so never in a released binary: `SPM_TEST_RELEASE_REPO`
/// points the check at a hermetic repository, lifting the dev-build and
/// terminal gates (a test runs a debug build with stderr captured).
#[cfg(debug_assertions)]
fn test_hook() -> Option<String> {
    std::env::var("SPM_TEST_RELEASE_REPO")
        .ok()
        .filter(|url| !url.is_empty())
}

#[cfg(not(debug_assertions))]
fn test_hook() -> Option<String> {
    None
}

/// The [`DEADLINE`] of this run. Debug builds honor `SPM_TEST_CHECK_TIMEOUT`
/// (seconds, git's [`TIMEOUT`]), so a test acting on a check in flight never
/// races it; the deadline stays half a second past the timeout.
fn deadline() -> Duration {
    let timeout = cfg!(debug_assertions)
        .then(|| std::env::var("SPM_TEST_CHECK_TIMEOUT").ok())
        .flatten()
        .and_then(|secs| secs.parse().ok())
        .map_or(TIMEOUT, Duration::from_secs);
    timeout + (DEADLINE - TIMEOUT)
}

/// The target triple this binary was built for (see `build.rs`). Debug builds
/// honor `SPM_TEST_TARGET`, so a test can check every release asset name.
fn target() -> String {
    #[cfg(debug_assertions)]
    if let Some(target) = std::env::var("SPM_TEST_TARGET")
        .ok()
        .filter(|t| !t.is_empty())
    {
        return target;
    }
    env!("SPM_TARGET").to_string()
}

/// What `$SPM_HOME/update-check.json` holds.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Cache {
    /// When the check ran, in seconds since the Unix epoch.
    checked_at: u64,
    /// The newest release then, or `None` if the check failed.
    latest: Option<String>,
}

impl Cache {
    fn latest(&self) -> Option<semver::Version> {
        self.latest
            .as_deref()
            .and_then(|v| semver::Version::parse(v).ok())
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Whether a check made at `checked_at` still holds at `now`. A check from the
/// future (the clock went back) does not.
fn fresh(checked_at: u64, now: u64) -> bool {
    checked_at <= now && now - checked_at < TTL.as_secs()
}

/// The cache at `path`, unless it is missing or unreadable.
fn read(path: &Path) -> Option<Cache> {
    jsonfile::load(path).ok()
}

/// Record a check at `now` that found `latest`; best effort: whether it was
/// recorded.
fn save(path: &Path, now: u64, latest: Option<String>) -> bool {
    if let Some(home) = path.parent() {
        let _ = std::fs::create_dir_all(home);
    }
    let record = Cache {
        checked_at: now,
        latest,
    };
    jsonfile::save(path, &record).is_ok()
}

/// Whether this run refreshes the cache.
enum Claim {
    /// It does not: the cache is fresh, or another run is refreshing it.
    Known(Option<semver::Version>),
    /// It does, holding the refresh lock (released when the file is dropped,
    /// or the process exits) until the refresh ends, and records the check
    /// at `now`.
    Refresh { lock: std::fs::File, now: u64 },
}

/// Claim the refresh of a stale `cache`: take the refresh lock beside it
/// without waiting (busy: another run is refreshing, so this one keeps what is
/// known), re-read the cache and the `clock` under it (that run may just have
/// finished), then move its check time to now, so a run killed mid-refresh is
/// not retried on every start.
fn claim(cache: &Path, clock: impl Fn() -> u64) -> Claim {
    let now = clock();
    let known = |record: Option<Cache>| Claim::Known(record.and_then(|r| r.latest()));
    match read(cache) {
        Some(record) if fresh(record.checked_at, now) => known(Some(record)),
        stale => {
            let Some(lock) = try_lock(&cache.with_file_name(LOCK_FILE)) else {
                return known(stale);
            };
            // Read the clock again under the lock: a refresh another run
            // finished meanwhile is newer than the first reading.
            let now = clock();
            match read(cache) {
                Some(record) if fresh(record.checked_at, now) => known(Some(record)),
                // A check this run cannot record would run again on every
                // run, so it does not run at all.
                stale => {
                    let latest = stale.and_then(|record| record.latest);
                    if save(cache, now, latest.clone()) {
                        Claim::Refresh { lock, now }
                    } else {
                        Claim::Known(latest.and_then(|v| semver::Version::parse(&v).ok()))
                    }
                }
            }
        }
    }
}

/// The exclusive lock on `path`, unless another process holds it.
fn try_lock(path: &Path) -> Option<std::fs::File> {
    if let Some(home) = path.parent() {
        let _ = std::fs::create_dir_all(home);
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .ok()?;
    file.try_lock().ok()?;
    Some(file)
}

/// Ask `url` for its newest release and cache the answer (a failure too).
fn refresh(url: &str, cache: &Path, now: u64, timeout: Duration) -> Option<semver::Version> {
    let latest = git::remote_tags_within(url, timeout)
        .ok()
        .and_then(|tags| newest_release(&tags));
    let _ = save(cache, now, latest.as_ref().map(ToString::to_string));
    latest
}

/// The newest `vX.Y.Z` tag, by the shared tag-to-version rule; pre-releases
/// and tags without the `v` are not releases.
fn newest_release(tags: &[String]) -> Option<semver::Version> {
    tags.iter()
        .filter(|tag| tag.starts_with('v'))
        .filter_map(|tag| version::semver_of_tag(tag))
        .filter(|v| v.pre.is_empty())
        .max()
}

/// How this binary was installed.
#[derive(Debug, PartialEq, Eq)]
enum Channel {
    /// Through the npm launcher ([`CHANNEL_ENV`] is `npm`).
    Npm,
    /// By `cargo install`: the binary sits in `$CARGO_HOME/bin`.
    Cargo,
    /// A release binary, or anything else.
    Release,
}

fn channel() -> Channel {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(canonical));
    let cargo_bin = std::env::var_os("CARGO_HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .or_else(|| paths::home_dir().ok().map(|home| home.join(".cargo")))
        .map(|home| canonical(&home.join("bin")));
    detect(
        std::env::var_os(CHANNEL_ENV).is_some_and(|v| v == "npm"),
        exe_dir.as_deref(),
        cargo_bin.as_deref(),
    )
}

fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn detect(npm: bool, exe_dir: Option<&Path>, cargo_bin: Option<&Path>) -> Channel {
    if npm {
        Channel::Npm
    } else if exe_dir.is_some() && exe_dir == cargo_bin {
        Channel::Cargo
    } else {
        Channel::Release
    }
}

/// The command that updates a binary installed through `channel`, built for
/// `target`.
fn update_command(channel: &Channel, target: &str) -> String {
    match channel {
        Channel::Npm => format!("npm i -g {NPM_PACKAGE}@latest"),
        Channel::Cargo => format!("cargo install {}", env!("CARGO_PKG_NAME")),
        Channel::Release => match asset_name(target) {
            Some(asset) => {
                let repo = REPOSITORY
                    .strip_prefix("https://github.com/")
                    .unwrap_or(REPOSITORY);
                format!(
                    "gh release download --repo {} --pattern {}",
                    shell::arg(repo),
                    shell::arg(&asset)
                )
            }
            None => format!("cargo install {}", env!("CARGO_PKG_NAME")),
        },
    }
}

/// The GitHub Release asset of `target`'s binary, from the release target
/// table (`npm/targets.json`); `None` for a target spm is not released for.
fn asset_name(target: &str) -> Option<String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Target {
        rust_target: String,
        asset: String,
    }
    let targets: Vec<Target> = serde_json::from_str(TARGETS).ok()?;
    targets
        .into_iter()
        .find(|t| t.rust_target == target)
        .map(|t| t.asset)
}

/// The notice, when `latest` is newer than `current`; `command` (the update
/// command) is derived only then.
fn notice(
    current: Option<&semver::Version>,
    latest: Option<&semver::Version>,
    command: impl FnOnce() -> String,
) -> Option<String> {
    let (current, latest) = (current?, latest?);
    (latest > current).then(|| {
        let command = command();
        format!("spm {latest} is available (you have {current}). Update with:\n  {command}\n")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> semver::Version {
        semver::Version::parse(s).unwrap()
    }

    /// A check the command never finished (a panic unwound past it) still
    /// kills the gits its worker runs: spm is exiting.
    #[test]
    fn an_unfinished_check_abandons_its_gits() {
        use std::sync::atomic::{AtomicBool, Ordering};
        static ABANDONED: AtomicBool = AtomicBool::new(false);
        let (_worker, notice) = mpsc::channel();
        let check = Check(Some(Started::new(notice, || {
            ABANDONED.store(true, Ordering::SeqCst)
        })));
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _check = check;
            panic!("the command panicked");
        }));
        assert!(ABANDONED.load(Ordering::SeqCst));
    }

    /// Runs starting together refresh once: the first claims the stale cache
    /// and holds the refresh lock; another, finding the cache stale again
    /// meanwhile, keeps its answer and leaves it alone rather than refresh too.
    /// (A released lock is never re-taken here: a child another test forks
    /// meanwhile could still hold it, #143.)
    #[test]
    fn simultaneous_starts_refresh_once() {
        let home = crate::testutil::scratch_path("spm-update-claim");
        let cache = home.join(CACHE_FILE);
        save(&cache, 1, Some("1.0.0".into()));
        let now = 1 + TTL.as_secs() + 1;

        let first = claim(&cache, || now);
        assert!(matches!(first, Claim::Refresh { now: at, .. } if at == now));
        assert_eq!(read(&cache).unwrap().checked_at, now);

        save(&cache, 1, Some("1.0.0".into()));
        match claim(&cache, || now) {
            Claim::Known(latest) => assert_eq!(latest, Some(v("1.0.0"))),
            Claim::Refresh { .. } => panic!("refreshed while another run holds the lock"),
        }
        assert_eq!(read(&cache).unwrap().checked_at, 1);
        drop(first);
        std::fs::remove_dir_all(&home).unwrap();
    }

    /// A run that read the time before another run refreshed the cache (and
    /// released the lock) finds that refresh, newer than its own reading,
    /// fresh once it holds the lock: it neither checks again nor records an
    /// older check time.
    #[test]
    fn a_refresh_finished_while_claiming_is_fresh() {
        use std::cell::Cell;
        let home = crate::testutil::scratch_path("spm-update-overlap");
        let cache = home.join(CACHE_FILE);
        save(&cache, 1, Some("1.0.0".into()));
        let before = 1 + TTL.as_secs() + 1;
        let other = before + 5;
        let readings = Cell::new(0);
        let clock = || {
            readings.set(readings.get() + 1);
            if readings.get() == 1 {
                // The other run refreshes between this reading and the lock.
                save(&cache, other, Some("2.0.0".into()));
                before
            } else {
                other + 1
            }
        };

        match claim(&cache, clock) {
            Claim::Known(latest) => assert_eq!(latest, Some(v("2.0.0"))),
            Claim::Refresh { .. } => panic!("refreshed again over a newer check"),
        }
        assert_eq!(read(&cache).unwrap().checked_at, other);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn newest_release_is_the_highest_v_tag_without_a_pre_release() {
        let tags: Vec<String> = [
            "v0.9.0",
            "v0.12.0",
            "v0.10.3",
            "v1.0.0-rc.1",
            "2.0.0",
            "v3",
            "latest",
        ]
        .map(String::from)
        .into();
        assert_eq!(newest_release(&tags), Some(v("0.12.0")));
        assert_eq!(newest_release(&["v1.0.0-rc.1".to_string()]), None);
        assert_eq!(newest_release(&[]), None);
    }

    #[test]
    fn a_check_is_fresh_for_a_day_and_never_from_the_future() {
        let day = TTL.as_secs();
        assert!(fresh(1_000, 1_000));
        assert!(fresh(1_000, 1_000 + day - 1));
        assert!(!fresh(1_000, 1_000 + day));
        assert!(!fresh(1_001, 1_000));
    }

    #[test]
    fn every_gate_silences_the_check() {
        let open = || Gates {
            command_allows: true,
            opted_out: false,
            ci: false,
            interactive: true,
            released: true,
        };
        assert!(open().enabled());
        let closed: [fn(&mut Gates); 5] = [
            |g| g.command_allows = false,
            |g| g.opted_out = true,
            |g| g.ci = true,
            |g| g.interactive = false,
            |g| g.released = false,
        ];
        for close in closed {
            let mut gates = open();
            close(&mut gates);
            assert!(!gates.enabled());
        }
    }

    #[test]
    fn flags_are_on_unless_empty_or_negative() {
        for on in ["1", "true", "YES", "anything"] {
            assert!(flag(Some(OsStr::new(on))), "{on}");
        }
        for off in ["", " ", "0", "false", "No", "OFF"] {
            assert!(!flag(Some(OsStr::new(off))), "{off:?}");
        }
        assert!(!flag(None));
    }

    #[test]
    fn the_channel_is_npm_when_launched_by_npm_then_cargo_by_location() {
        let bin = Path::new("/home/u/.cargo/bin");
        let elsewhere = Path::new("/usr/local/bin");
        assert_eq!(detect(true, Some(bin), Some(bin)), Channel::Npm);
        assert_eq!(detect(false, Some(bin), Some(bin)), Channel::Cargo);
        assert_eq!(detect(false, Some(elsewhere), Some(bin)), Channel::Release);
        assert_eq!(detect(false, None, None), Channel::Release);
    }

    #[test]
    fn the_update_command_matches_the_channel_and_target() {
        assert_eq!(
            update_command(&Channel::Npm, "x86_64-apple-darwin"),
            "npm i -g @camunda8/spm@latest"
        );
        assert_eq!(
            update_command(&Channel::Cargo, "x86_64-apple-darwin"),
            "cargo install spm-cli"
        );
        assert_eq!(
            update_command(&Channel::Release, "aarch64-apple-darwin"),
            "gh release download --repo camunda/spm-cli --pattern spm-aarch64-apple-darwin"
        );
        assert_eq!(
            update_command(&Channel::Release, "x86_64-pc-windows-msvc"),
            "gh release download --repo camunda/spm-cli --pattern spm-x86_64-pc-windows-msvc.exe"
        );
        // No release binary for this target: building from source is the way.
        assert_eq!(
            update_command(&Channel::Release, "x86_64-unknown-freebsd"),
            "cargo install spm-cli"
        );
    }

    #[test]
    fn the_notice_shows_only_a_newer_release() {
        let cmd = || "cargo install spm-cli".to_string();
        assert_eq!(
            notice(Some(&v("0.3.2")), Some(&v("0.4.0")), cmd).as_deref(),
            Some(
                "spm 0.4.0 is available (you have 0.3.2). Update with:\n  cargo install spm-cli\n"
            )
        );
        assert_eq!(notice(Some(&v("0.4.0")), Some(&v("0.4.0")), cmd), None);
        assert_eq!(notice(Some(&v("0.5.0")), Some(&v("0.4.0")), cmd), None);
        assert_eq!(notice(Some(&v("0.4.0")), None, cmd), None);
    }

    /// Detecting the channel touches the filesystem (it canonicalizes the
    /// binary's directory and `$CARGO_HOME/bin`, which may hang), so a run
    /// with nothing to announce never does it.
    #[test]
    fn no_notice_derives_no_update_command() {
        let unreachable = || panic!("the update command was derived");
        assert_eq!(
            notice(Some(&v("0.4.0")), Some(&v("0.4.0")), unreachable),
            None
        );
        assert_eq!(notice(Some(&v("0.4.0")), None, unreachable), None);
        assert_eq!(notice(None, Some(&v("0.4.0")), unreachable), None);
    }
}
