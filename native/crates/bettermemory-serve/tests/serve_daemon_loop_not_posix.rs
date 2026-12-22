//! Off POSIX the daemon is declined (`bettermemory-daemon` says it is
//! unavailable and exits 2), so the end-to-end run of
//! `serve_daemon_loop` has nothing to drive: the store watch, the
//! SIGTERM thread and the state folder's entry are POSIX-only here.

#![cfg(not(unix))]

#[test]
fn the_daemon_is_declined_off_posix() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_bettermemory-daemon"))
        .output()
        .expect("the binary runs");
    assert_eq!(out.status.code(), Some(2));
}
