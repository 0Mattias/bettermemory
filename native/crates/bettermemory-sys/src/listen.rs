//! The daemon's listener where the standard library cannot make it:
//! `SO_EXCLUSIVEADDRUSE` on Windows, set before the bind, and the
//! `SO_REUSEADDR` reading on POSIX.

#[cfg(any(unix, windows))]
use std::io;
#[cfg(windows)]
use std::net::SocketAddrV4;
#[cfg(any(unix, windows))]
use std::net::TcpListener;

/// `sock.getsockopt(SOL_SOCKET, SO_REUSEADDR) != 0` of a listener.
#[cfg(unix)]
pub fn reuse_address(listener: &TcpListener) -> io::Result<bool> {
    use std::os::fd::AsRawFd;
    let mut value: libc::c_int = 0;
    let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    // SAFETY: `listener` is borrowed, so its descriptor is open for the
    // call; `value` and `len` are live locals of the sizes the call is
    // told, and it writes no other memory.
    let status = unsafe {
        libc::getsockopt(
            listener.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_REUSEADDR,
            (&raw mut value).cast(),
            &raw mut len,
        )
    };
    if status != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(value != 0)
}

/// `SOCKADDR_IN`, as `ws2def.h` lays it out.
#[cfg(windows)]
#[repr(C)]
struct SockaddrIn {
    family: u16,
    /// Network order.
    port: [u8; 2],
    /// Network order.
    addr: [u8; 4],
    zero: [u8; 8],
}

#[cfg(windows)]
#[link(name = "ws2_32")]
extern "system" {
    fn WSAStartup(version: u16, data: *mut u8) -> i32;
    fn WSASocketW(
        af: i32,
        kind: i32,
        protocol: i32,
        info: *const core::ffi::c_void,
        group: u32,
        flags: u32,
    ) -> usize;
    fn setsockopt(socket: usize, level: i32, name: i32, value: *const u8, len: i32) -> i32;
    fn bind(socket: usize, name: *const SockaddrIn, len: i32) -> i32;
    fn listen(socket: usize, backlog: i32) -> i32;
    fn closesocket(socket: usize) -> i32;
    fn WSAGetLastError() -> i32;
}

/// `daemon._listen_socket` on Windows: an `AF_INET` stream socket,
/// not inherited, with `SO_EXCLUSIVEADDRUSE` set, bound to `addr` and
/// listening with `backlog`; closed where any step fails.
#[cfg(windows)]
pub fn exclusive_listener(addr: SocketAddrV4, backlog: i32) -> io::Result<TcpListener> {
    use std::os::windows::io::FromRawSocket;
    const INVALID_SOCKET: usize = !0;
    const AF_INET: i32 = 2;
    const SOCK_STREAM: i32 = 1;
    const IPPROTO_TCP: i32 = 6;
    const SOL_SOCKET: i32 = 0xffff;
    // `(int)(~SO_REUSEADDR)`, SO_REUSEADDR being 4.
    const SO_EXCLUSIVEADDRUSE: i32 = !4;
    const WSA_FLAG_OVERLAPPED: u32 = 0x01;
    const WSA_FLAG_NO_HANDLE_INHERIT: u32 = 0x80;
    // WSADATA is 408 bytes on 64-bit Windows; this buffer is larger.
    let mut data = [0u8; 1024];
    // SAFETY: `data` is a live, writable buffer larger than the WSADATA
    // the call fills. A start is counted by Winsock and never undone
    // here, as the standard library's own start is not.
    let started = unsafe { WSAStartup(0x0202, data.as_mut_ptr()) };
    if started != 0 {
        return Err(io::Error::from_raw_os_error(started));
    }
    // SAFETY: integers and a null protocol info, which the call allows.
    let socket = unsafe {
        WSASocketW(
            AF_INET,
            SOCK_STREAM,
            IPPROTO_TCP,
            core::ptr::null(),
            0,
            WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT,
        )
    };
    if socket == INVALID_SOCKET {
        // SAFETY: no argument; it reads this thread's last error.
        return Err(io::Error::from_raw_os_error(unsafe { WSAGetLastError() }));
    }
    let failed = |socket: usize| {
        // SAFETY: no argument; it reads this thread's last error.
        let error = io::Error::from_raw_os_error(unsafe { WSAGetLastError() });
        // SAFETY: `socket` is this function's own open socket, closed once.
        unsafe { closesocket(socket) };
        Err(error)
    };
    let one: i32 = 1;
    // SAFETY: `socket` is open; the value is a live `i32` of the length
    // given, which the call only reads.
    let set = unsafe {
        setsockopt(
            socket,
            SOL_SOCKET,
            SO_EXCLUSIVEADDRUSE,
            (&raw const one).cast(),
            4,
        )
    };
    if set != 0 {
        return failed(socket);
    }
    let name = SockaddrIn {
        family: AF_INET as u16,
        port: addr.port().to_be_bytes(),
        addr: addr.ip().octets(),
        zero: [0; 8],
    };
    // SAFETY: `socket` is open; `name` is a live SOCKADDR_IN of the length
    // given, which the call only reads.
    let bound = unsafe {
        bind(
            socket,
            &raw const name,
            std::mem::size_of::<SockaddrIn>() as i32,
        )
    };
    if bound != 0 {
        return failed(socket);
    }
    // SAFETY: `socket` is open and bound; the backlog is an integer.
    if unsafe { listen(socket, backlog) } != 0 {
        return failed(socket);
    }
    // SAFETY: `socket` is an open, listening socket this function owns and
    // hands over whole: nothing else closes it.
    Ok(unsafe { TcpListener::from_raw_socket(socket as u64) })
}
