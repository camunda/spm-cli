//! The job objects of the git runs spm may abandon (`git_remote_within`,
//! Windows only): the Windows counterpart of `group`. Each such git starts
//! suspended, joins a job of its own and only then runs, so every process it
//! spawns (`ssh`, `git-remote-https`) is in the job too — even once git
//! itself has exited, which a kill by parent pid (`taskkill /T`) cannot see.
//! Giving up on git terminates the job; closing it (the `Tree` is dropped, or
//! spm dies) kills whatever is left in it.
//!
//! Between git's creation and its adoption, it is only in spm's own job
//! ([`contain_spm`]), which spm joins before its first such launch: a child
//! is created in its parent's job, so one cut off by spm's exit before it
//! joined its own is killed when spm's job closes, not left suspended.

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::process::Child;
use std::sync::OnceLock;
use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenThread, ResumeThread, CREATE_SUSPENDED, THREAD_SUSPEND_RESUME,
};

/// The creation flag a git joining a [`Job`] is spawned with.
pub(super) const SUSPENDED: u32 = CREATE_SUSPENDED;

/// A job killing the processes left in it when closed (dropped).
pub(super) struct Job(OwnedHandle);

impl Job {
    pub(super) fn new() -> std::io::Result<Job> {
        // SAFETY: no attributes, no name; a null result is an error.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: a fresh handle, owned by nothing else.
        let job = Job(unsafe { OwnedHandle::from_raw_handle(handle) });
        // SAFETY: a zeroed limit struct sets no limit but the one flagged.
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let size = u32::try_from(std::mem::size_of_val(&limits)).map_err(std::io::Error::other)?;
        // SAFETY: the struct the class names, with its size.
        let set = unsafe {
            SetInformationJobObject(
                job.handle(),
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&limits).cast(),
                size,
            )
        };
        if set == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(job)
    }

    /// Put `child` (spawned [`SUSPENDED`]) in the job, then let it run.
    pub(super) fn adopt(&self, child: &Child) -> std::io::Result<()> {
        // SAFETY: both handles are open for the call.
        if unsafe { AssignProcessToJobObject(self.handle(), child.as_raw_handle()) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        resume(child.id())
    }

    /// The job's handle, as [`kill`] takes it.
    pub(super) fn id(&self) -> usize {
        self.handle() as usize
    }

    fn handle(&self) -> HANDLE {
        self.0.as_raw_handle()
    }
}

/// Put spm in a job of its own, killing what is left in it when spm exits
/// (its handle closes), once; every process spm starts afterwards is created
/// in it. Fails (and keeps failing) when spm cannot join one: a git must not
/// then be started where a launch cut off by spm's exit would be orphaned.
pub(super) fn contain_spm() -> std::io::Result<()> {
    static SPM: OnceLock<Option<Job>> = OnceLock::new();
    let joined = SPM.get_or_init(|| {
        let job = Job::new().ok()?;
        // SAFETY: the job's handle is open; the pseudo-handle names spm.
        let assigned = unsafe { AssignProcessToJobObject(job.handle(), GetCurrentProcess()) };
        (assigned != 0).then_some(job)
    });
    match joined {
        Some(_) => Ok(()),
        None => Err(std::io::Error::other("spm could not join a job of its own")),
    }
}

/// Kill every process in the job `id` names: the [`Job::id`] of a job still
/// open (registered, so not yet dropped).
pub(super) fn kill(id: usize) {
    // SAFETY: the caller keeps the handle open; terminating only kills.
    unsafe { TerminateJobObject(id as HANDLE, 1) };
}

/// Resume the only thread of the suspended process `pid`.
fn resume(pid: u32) -> std::io::Result<()> {
    // SAFETY: a thread snapshot; an invalid handle is an error.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: a fresh handle, owned by nothing else.
    let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
    // SAFETY: a zeroed entry with its size set, as the walk requires.
    let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
    entry.dwSize = u32::try_from(std::mem::size_of_val(&entry)).map_err(std::io::Error::other)?;
    // SAFETY: the snapshot is open and `entry` sized.
    let mut more = unsafe { Thread32First(snapshot.as_raw_handle(), &mut entry) };
    while more != 0 {
        if entry.th32OwnerProcessID == pid {
            // SAFETY: a thread id from the snapshot; a null result is an error.
            let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
            if thread.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            // SAFETY: a fresh handle, owned by nothing else.
            let thread = unsafe { OwnedHandle::from_raw_handle(thread) };
            // SAFETY: the thread handle is open with resume access.
            if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
                return Err(std::io::Error::last_os_error());
            }
            return Ok(());
        }
        // SAFETY: as for `Thread32First`.
        more = unsafe { Thread32Next(snapshot.as_raw_handle(), &mut entry) };
    }
    Err(std::io::Error::other(
        "git's thread was not found to resume it",
    ))
}
