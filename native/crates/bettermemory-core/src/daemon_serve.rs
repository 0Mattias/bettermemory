//! The daemon's listener, state file, ordered stop and uvicorn settings
//! (`daemon.py` 1408-1440 and 1596-1692, unit d_serve-1).
//!
//! - [`bind`] and [`listen_socket`]: `bind(host, port)` and
//!   `_listen_socket`, the checks of `socket.bind`'s address in CPython's
//!   order over a [`Listen`] (the name lookup and the socket itself),
//!   [`StdListen`] the machine's: `SO_REUSEADDR` on POSIX (the standard
//!   library sets it), `SO_EXCLUSIVEADDRUSE` on Windows
//!   (`bettermemory_sys::exclusive_listener`), a backlog of 128 and a
//!   nonblocking socket.
//! - [`daemon_state`] and [`write_daemon_state`]: `_write_daemon_state`,
//!   the state file through `daemon_state::write_state` and the line it
//!   logs, with the pid, the clock's reading and the version given.
//! - [`stop_serving`]: `_stop_serving`'s order of effects and what each
//!   failure does, over a [`Stopping`].
//! - [`uvicorn_config`]: the settings `_uvicorn_config` gives uvicorn and
//!   the defaults it leaves, as values.

use std::net::{Ipv4Addr, SocketAddrV4, TcpListener};

use crate::daemon_proof::PROOF_STATE_KEY;
use crate::daemon_state::{write_state, Host, StateError, StateFs};
use crate::datetime::DateTime;
use crate::fsdata::{Fs, Numbered, OsError};
use crate::index_check::Logged;
use crate::pyvalue::PyValue;
use crate::unicode::cps;

/// `GRACEFUL_SHUTDOWN_SECONDS` (`daemon.py` 417): uvicorn's bound on the
/// requests in flight at a stop.
pub const GRACEFUL_SHUTDOWN_SECONDS: u32 = 20;

/// Python's `listen()` backlog with no argument: `min(SOMAXCONN, 128)`.
pub const BACKLOG: i32 = 128;

/// Why `_listen_socket` raised, by the class Python raises.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindError {
    /// An `OSError` of the socket's own calls (`bind`, `listen`).
    Os(OsError),
    /// `socket.gaierror`: the name has no IPv4 address.
    Gai,
    /// `TypeError`: the host holds a NUL.
    Type,
    /// `OverflowError`: the port outside a C `int`, or outside 0-65535.
    Overflow,
}

impl BindError {
    /// The class name the reference raises.
    pub fn name(&self) -> &'static str {
        match self {
            BindError::Os(e) => e.class.name(),
            BindError::Gai => "gaierror",
            BindError::Type => "TypeError",
            BindError::Overflow => "OverflowError",
        }
    }

    /// Whether `bind` catches it (`except OSError`): `gaierror` is one.
    pub fn is_os_error(&self) -> bool {
        matches!(self, BindError::Os(_) | BindError::Gai)
    }
}

/// The machine's part of `_listen_socket`.
pub trait Listen {
    type Socket;
    /// `getaddrinfo(name, None, AF_INET)`'s first address, None where it
    /// answers none (`gaierror`).
    fn lookup(&mut self, name: &str) -> Option<Ipv4Addr>;
    /// The socket `_listen_socket` makes: `AF_INET`, `SOCK_STREAM`, its
    /// address option set, bound, listening and nonblocking; closed where
    /// any step fails.
    fn listen(&mut self, addr: SocketAddrV4) -> Result<Self::Socket, OsError>;
}

/// The address `socket.bind((host, port))` binds for `AF_INET`
/// (`setipaddr`): `""` any address, `"<broadcast>"` and
/// `"255.255.255.255"` the broadcast one, a dotted quad `inet_pton` takes
/// as it is, else the name looked up.
pub fn address_of<L: Listen>(listen: &mut L, host: &str) -> Result<Ipv4Addr, BindError> {
    if host.is_empty() {
        return Ok(Ipv4Addr::UNSPECIFIED);
    }
    if host == "<broadcast>" || host == "255.255.255.255" {
        return Ok(Ipv4Addr::BROADCAST);
    }
    if let Ok(addr) = host.parse::<Ipv4Addr>() {
        return Ok(addr);
    }
    listen.lookup(host).ok_or(BindError::Gai)
}

