//! The daemon end to end: `bettermemory-daemon --port 0` over a scratch
//! store, state folder and home, driven over its socket. It writes its
//! state file once bound, answers `/health` without the token, MCP's
//! initialize, `tools/list` and a `memory_search` call at `/mcp` with
//! it, answers a hook route's gate, refuses a second daemon for the same
//! store with `DAEMON_HELD_STATUS`, redirects with the scheme a loopback
//! client's `X-Forwarded-Proto` names, and stops on the shutdown route
//! and on a SIGTERM, removing its state file and keeping the lock file. The
//! connection reader's own decisions (the proxy's trust, the 400 bytes)
//! are checked over their functions.

#![cfg(unix)]

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use bettermemory_serve::conn::{forwarded_scheme, trusted};
use serde_json::Value;

const BIN: &str = env!("CARGO_BIN_EXE_bettermemory-daemon");

fn scratch() -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("bm-serve-loop-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("home")).expect("a scratch folder");
    dir
}

/// A daemon child, killed and reaped when dropped, so a failed assertion
/// leaves no process behind.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}

impl std::ops::Deref for Running {
    type Target = Child;
    fn deref(&self) -> &Child {
        &self.0
    }
}

impl std::ops::DerefMut for Running {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.0
    }
}

fn daemon(root: &Path) -> Running {
    daemon_at(root, "dir")
}

/// The daemon of the store in `root`'s folder `dir`.
fn daemon_at(root: &Path, dir: &str) -> Running {
    Running(
        Command::new(BIN)
            .args(["--port", "0"])
            .current_dir(root)
            .env("HOME", root.join("home"))
            .env("XDG_CONFIG_HOME", root.join("home/.config"))
            .env("BETTERMEMORY_DIR", root.join(dir))
            .env("BETTERMEMORY_KEYS_DIR", root.join("keys"))
            .env("BETTERMEMORY_STATE_DIR", root.join("state"))
            .env_remove("FORWARDED_ALLOW_IPS")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the daemon starts"),
    )
}

fn state_files(root: &Path, ext: &str) -> Vec<PathBuf> {
    let Ok(dir) = std::fs::read_dir(root.join("state")) else {
        return Vec::new();
    };
    dir.filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            name.starts_with("daemon-") && name.ends_with(ext)
        })
        .collect()
}

