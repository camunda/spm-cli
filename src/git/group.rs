//! The process groups of the git runs spm may abandon (`git_remote_within`,
//! Unix only). Each such git leads a group of its own, so giving up on it
//! kills the helpers it spawned (`ssh`, `git-remote-https`) too. The price is
//! that the terminal's Ctrl-C (sent to spm's group) no longer reaches them, so
//! spm forwards it: a terminating signal kills every live group before spm
//! dies of it, as it would have without the handler.

use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Once;

/// The most groups alive at once (spm runs one such git at a time); a git
/// that finds no free slot is not started, rather than left in spm's group
/// where a timeout or an interruption would leave its helpers running.
const SLOTS: usize = 64;

/// Each slot: `0` free, `-1` reserved before the spawn, else the group id.
static GROUPS: [AtomicI32; SLOTS] = [const { AtomicI32::new(0) }; SLOTS];

/// The signals that end spm by default, forwarded to the groups.
const FORWARDED: [libc::c_int; 4] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT];

/// The signal being forwarded (`0`: none). The handler sets it before reading
/// the slots, and a spawner or releaser reads it after writing its slot: by
/// their order, a group whose slot the handler missed (still reserved) or
/// read just before it was released is settled by its owner instead.
static DYING: AtomicI32 = AtomicI32::new(0);

/// One registered group, unregistered when dropped: call it once its leader
/// has exited but before it is reaped, so the group id cannot be reused
/// while a handler may still signal it (a handler that read it makes the
/// drop die instead).
pub(super) struct Slot(usize);

impl Slot {
    /// Reserve a slot for a git about to be spawned (`None`: all taken),
    /// installing the forwarding handlers the first time; dies when a signal
    /// is being forwarded.
    pub(super) fn reserve() -> Option<Slot> {
        static HANDLERS: Once = Once::new();
        HANDLERS.call_once(install);
        #[cfg(test)]
        if FULL.with(std::cell::Cell::get) {
            return None;
        }
        let slot = (0..SLOTS)
            .find(|&i| {
                GROUPS[i]
                    .compare_exchange(0, -1, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok()
            })
            .map(Slot);
        if let Some(slot) = &slot {
            slot.settle();
        }
        slot
    }

    /// Record the group the spawned git leads (its id is git's pid); when a
    /// signal raced the spawn, kill it and die of the signal.
    pub(super) fn hold(&self, pid: u32) {
        if let Ok(group) = i32::try_from(pid) {
            GROUPS[self.0].store(group, Ordering::SeqCst);
        }
        self.settle();
    }

    fn settle(&self) {
        if dying() != 0 {
            kill_group(GROUPS[self.0].load(Ordering::SeqCst));
            die();
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let group = GROUPS[self.0].swap(0, Ordering::SeqCst);
        if dying() != 0 {
            kill_group(group);
            die();
        }
    }
}

/// Wait until the child `pid` has exited, without reaping it: until it is
/// reaped, its pid (and so its group id) cannot be reused.
pub(super) fn exited(pid: u32) -> std::io::Result<()> {
    loop {
        // SAFETY: `waitid` fills the zeroed `siginfo_t` it is given; `WNOWAIT`
        // leaves the child to be reaped by `Child::wait`.
        let rc = unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            libc::waitid(
                libc::P_PID,
                libc::id_t::from(pid),
                &mut info,
                libc::WEXITED | libc::WNOWAIT,
            )
        };
        if rc == 0 {
            return Ok(());
        }
        let err = std::io::Error::last_os_error();
        if err.kind() != std::io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
}

#[cfg(test)]
thread_local! {
    /// Set by [`slots_full_on_this_thread`]: [`Slot::reserve`] finds none.
    static FULL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Make every slot look taken to the calling thread's reservations, without
/// touching the slots concurrent tests use.
#[cfg(test)]
pub(super) fn slots_full_on_this_thread() {
    FULL.with(|full| full.set(true));
}

fn dying() -> libc::c_int {
    DYING.load(Ordering::SeqCst)
}

/// Kill the group `group` leads (a no-op for an id that is not a group's).
pub(super) fn kill_group(group: i32) {
    if group > 0 {
        // SAFETY: `kill` only sends a signal (async-signal-safe); a negative
        // id names the group git leads, never spm's own.
        unsafe { libc::kill(-group, libc::SIGKILL) };
    }
}

/// Die of the signal being forwarded, as without the handler.
fn die() {
    let signal = dying();
    // SAFETY: `signal` and `raise` are async-signal-safe.
    unsafe {
        libc::signal(signal, libc::SIG_DFL);
        libc::raise(signal);
    }
}

/// Handle each [`FORWARDED`] signal whose disposition is still the default:
/// one spm inherited as ignored (`nohup`) stays ignored.
fn install() {
    for signal in FORWARDED {
        // SAFETY: plain `sigaction` calls on zeroed structs; `forward` only
        // makes async-signal-safe calls.
        unsafe {
            let mut current: libc::sigaction = std::mem::zeroed();
            if libc::sigaction(signal, std::ptr::null(), &mut current) != 0
                || current.sa_sigaction != libc::SIG_DFL
            {
                continue;
            }
            let mut handler: libc::sigaction = std::mem::zeroed();
            handler.sa_sigaction = forward as extern "C" fn(libc::c_int) as libc::sighandler_t;
            handler.sa_flags = libc::SA_RESTART;
            libc::sigemptyset(&mut handler.sa_mask);
            libc::sigaction(signal, &handler, std::ptr::null_mut());
        }
    }
}

/// Kill the live groups, then die of `signal` as without the handler (it is
/// blocked while the handler runs, so the re-raise lands on return). A group
/// still being spawned is left to its spawner, which then dies of `signal`.
extern "C" fn forward(signal: libc::c_int) {
    DYING.store(signal, Ordering::SeqCst);
    let mut spawning = false;
    for group in &GROUPS {
        match group.load(Ordering::SeqCst) {
            -1 => spawning = true,
            group => kill_group(group),
        }
    }
    if !spawning {
        die();
    }
}