/// `_listen_socket(host, port)`, with `socket.bind`'s checks in CPython's
/// order (`getsockaddrarg`): the host's NUL, the port as a C `int`, the
/// address, then the port's range.
pub fn listen_socket<L: Listen>(
    listen: &mut L,
    host: &str,
    port: i64,
) -> Result<L::Socket, BindError> {
    if host.contains('\0') {
        return Err(BindError::Type);
    }
    if i32::try_from(port).is_err() {
        return Err(BindError::Overflow);
    }
    let addr = address_of(listen, host)?;
    let port = u16::try_from(port).map_err(|_| BindError::Overflow)?;
    listen
        .listen(SocketAddrV4::new(addr, port))
        .map_err(BindError::Os)
}

/// `bind(host, port)` over any `_listen_socket`: the listener on `port`
/// where it can be had, else an ephemeral one (an `OSError` of a port
/// other than 0 asks once more for port 0); any other failure raises.
pub fn bind_over<T>(
    host: &str,
    port: i64,
    mut listen_socket: impl FnMut(&str, i64) -> Result<T, BindError>,
) -> Result<T, BindError> {
    match listen_socket(host, port) {
        Err(e) if e.is_os_error() && port != 0 => listen_socket(host, 0),
        other => other,
    }
}

/// `bind(host, port)`: [`bind_over`] of [`listen_socket`].
pub fn bind<L: Listen>(listen: &mut L, host: &str, port: i64) -> Result<L::Socket, BindError> {
    bind_over(host, port, |h, p| listen_socket(listen, h, p))
}

/// The machine's [`Listen`]: a nonblocking `std::net::TcpListener`.
#[derive(Clone, Copy, Debug, Default)]
pub struct StdListen;

impl Listen for StdListen {
    type Socket = TcpListener;

    fn lookup(&mut self, name: &str) -> Option<Ipv4Addr> {
        use std::net::{SocketAddr, ToSocketAddrs};
        (name, 0).to_socket_addrs().ok()?.find_map(|a| match a {
            SocketAddr::V4(v4) => Some(*v4.ip()),
            SocketAddr::V6(_) => None,
        })
    }

    fn listen(&mut self, addr: SocketAddrV4) -> Result<TcpListener, OsError> {
        let os = |e: std::io::Error| Numbered::of_io(&e).error;
        // POSIX: the standard library sets SO_REUSEADDR before the bind
        // and listens with a backlog of 128 (`BACKLOG`).
        #[cfg(not(windows))]
        let listener = TcpListener::bind(addr).map_err(os)?;
        #[cfg(windows)]
        let listener = bettermemory_sys::exclusive_listener(addr, BACKLOG).map_err(os)?;
        listener.set_nonblocking(true).map_err(os)?;
        Ok(listener)
    }
}

/// What `_write_daemon_state` writes and logs, its effects read.
#[derive(Clone, Copy, Debug)]
pub struct Serving<'a> {
    /// `os.getpid()`.
    pub pid: u32,
    /// The port bound.
    pub port: u16,
    pub token: &'a str,
    /// `_version()`.
    pub version: &'a [u32],
    /// `str(store.path)`.
    pub store: &'a [u32],
    /// `datetime.now(timezone.utc)`.
    pub started: &'a DateTime,
    pub host: &'a [u32],
}

/// The state dict `_write_daemon_state` builds, in its order.
pub fn daemon_state(s: &Serving<'_>) -> PyValue {
    let entry = |k: &str, v: PyValue| (PyValue::Str(cps(k)), v);
    PyValue::Dict(vec![
        entry("pid", PyValue::Int(s.pid.to_string())),
        entry("port", PyValue::Int(s.port.to_string())),
        entry("token", PyValue::Str(cps(s.token))),
        entry("version", PyValue::Str(s.version.to_vec())),
        entry("store", PyValue::Str(s.store.to_vec())),
        entry("started", PyValue::Str(cps(&s.started.isoformat_utc()))),
        entry(PROOF_STATE_KEY, PyValue::Int("1".to_string())),
    ])
}