fn state(root: &Path) -> Value {
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        if let Some(file) = state_files(root, ".json").first() {
            if let Ok(text) = std::fs::read_to_string(file) {
                if let Ok(state) = serde_json::from_str(&text) {
                    return state;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("no state file under {}", root.display());
}

fn exits(child: &mut Child, within: Duration) -> i32 {
    let deadline = Instant::now() + within;
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait().expect("a wait") {
            return status.code().unwrap_or(-1);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    panic!("the daemon did not end within {within:?}");
}

fn stderr_of(child: &mut Child) -> String {
    let mut text = String::new();
    if let Some(mut err) = child.stderr.take() {
        let _ = err.read_to_string(&mut text);
    }
    text
}

/// One request on its own connection: the status, the headers (names
/// lowercased) and the body.
fn send(port: u16, head: &str, body: &str) -> (u16, Vec<(String, String)>, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("a connection");
    stream
        .set_read_timeout(Some(Duration::from_secs(60)))
        .expect("a timeout");
    let request = format!(
        "{head}\r\nHost: 127.0.0.1:{port}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).expect("sent");
    let mut got = Vec::new();
    stream.read_to_end(&mut got).expect("read");
    let text = String::from_utf8(got).expect("UTF-8");
    let (head, body) = text.split_once("\r\n\r\n").expect("a head");
    let mut lines = head.split("\r\n");
    let status = lines.next().expect("a status line")[9..12]
        .parse()
        .expect("a status");
    let headers = lines
        .map(|l| {
            let (n, v) = l.split_once(": ").expect("a header");
            (n.to_ascii_lowercase(), v.to_owned())
        })
        .collect();
    (status, headers, body.to_owned())
}

fn mcp(port: u16, token: &str, body: &str) -> Value {
    let head = format!(
        "POST /mcp HTTP/1.1\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream"
    );
    let (status, _, body) = send(port, &head, body);
    assert_eq!(status, 200, "{body}");
    serde_json::from_str(&body).expect("a JSON reply")
}

#[test]
fn the_daemon_serves_its_store_and_stops_in_order() {
    let root = scratch();
    let mut child = daemon(&root);
    let st = state(&root);
    let port = st["port"].as_u64().expect("a port") as u16;
    let token = st["token"].as_str().expect("a token").to_owned();
    assert_eq!(token.len(), 64);
    assert_eq!(st["pid"], child.id());
    assert_eq!(st["health_proof"], 1);

    let (status, _, body) = send(port, "GET /health HTTP/1.1", "");
    assert_eq!(status, 200);
    let health: Value = serde_json::from_str(&body).expect("JSON");
    assert_eq!(health["status"], "ok");
    assert_eq!(health["pid"], child.id());
    assert_eq!(health["store_orphans"], serde_json::json!([]));
    let nonce = "0123456789abcdef0123456789abcdef";
    let (_, _, body) = send(port, &format!("GET /health?nonce={nonce} HTTP/1.1"), "");
    let proven: Value = serde_json::from_str(&body).expect("JSON");
    assert_eq!(proven["proof"].as_str().map(str::len), Some(64));

    let init = mcp(
        port,
        &token,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#,
    );
    assert_eq!(init["result"]["serverInfo"]["name"], "bettermemory");
    let listed = mcp(
        port,
        &token,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
    );
    let names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .map(|t| t["name"].as_str().expect("a name"))
        .collect();
    assert!(names.contains(&"memory_search"), "{names:?}");
    let found = mcp(
        port,
        &token,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"memory_search","arguments":{"query":"hello"}}}"#,
    );
    assert_eq!(found["result"]["isError"], false, "{found}");

    let head = format!(
        "POST /api/v1/admin/shutdown/ HTTP/1.1\r\nAuthorization: Bearer {token}\r\nX-Forwarded-Proto: https"
    );
    let (status, headers, _) = send(port, &head, "");
    assert_eq!(status, 307);
    let location = headers
        .iter()
        .find(|(n, _)| n == "location")
        .expect("a Location");
    assert_eq!(
        location.1,
        format!("https://127.0.0.1:{port}/api/v1/admin/shutdown")
    );

    let (status, _, _) = send(port, "POST /mcp HTTP/1.1", "");
    assert_eq!(status, 401);

    // The hook routes over the hook pool: a gate's answer, the reference's
    // bytes.
    let head = format!("POST /api/v1/hook/session-start HTTP/1.1\r\nAuthorization: Bearer {token}");
    let (status, _, body) = send(port, &head, "{}");
    assert_eq!(
        (status, body.as_str()),
        (
            200,
            r#"{"stdout":"","surface":"session_brief","ids":[],"chars":0,"rule":"rs-v9","event_id":null}"#
        )
    );

    // A second daemon for the same store waits out the lock and exits.
    let mut second = daemon(&root);
    assert_eq!(exits(&mut second, Duration::from_secs(60)), 75);
    assert!(stderr_of(&mut second).contains("another bettermemory daemon already serves"));

    let head = format!("POST /api/v1/admin/shutdown HTTP/1.1\r\nAuthorization: Bearer {token}");
    let (status, _, body) = send(port, &head, "");
    assert_eq!((status, body.as_str()), (200, r#"{"status":"stopping"}"#));
    assert_eq!(exits(&mut child, Duration::from_secs(60)), 0);
    assert!(state_files(&root, ".json").is_empty());
    assert_eq!(state_files(&root, ".lock").len(), 1);
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_sigterm_stops_the_daemon_as_the_shutdown_route_does() {
    let root = scratch();
    let mut child = daemon(&root);
    let st = state(&root);
    let port = st["port"].as_u64().expect("a port") as u16;
    let (status, _, _) = send(port, "GET /health HTTP/1.1", "");
    assert_eq!(status, 200);
    let killed = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .expect("kill runs");
    assert!(killed.success());
    assert_eq!(exits(&mut child, Duration::from_secs(60)), 0);
    assert!(state_files(&root, ".json").is_empty());
    let _ = std::fs::remove_dir_all(&root);
}

/// A copy of a store that still stands holds no key of its own: the daemon
/// serves it for reading, and nothing is written to its log.
#[test]
fn a_copied_store_is_served_for_reading() {
    let root = scratch();
    let stop = |mut child: Running, port: u16, token: &str| {
        let head = format!("POST /api/v1/admin/shutdown HTTP/1.1\r\nAuthorization: Bearer {token}");
        send(port, &head, "");
        assert_eq!(exits(&mut child, Duration::from_secs(60)), 0);
        stderr_of(&mut child)
    };
    let served = |dir: &str| {
        let child = daemon_at(&root, dir);
        let st = state(&root);
        let port = st["port"].as_u64().expect("a port") as u16;
        (
            child,
            port,
            st["token"].as_str().expect("a token").to_owned(),
        )
    };
    let search = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_search","arguments":{"query":"hello"}}}"#;
    let (child, port, token) = served("dir");
    // The first call records this machine and folder, which a copy cannot.
    mcp(port, &token, search);
    stop(child, port, &token);
    std::fs::create_dir(root.join("copy")).expect("a folder");
    let copy = root.join("copy/memory.sqlite");
    std::fs::copy(root.join("dir/memory.sqlite"), &copy).expect("a copy");

    let (child, port, token) = served("copy");
    let found = mcp(port, &token, search);
    assert_eq!(found["result"]["isError"], false, "{found}");
    let write = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"memory_write","arguments":{"content":"The queue drains at noon.","scopes":["tools"],"review":{"unsafe":0,"secret":0,"standing":0}}}}"#;
    let refused = mcp(port, &token, write);
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    let said = stop(child, port, &token);
    assert!(
        said.contains("every open of this file is read-only"),
        "{said}"
    );
    assert!(said.contains("event search not recorded"), "{said}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_head_h11_refuses_gets_uvicorns_400_and_the_close() {
    let root = scratch();
    let mut child = daemon(&root);
    let st = state(&root);
    let port = st["port"].as_u64().expect("a port") as u16;
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("a connection");
    stream
        .write_all(b"GET /health HTTP/1.1\r\nHost: a\r\nHost: b\r\n\r\n")
        .expect("sent");
    let mut got = Vec::new();
    stream.read_to_end(&mut got).expect("read to the close");
    assert_eq!(
        got,
        b"HTTP/1.1 400 Bad Request\r\ncontent-type: text/plain; charset=utf-8\r\n\
          Connection: close\r\n\r\nInvalid HTTP request received."
    );
    let token = st["token"].as_str().expect("a token");
    let head = format!("POST /api/v1/admin/shutdown HTTP/1.1\r\nAuthorization: Bearer {token}");
    send(port, &head, "");
    assert_eq!(exits(&mut child, Duration::from_secs(60)), 0);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_proxy_trusts_loopback_and_reads_the_last_proto() {
    let v4 = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let v6 = IpAddr::V6(Ipv6Addr::LOCALHOST);
    let other = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1));
    let allow = "127.0.0.1,::1";
    assert!(trusted(v4, allow) && trusted(v6, allow) && !trusted(other, allow));
    assert!(trusted(other, "*") && trusted(other, " 10.0.0.1 ,x"));
    assert!(!trusted(v4, "10.0.0.0/8"));
    let h = |v: &[u8]| vec![(b"x-forwarded-proto".to_vec(), v.to_vec())];
    assert_eq!(
        forwarded_scheme(v4, allow, &h(b"https")),
        Some("https".into())
    );
    assert_eq!(
        forwarded_scheme(v4, allow, &h(b"\xa0wss\x85")),
        Some("wss".into())
    );
    assert_eq!(forwarded_scheme(v4, allow, &h(b"HTTPS")), None);
    assert_eq!(forwarded_scheme(v4, allow, &h(b"ftp")), None);
    assert_eq!(forwarded_scheme(other, allow, &h(b"https")), None);
    let both = [h(b"https"), h(b"http")].concat();
    assert_eq!(forwarded_scheme(v4, allow, &both), Some("http".into()));
}
