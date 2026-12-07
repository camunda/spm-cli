//! The process groups of the git runs spm may abandon (`git_remote_within`,
//! Unix only). Each such git leads a group of its own, so giving up on it
//! kills the helpers it spawned (`ssh`, `git-remote-https`) too. The price is
//! that the terminal's Ctrl-C (sent to spm's group) no longer reaches them, so
//! spm forwards it: a terminating signal kills every live group before spm
//! dies of it, as it would have without the handler.
//!
//! The handler never waits on a launch: the slots live in a page shared with
//! the children forked to launch git, so a child publishes its own group
//! before it may exec, then looks whether spm is dying and, if so, does not
//! exec. Either the handler sees the group and kills it, or the child sees
//! the signal and gives up: a launch in flight, stalled or not, never keeps
//! spm alive nor outlives it.

use std::sync::atomic::{AtomicI32, AtomicPtr, Ordering};
use std::sync::Once;

/// The most groups alive at once (spm runs one such git at a time); a git
/// that finds no free slot is not started, rather than left in spm's group
/// where a timeout or an interruption would leave its helpers running.
const SLOTS: usize = 64;

/// The state shared, through a `MAP_SHARED` page, with the children forked
/// to launch git (each sees it until it execs).
#[repr(C)]
struct Shared {
    /// The signal being forwarded (`0`: none). The handler sets it before
    /// reading the slots, and a spawner, a launching child or a releaser
    /// reads it after writing its slot: by their order, a group whose slot
    /// the handler missed (still reserved) or read just before it was
    /// released is settled by its owner instead.
    dying: AtomicI32,
    /// Nonzero once spm gave up on its bounded gits ([`abandon`]): it is
    /// about to exit, so a launching child must not exec git either.
    abandoned: AtomicI32,
    /// The process the handler forwards for: a forked child running it
    /// before it execs only dies of the signal.
    owner: AtomicI32,
    /// Each slot: `0` free, `-1` reserved before the spawn, else the group id.
    groups: [AtomicI32; SLOTS],
}

/// The [`Shared`] page, mapped once, before any slot is reserved.
static SHARED: AtomicPtr<Shared> = AtomicPtr::new(std::ptr::null_mut());

/// The [`Shared`] page, mapping it (and installing the handlers) the first
/// time.
fn installed() -> Option<&'static Shared> {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(install);
    shared()
}

fn shared() -> Option<&'static Shared> {
    // SAFETY: a non-null pointer is the page `map` mapped and never unmaps;
    // `Shared` is atomics only, valid zeroed as a fresh mapping is.
    unsafe { SHARED.load(Ordering::SeqCst).as_ref() }
}

/// The signals that end spm by default, forwarded to the groups.
const FORWARDED: [libc::c_int; 4] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT];

/// One registered group, unregistered when dropped: call it once its leader
/// has exited but before it is reaped, so the group id cannot be reused
/// while a handler may still signal it (a handler that read it makes the
/// drop die instead).
pub(super) struct Slot {
    shared: &'static Shared,
    index: usize,
}