/// The line `_write_daemon_state` logs once the file is written.
pub fn serving_line(s: &Serving<'_>) -> Logged {
    let mut text = cps("bettermemory daemon ");
    text.extend_from_slice(s.version);
    text.extend(cps(" on "));
    text.extend_from_slice(s.host);
    text.extend(cps(&format!(":{}, store ", s.port)));
    text.extend_from_slice(s.store);
    Logged {
        level: "info",
        text,
    }
}

/// `_write_daemon_state(state_dir, store, token, port, host)`: the state
/// file written (`write_state`, which raises before anything is logged),
/// then the line to log.
pub fn write_daemon_state<F: Fs + ?Sized, S: StateFs>(
    host: &Host<'_, F>,
    sfs: &mut S,
    state_dir: &[u32],
    s: &Serving<'_>,
) -> Result<Logged, StateError> {
    write_state(host, sfs, state_dir, &daemon_state(s), s.pid)?;
    Ok(serving_line(s))
}

/// An exception a stop's step raised, by its class: an `Exception`, or a
/// `BaseException` outside it (`KeyboardInterrupt`, `SystemExit`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    Exception(String),
    Base(String),
}

impl Fault {
    /// The class's name.
    pub fn name(&self) -> &str {
        match self {
            Fault::Exception(n) | Fault::Base(n) => n,
        }
    }
}

/// `KeyboardInterrupt`: the one fault `_wait_for_workers` waits through.
pub const KEYBOARD_INTERRUPT: &str = "KeyboardInterrupt";

/// The effects `_stop_serving` orders.
pub trait Stopping {
    /// `app.state.close_workers()`.
    fn close_workers(&mut self) -> Result<(), Fault>;
    /// `watch.stop()`.
    fn stop_watch(&mut self) -> Result<(), Fault>;
    /// `holder.get("settled")`.
    fn settled(&self) -> bool;
    /// `settle()`.
    fn settle(&mut self) -> Result<(), Fault>;
    /// `app.state.finish_workers()`, one call.
    fn finish_workers(&mut self) -> Result<(), Fault>;
    /// `_store_index.optimize(store, why="shutdown")`.
    fn optimize_store(&mut self) -> Result<(), Fault>;
    /// `store.close()`.
    fn close_store(&mut self) -> Result<(), Fault>;
    /// `remove_state(state_dir, store.path, pid=os.getpid())`.
    fn remove_state(&mut self) -> Result<(), Fault>;
    /// `sock.close()`.
    fn close_socket(&mut self) -> Result<(), Fault>;
}

fn line(level: &'static str, parts: &[&[u32]]) -> Logged {
    Logged {
        level,
        text: parts.concat(),
    }
}

/// `_wait_for_workers(finish)`: `finish` called until it returns, each
/// `KeyboardInterrupt` logged and waited through.
pub fn wait_for_workers<S: Stopping + ?Sized>(
    stop: &mut S,
    log: &mut Vec<Logged>,
) -> Result<(), Fault> {
    loop {
        match stop.finish_workers() {
            Err(Fault::Base(class)) if class == KEYBOARD_INTERRUPT => log.push(line(
                "warning",
                &[&cps(
                    "interrupted while the daemon's workers end; the store's lock \
                     is kept until they have",
                )],
            )),
            other => return other,
        }
    }
}

