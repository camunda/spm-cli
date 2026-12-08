//! The update notice: tell the user, on stderr, when a newer spm release
//! exists and what to run to get it, for the way *this* binary was installed.
//!
//! The newest release is the highest `vX.Y.Z` tag of spm's repository, read
//! with one `git ls-remote` (pre-releases ignored). Only commands that already
//! contact remotes check (see `Command::checks_for_updates`), so offline and
//! read-only commands never touch the network. The check starts on a
//! background thread with the command; [`Check::finish`] waits for it at most
//! [`WAIT`] once the command is done and prints the notice, else drops it. A
//! slow git is left to finish (or fail) on its own: it only reads tags. The
//! check never changes a command's stdout or its exit status.

use crate::{git, paths, shell, version};
use serde::Deserialize;
use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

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

/// The longest a finished command waits for the check: past it, no notice.
const WAIT: Duration = Duration::from_secs(1);

/// The target table of the release binaries, the one `npm/targets.mjs` reads.
const TARGETS: &str = include_str!("../npm/targets.json");

/// The check of one command run: started with the command, finished after it.
pub struct Check(Option<Receiver<Option<String>>>);

impl Check {
    /// Start the check unless something silences it: `command_checks` is
    /// false for the commands that never check; the environment silences it
    /// too (see [`Gates`]).
    pub fn start(command_checks: bool) -> Check {
        let hook = test_hook();
        let gates = Gates {
            command_checks,
            opted_out: flag(std::env::var_os(OPT_OUT_ENV).as_deref()),
            ci: std::env::var_os("CI").is_some(),
            interactive: hook.is_some() || interactive(),
            released: hook.is_some() || !cfg!(debug_assertions),
        };
        if !gates.enabled() {
            return Check(None);
        }
        let url = hook.unwrap_or_else(|| REPOSITORY.to_string());
        let (tx, notice_rx) = mpsc::channel();
        let worker = std::thread::Builder::new().spawn(move || {
            let latest = git::remote_tags(&url)
                .ok()
                .and_then(|tags| newest_release(&tags));
            // Channel detection touches the filesystem, so it runs here too,
            // and only when there is news.
            let current = semver::Version::parse(env!("CARGO_PKG_VERSION")).ok();
            let _ = tx.send(notice(current.as_ref(), latest.as_ref(), || {
                update_command(&channel(), &target())
            }));
        });
        // No worker (the system refused a thread): no check, the command runs.
        Check(worker.ok().map(|_| notice_rx))
    }

    /// Wait for the check (at most [`WAIT`]) and print its notice, if a newer
    /// release exists, to stderr. A failed write (a closed terminal) is
    /// ignored.
    pub fn finish(self) {
        let Some(notice) = self.0 else { return };
        if let Ok(Some(text)) = notice.recv_timeout(wait()) {
            let _ = std::io::stderr().write_all(text.as_bytes());
        }
    }
}

/// Everything that decides whether a run checks at all.
struct Gates {
    /// The command contacts remotes anyway.
    command_checks: bool,
    /// [`OPT_OUT_ENV`] is set.
    opted_out: bool,
    /// `CI` is set (to anything): nobody reads the notice there.
    ci: bool,
    /// stdout and stderr are terminals (see [`interactive`]).
    interactive: bool,
    /// A release build, not a developer's debug build.
    released: bool,
}

impl Gates {
    fn enabled(&self) -> bool {
        self.command_checks && !self.opted_out && !self.ci && self.interactive && self.released
    }
}

/// Whether a person runs spm: stdout and stderr are terminals. Also what lets
/// a slow git outlive spm harmlessly: on Windows a child inherits every
/// inheritable handle, so one spm left running would otherwise hold a pipe
/// spm writes to (`spm outdated | more`) open after spm exits.
fn interactive() -> bool {
    use std::io::IsTerminal;
    std::io::stdout().is_terminal() && std::io::stderr().is_terminal()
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

/// The [`WAIT`] of this run. Debug builds honor `SPM_TEST_CHECK_WAIT`
/// (seconds), so a test expecting a notice never races the check.
fn wait() -> Duration {
    cfg!(debug_assertions)
        .then(|| std::env::var("SPM_TEST_CHECK_WAIT").ok())
        .flatten()
        .and_then(|secs| secs.parse().ok())
        .map_or(WAIT, Duration::from_secs)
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
    fn every_gate_silences_the_check() {
        let open = || Gates {
            command_checks: true,
            opted_out: false,
            ci: false,
            interactive: true,
            released: true,
        };
        assert!(open().enabled());
        let closed: [fn(&mut Gates); 5] = [
            |g| g.command_checks = false,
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
