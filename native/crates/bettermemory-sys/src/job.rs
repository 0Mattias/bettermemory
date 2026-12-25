//! A program and everything it starts, ended together: a job object, the
//! Windows counterpart of a session of its own (`start_new_session` and
//! `kill_session`).

use std::ffi::c_void;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command};

/// `JOBOBJECT_EXTENDED_LIMIT_INFORMATION`, as `winnt.h` lays it out.
#[repr(C)]
#[derive(Default)]
struct ExtendedLimits {
    per_process_user_time: i64,
    per_job_user_time: i64,
    flags: u32,
    minimum_working_set: usize,
    maximum_working_set: usize,
    active_processes: u32,
    affinity: usize,
    priority_class: u32,
    scheduling_class: u32,
    /// `IO_COUNTERS`.
    io: [u64; 6],
    process_memory: usize,
    job_memory: usize,
    peak_process_memory: usize,
    peak_job_memory: usize,
}

/// `THREADENTRY32`, as `tlhelp32.h` lays it out.
#[repr(C)]
#[derive(Default)]
struct ThreadEntry {
    size: u32,
    usage: u32,
    thread: u32,
    process: u32,
    base_priority: i32,
    delta_priority: i32,
    flags: u32,
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateJobObjectW(security: *mut c_void, name: *const u16) -> RawHandle;
    fn SetInformationJobObject(
        job: RawHandle,
        class: i32,
        limits: *const ExtendedLimits,
        size: u32,
    ) -> i32;
    fn AssignProcessToJobObject(job: RawHandle, process: RawHandle) -> i32;
    fn TerminateJobObject(job: RawHandle, code: u32) -> i32;
    fn CreateToolhelp32Snapshot(flags: u32, process: u32) -> RawHandle;
    fn Thread32First(snapshot: RawHandle, entry: *mut ThreadEntry) -> i32;
    fn Thread32Next(snapshot: RawHandle, entry: *mut ThreadEntry) -> i32;
    fn OpenThread(access: u32, inherit: i32, thread: u32) -> RawHandle;
    fn ResumeThread(thread: RawHandle) -> u32;
}

/// The handle a call answered, closed with what this returns. Null and
/// `INVALID_HANDLE_VALUE` are the call's error.
fn owned(handle: RawHandle) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle as isize == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: every caller passes what a call just opened for it alone, and
    // that is closed with `CloseHandle`, as `OwnedHandle` does.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn done(answer: i32) -> io::Result<()> {
    match answer {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// What holds a program and all it starts. They are ended with this, also
/// where this process is itself ended: the system closes its handles then.
#[derive(Debug)]
pub struct Job(OwnedHandle);

impl Job {
    fn new() -> io::Result<Job> {
        const EXTENDED_LIMITS: i32 = 9;
        const KILL_ON_JOB_CLOSE: u32 = 0x2000;
        // SAFETY: both arguments may be null: a job without a name, whose
        // handle no child inherits.
        let job = owned(unsafe { CreateJobObjectW(std::ptr::null_mut(), std::ptr::null()) })?;
        let limits = ExtendedLimits {
            flags: KILL_ON_JOB_CLOSE,
            ..ExtendedLimits::default()
        };
        // SAFETY: `job` is open, and `limits` is a live struct of the layout
        // and the size that this class of information has. It is only read.
        done(unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                EXTENDED_LIMITS,
                &limits,
                size_of::<ExtendedLimits>() as u32,
            )
        })?;
        Ok(Job(job))
    }

    /// End everything that is in it now.
    pub fn end(&self) -> io::Result<()> {
        // SAFETY: the handle is open for as long as `self` is, and the call
        // touches no memory of this process.
        done(unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) })
    }
}