/// `_stop_serving`: the workers closed (any failure logged), the watch
/// stopped and, where the app's shutdown did not, the removed store
/// settled (an `Exception` logged); then, whatever came before, the
/// workers waited for, the store optimized and closed (an `Exception`
/// logged, and the steps after it in that group skipped); then the state
/// file removed and the socket closed. What propagates is the last fault
/// raised and not caught, as Python's `finally` replaces one exception by
/// the next: a failed `remove_state` skips the socket's close.
pub fn stop_serving<S: Stopping + ?Sized>(
    stop: &mut S,
    store: &[u32],
    log: &mut Vec<Logged>,
) -> Result<(), Fault> {
    if stop.close_workers().is_err() {
        log.push(line(
            "error",
            &[&cps("closing the daemon's workers was cut short")],
        ));
    }
    let outer = (|| {
        stop.stop_watch()?;
        if !stop.settled() {
            match stop.settle() {
                Err(Fault::Exception(_)) => log.push(line(
                    "error",
                    &[&cps("saving the removed store "), store, &cps(" failed")],
                )),
                other => other?,
            }
        }
        Ok(())
    })();
    let inner = match (|| {
        wait_for_workers(stop, log)?;
        stop.optimize_store()?;
        stop.close_store()
    })() {
        Err(Fault::Exception(_)) => {
            log.push(line(
                "error",
                &[&cps("closing the store "), store, &cps(" failed")],
            ));
            Ok(())
        }
        other => other,
    };
    stop.remove_state()?;
    stop.close_socket()?;
    inner?;
    outer
}

/// `FORWARDED_ALLOW_IPS`'s default where the variable is unset.
pub const FORWARDED_ALLOW_IPS: &str = "127.0.0.1,::1";

/// h11's `DEFAULT_MAX_INCOMPLETE_EVENT_SIZE` under uvicorn, which the
/// config's `None` leaves in force.
pub const H11_MAX_INCOMPLETE_EVENT_SIZE: usize = 16 * 1024;

/// The `uvicorn.Config` settings the port reproduces (uvicorn 0.54.0).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UvicornConfig {
    pub host: String,
    pub port: u16,
    /// `loop`: winloop's factory on Windows, `"auto"` elsewhere.
    pub event_loop: &'static str,
    pub http: &'static str,
    pub ws: &'static str,
    pub lifespan: &'static str,
    pub log_level: &'static str,
    pub access_log: bool,
    pub interface: &'static str,
    /// uvicorn's `ProxyHeadersMiddleware` runs: `X-Forwarded-For` and
    /// `X-Forwarded-Proto` from a client in `forwarded_allow_ips` set the
    /// scope's client and scheme.
    pub proxy_headers: bool,
    pub forwarded_allow_ips: String,
    pub server_header: bool,
    pub date_header: bool,
    pub root_path: &'static str,
    pub limit_concurrency: Option<u32>,
    pub limit_max_requests: Option<u32>,
    /// Unread: the daemon hands uvicorn a socket already listening.
    pub backlog: u32,
    pub timeout_keep_alive: u32,
    pub timeout_notify: u32,
    pub timeout_graceful_shutdown: u32,
    /// None: h11's default, [`H11_MAX_INCOMPLETE_EVENT_SIZE`].
    pub h11_max_incomplete_event_size: Option<usize>,
    pub workers: u32,
}

/// `_uvicorn_config(app, host, port)` with `sys.platform == "win32"` given
/// and `FORWARDED_ALLOW_IPS` as the environment holds it.
pub fn uvicorn_config(
    win32: bool,
    host: &str,
    port: u16,
    forwarded_env: Option<&str>,
) -> UvicornConfig {
    UvicornConfig {
        host: host.to_string(),
        port,
        event_loop: if win32 {
            "winloop:new_event_loop"
        } else {
            "auto"
        },
        http: "auto",
        ws: "auto",
        lifespan: "on",
        log_level: "warning",
        access_log: false,
        interface: "auto",
        proxy_headers: true,
        forwarded_allow_ips: forwarded_env.unwrap_or(FORWARDED_ALLOW_IPS).to_string(),
        server_header: true,
        date_header: true,
        root_path: "",
        limit_concurrency: None,
        limit_max_requests: None,
        backlog: 2048,
        timeout_keep_alive: 5,
        timeout_notify: 30,
        timeout_graceful_shutdown: GRACEFUL_SHUTDOWN_SECONDS,
        h11_max_incomplete_event_size: None,
        workers: 1,
    }
}