impl Slot {
    /// Reserve a slot for a git about to be spawned (`None`: all taken, or
    /// no shared page), installing the forwarding handlers the first time;
    /// dies when a signal is being forwarded.
    pub(super) fn reserve() -> Option<Slot> {
        #[cfg(test)]
        if FULL.with(std::cell::Cell::get) {
            return None;
        }
        let shared = installed()?;
        let slot = (0..SLOTS)
            .find(|&i| {
                shared.groups[i]
                    .compare_exchange(0, -1, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok()
            })
            .map(|index| Slot { shared, index });
        if let Some(slot) = &slot {
            slot.settle();
        }
        slot
    }

    /// What the child forked to launch this slot's git runs before it
    /// execs, once it leads its group: see [`Launch::publish`].
    pub(super) fn launch(&self) -> Launch {
        Launch {
            shared: self.shared,
            index: self.index,
        }
    }

    /// Record the group the spawned git leads (its id is git's pid); when a
    /// signal raced the spawn, kill it and die of the signal.
    pub(super) fn hold(&self, pid: u32) {
        if let Ok(group) = i32::try_from(pid) {
            self.shared.groups[self.index].store(group, Ordering::SeqCst);
        }
        self.settle();
    }

    fn settle(&self) {
        let signal = self.shared.dying.load(Ordering::SeqCst);
        if signal != 0 {
            kill_child_group(self.shared.groups[self.index].load(Ordering::SeqCst));
            die(signal);
        }
    }
}

/// A slot as seen by the child launching its git, before it execs.
#[derive(Clone, Copy)]
pub(super) struct Launch {
    shared: &'static Shared,
    index: usize,
}

impl Launch {
    /// Publish the calling child's group (it must lead it) in the slot, then
    /// refuse to exec when spm is dying or has abandoned its gits by then. Async-signal-safe: atomics
    /// on the shared page, `getpid` and a raw OS error (no allocation).
    pub(super) fn publish(self) -> std::io::Result<()> {
        // SAFETY: `getpid` is async-signal-safe.
        let group = unsafe { libc::getpid() };
        self.shared.groups[self.index].store(group, Ordering::SeqCst);
        if self.shared.dying.load(Ordering::SeqCst) != 0
            || self.shared.abandoned.load(Ordering::SeqCst) != 0
        {
            return Err(std::io::Error::from_raw_os_error(libc::ECANCELED));
        }
        Ok(())
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let group = self.shared.groups[self.index].swap(0, Ordering::SeqCst);
        let signal = self.shared.dying.load(Ordering::SeqCst);
        if signal != 0 {
            kill_child_group(group);
            die(signal);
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

/// Kill the group `group` leads (a no-op for an id that is not a group's).
pub(super) fn kill_group(group: i32) {
    if group > 0 {
        // SAFETY: `kill` only sends a signal (async-signal-safe); a negative
        // id names the group git leads, never spm's own.
        unsafe { libc::kill(-group, libc::SIGKILL) };
    }
}

/// Give up on every launched or launching git, for good: kill each group
/// published, and make a child that publishes its own later not exec (the
/// same order as the handler's, so no launch in flight slips between). The
/// caller holds the registry, so no slot is released and reaped meanwhile.
/// Maps the page if no launch has yet: one starting after this sees the flag.
pub(super) fn abandon() {
    if let Some(shared) = installed() {
        shared.abandoned.store(1, Ordering::SeqCst);
        for group in &shared.groups {
            kill_child_group(group.load(Ordering::SeqCst));
        }
    }
}

/// Kill the group `group` leads if its leader is a child of spm's not reaped
/// yet (checked without reaping it): a launch whose exec failed is reaped by
/// `Command::spawn` while its published group is still in its slot, and
/// that id may since name another process's group. Only on the way to
/// exiting (dying, or abandoning). Left open: std reaping a failed launch between the check and the
/// kill, which then reaches another group only if pid allocation wrapped
/// around onto that id in the meantime.
pub(super) fn kill_child_group(group: i32) {
    let Ok(pid) = libc::id_t::try_from(group) else {
        return;
    };
    if pid == 0 {
        return;
    }
    // SAFETY: `waitid` fills the zeroed `siginfo_t` it is given; `WNOWAIT`
    // reaps nothing, `WNOHANG` never blocks. A plain syscall, as
    // async-signal-safe as `waitpid`.
    let ours = unsafe {
        let mut info: libc::siginfo_t = std::mem::zeroed();
        libc::waitid(
            libc::P_PID,
            pid,
            &mut info,
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        ) == 0
    };
    if ours {
        kill_group(group);
    }
}

/// Die of `signal`, as without the handler.
fn die(signal: libc::c_int) {
    // SAFETY: `signal` and `raise` are async-signal-safe.
    unsafe {
        libc::signal(signal, libc::SIG_DFL);
        libc::raise(signal);
    }
}

/// Map the [`Shared`] page, then handle each [`FORWARDED`] signal whose
/// disposition is still the default: one spm inherited as ignored (`nohup`)
/// stays ignored. Without the page no slot is ever reserved, so no handler.
fn install() {
    // SAFETY: an anonymous shared mapping of a fresh, zeroed `Shared`.
    let page = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            std::mem::size_of::<Shared>(),
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED | libc::MAP_ANON,
            -1,
            0,
        )
    };
    if page == libc::MAP_FAILED {
        return;
    }
    let page = page.cast::<Shared>();
    // SAFETY: `page` is the mapping just made, valid for a `Shared`.
    unsafe { (*page).owner.store(libc::getpid(), Ordering::SeqCst) };
    SHARED.store(page, Ordering::SeqCst);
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
/// blocked while the handler runs, so the re-raise lands on return). A
/// child still launching whose group is not published yet sees `dying` once
/// it publishes it, and does not exec. A forked child that has not exec'd
/// yet only dies.
extern "C" fn forward(signal: libc::c_int) {
    if let Some(shared) = shared() {
        // SAFETY: `getpid` is async-signal-safe.
        if shared.owner.load(Ordering::SeqCst) == unsafe { libc::getpid() } {
            shared.dying.store(signal, Ordering::SeqCst);
            for group in &shared.groups {
                kill_child_group(group.load(Ordering::SeqCst));
            }
        }
    }
    die(signal);
}