/// Start `command`, with `flags` for its creation, in a job of its own. It
/// runs its first instruction only once it is in there, so nothing it starts
/// is left out.
pub fn spawn_in_job(command: &mut Command, flags: u32) -> io::Result<(Child, Job)> {
    const CREATE_SUSPENDED: u32 = 0x4;
    let job = Job::new()?;
    let mut child = command.creation_flags(flags | CREATE_SUSPENDED).spawn()?;
    // SAFETY: both handles are open, as both are borrowed, and the call
    // touches no memory of this process.
    let put =
        done(unsafe { AssignProcessToJobObject(job.0.as_raw_handle(), child.as_raw_handle()) });
    if let Err(e) = put.and_then(|()| resume(child.id())) {
        // It never ran.
        let _ = child.kill();
        let _ = child.wait();
        return Err(e);
    }
    Ok((child, job))
}

/// Let a process run that was started suspended. The standard library keeps
/// the handle of its one thread to itself, so that is looked up by number.
/// The caller holds the process open, so the number is still its own.
fn resume(process: u32) -> io::Result<()> {
    const ALL_THREADS: u32 = 0x4;
    const SUSPEND_RESUME: u32 = 0x2;
    // SAFETY: the call takes two numbers.
    let snapshot = owned(unsafe { CreateToolhelp32Snapshot(ALL_THREADS, 0) })?;
    let mut entry = ThreadEntry {
        size: size_of::<ThreadEntry>() as u32,
        ..ThreadEntry::default()
    };
    let mut resumed = Err(io::Error::from(io::ErrorKind::NotFound));
    // SAFETY: the snapshot is open and `entry` is a live, writable struct
    // that says its own size, as the call asks. So for the next one below.
    let mut more = unsafe { Thread32First(snapshot.as_raw_handle(), &mut entry) };
    while more != 0 {
        if entry.process == process {
            // SAFETY: the call takes three numbers.
            let thread = owned(unsafe { OpenThread(SUSPEND_RESUME, 0, entry.thread) })?;
            // SAFETY: the handle is open and may resume the thread.
            if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
                return Err(io::Error::last_os_error());
            }
            resumed = Ok(());
        }
        entry.size = size_of::<ThreadEntry>() as u32;
        // SAFETY: as for the first one.
        more = unsafe { Thread32Next(snapshot.as_raw_handle(), &mut entry) };
    }
    resumed
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::process::Stdio;
    use std::sync::mpsc::channel;
    use std::time::Duration;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    /// A `cmd` that has started another one, which says a word and waits for
    /// more on a pipe that stays open. Both have the other pipe to write to,
    /// so that one ends when both are gone.
    fn two() -> Command {
        let mut command = Command::new("cmd");
        command
            .args(["/d", "/c", "cmd /d /q /k"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        command
    }

    #[test]
    fn what_a_program_started_ends_with_its_job() {
        for is_dropped in [true, false] {
            let (mut child, job) = spawn_in_job(&mut two(), CREATE_NO_WINDOW).expect("started");
            let mut to = child.stdin.take().expect("piped");
            let mut from = BufReader::new(child.stdout.take().expect("piped"));
            to.write_all(b"echo up\r\n").expect("written");
            let mut line = String::new();
            while !line.contains("up") {
                line.clear();
                assert_ne!(from.read_line(&mut line).expect("read"), 0);
            }
            let (ended, end) = channel();
            std::thread::spawn(move || {
                let _ = ended.send(from.read_to_end(&mut Vec::new()).is_ok());
            });
            // The first one alone takes the other with it no more than a
            // killed `ssh` takes the one a jump host needs.
            child.kill().expect("killed");
            child.wait().expect("reaped");
            assert!(end.recv_timeout(Duration::from_millis(500)).is_err());
            if is_dropped {
                drop(job);
            } else {
                job.end().expect("ended");
            }
            assert!(end.recv_timeout(Duration::from_secs(20)).is_ok());
            drop(to);
        }
    }

    #[test]
    fn a_program_in_a_job_ends_as_it_does_alone() {
        let mut command = Command::new("cmd");
        let (mut child, job) =
            spawn_in_job(command.args(["/d", "/c", "exit 7"]), CREATE_NO_WINDOW).expect("started");
        assert_eq!(child.wait().expect("ended").code(), Some(7));
        job.end().expect("nothing is left to end");
        let missing = spawn_in_job(&mut Command::new("no-such-program"), 0).expect_err("none");
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
    }
}
