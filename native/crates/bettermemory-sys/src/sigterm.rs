//! SIGTERM taken by a thread of the daemon's own, where the standard
//! library offers no signal handling: the signal is blocked in the
//! process's threads ([`block_sigterm`], called before any other thread
//! starts, so each thread made after inherits the mask) and one thread
//! waits for it ([`wait_sigterm`]), so the daemon's stop runs on that
//! thread as ordinary code, never in a handler.

use std::io;

fn sigterm_set() -> io::Result<libc::sigset_t> {
    // SAFETY: `set` is a live local `sigset_t`; `sigemptyset` and
    // `sigaddset` write only it.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        if libc::sigemptyset(&raw mut set) != 0 || libc::sigaddset(&raw mut set, libc::SIGTERM) != 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(set)
    }
}

/// `pthread_sigmask(SIG_BLOCK, {SIGTERM})` on the calling thread.
pub fn block_sigterm() -> io::Result<()> {
    let set = sigterm_set()?;
    // SAFETY: `set` is a live, initialized `sigset_t`; the old mask is not
    // asked for (null).
    let status =
        unsafe { libc::pthread_sigmask(libc::SIG_BLOCK, &raw const set, std::ptr::null_mut()) };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status));
    }
    Ok(())
}

/// `sigwait({SIGTERM})`: returns once a SIGTERM is pending for the
/// process, taking it. The signal must be blocked ([`block_sigterm`]).
pub fn wait_sigterm() -> io::Result<()> {
    let set = sigterm_set()?;
    let mut taken: libc::c_int = 0;
    // SAFETY: `set` is a live, initialized `sigset_t` and `taken` a live
    // local the call writes the signal's number into.
    let status = unsafe { libc::sigwait(&raw const set, &raw mut taken) };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status));
    }
    Ok(())
}
