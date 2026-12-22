//! The rows of `daemon_serve.jsonl` and `daemon_serve_posix.jsonl` built
//! again: `bind` over the machine's loopback sockets with its
//! `_listen_socket` calls counted, the state file into a state folder in
//! memory, and the stop over scripted effects.

use std::collections::BTreeMap;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

use bettermemory_core::daemon_serve::{
    bind_over, listen_socket, BindError, Fault, Serving, StdListen, Stopping,
};
use bettermemory_core::daemon_state::{Host, StateError, StateFs};
use bettermemory_core::datetime::DateTime;
use bettermemory_core::fsdata::{Flavour, MemFs, Numbered, OsError, PyErr};
use bettermemory_core::index_check::Logged;
use bettermemory_core::unicode::{cps, to_string};
use serde_json::{json, Value};

/// A logged line as the generator writes it: `LEVEL message`.
pub fn logged(line: &Logged) -> String {
    format!(
        "{} {}",
        line.level.to_uppercase(),
        to_string(&line.text).expect("a scalar text")
    )
}

/// A port the machine had free a moment ago.
pub fn free_port() -> u16 {
    let probe = TcpListener::bind("127.0.0.1:0").expect("a probe");
    probe.local_addr().expect("its address").port()
}

/// Whether a client's connection reaches `listener` and is accepted.
pub fn accepts(listener: &TcpListener) -> bool {
    let addr = listener.local_addr().expect("its address");
    let Ok(_client) = TcpStream::connect_timeout(&addr, Duration::from_secs(5)) else {
        return false;
    };
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until {
        match listener.accept() {
            Ok(_) => return true,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => return false,
        }
    }
    false
}

/// A `_listen_socket` call.
pub type ListenFn<'l> = dyn FnMut(&str, i64) -> Result<TcpListener, BindError> + 'l;

/// `bind` over a `_listen_socket`: [`bind_over`], or a wrong one.
pub type Binder = dyn Fn(&str, i64, &mut ListenFn<'_>) -> Result<TcpListener, BindError>;

/// `bind`'s own [`Binder`].
pub fn reference_binder(
    host: &str,
    port: i64,
    listen: &mut ListenFn<'_>,
) -> Result<TcpListener, BindError> {
    bind_over(host, port, listen)
}

/// `bind`'s row: the port the row names made real, `binder` run with the
/// `_listen_socket` calls counted, the socket's answers.
pub fn bind_row(row: &Value, binder: &Binder, listen: &mut ListenFn<'_>) -> Value {
    let host = row["host"].as_str().expect("host");
    let spec = &row["port"];
    let mut holder = None;
    let port: i64 = match spec.as_str() {
        Some("free") => i64::from(free_port()),
        Some("held") => {
            let held = listen_socket(&mut StdListen, "127.0.0.1", 0).expect("held");
            let port = held.local_addr().expect("address").port();
            holder = Some(held);
            i64::from(port)
        }
        Some("held_plain") => {
            let held = TcpListener::bind("127.0.0.1:0").expect("held");
            let port = held.local_addr().expect("address").port();
            holder = Some(held);
            i64::from(port)
        }
        Some(other) => panic!("no port {other}"),
        None => spec.as_i64().expect("a port"),
    };
    let mut calls = Vec::new();
    let got = binder(host, port, &mut |h, p| {
        let named = if p == port && p != 0 {
            spec.clone()
        } else {
            json!(p)
        };
        let made = listen(h, p);
        let answer = match &made {
            Ok(_) => "ok".to_string(),
            Err(e) => e.name().to_string(),
        };
        calls.push(json!([named, answer]));
        made
    });
    let r = match got {
        Err(e) => json!({ "raised": e.name() }),
        Ok(sock) => {
            let idle = match sock.accept() {
                Ok(_) => "accepted".to_string(),
                Err(e) => Numbered::of_io(&e).error.class.name().to_string(),
            };
            let addr = sock.local_addr().expect("its address");
            let SocketAddr::V4(v4) = addr else {
                panic!("not AF_INET: {addr}")
            };
            let blocking = idle == "accepted";
            json!({
                "host": v4.ip().to_string(),
                "port": if i64::from(v4.port()) == port && port != 0 { "requested" } else { "ephemeral" },
                "blocking": blocking,
                "family": "AF_INET",
                "type": "SOCK_STREAM",
                "idle": idle,
                "accepts": accepts(&sock),
            })
        }
    };
    drop(holder);
    json!({"k": "bind", "host": host, "port": spec, "calls": calls, "r": r})
}

/// A state folder in memory: every file a name and its bytes, a rename
/// moving one over another.
#[derive(Default)]
pub struct MemState {
    pub files: BTreeMap<Vec<u8>, Vec<u8>>,
}

impl StateFs for MemState {
    type File = Vec<u8>;
    fn owner_only_dir(&mut self, _path: &[u8]) -> Result<(), OsError> {
        Ok(())
    }
    fn open_new(&mut self, path: &[u8]) -> Result<Vec<u8>, OsError> {
        if self.files.contains_key(path) {
            return Err(OsError::new(PyErr::FileExists, "EEXIST"));
        }
        self.files.insert(path.to_vec(), Vec::new());
        Ok(path.to_vec())
    }
    fn write_synced(&mut self, file: Vec<u8>, data: &[u8]) -> Result<(), OsError> {
        self.files.insert(file, data.to_vec());
        Ok(())
    }
    fn unlink(&mut self, path: &[u8]) -> Result<(), OsError> {
        self.files
            .remove(path)
            .map(drop)
            .ok_or(OsError::new(PyErr::FileNotFound, "ENOENT"))
    }
    fn replace(&mut self, src: &[u8], dst: &[u8]) -> Result<(), OsError> {
        let data = self
            .files
            .remove(src)
            .ok_or(OsError::new(PyErr::FileNotFound, "ENOENT"))?;
        self.files.insert(dst.to_vec(), data);
        Ok(())
    }
    fn read(&mut self, path: &[u8]) -> Result<Vec<u8>, OsError> {
        self.files
            .get(path)
            .cloned()
            .ok_or(OsError::new(PyErr::FileNotFound, "ENOENT"))
    }
    fn win32(&self) -> bool {
        false
    }
    fn sleep(&mut self, _seconds: f64) {}
}

/// The state folder of every row; nothing is made at it.
pub const STATE_DIR: &str = "/nonexistent-bm-fixture/state";

/// What `_write_daemon_state` is given and answers, for a row.
pub type WriteState<'w> = dyn FnMut(&Host<'_, MemFs>, &mut MemState, &[u32], &Serving<'_>) -> Result<Logged, StateError>
    + 'w;

/// A `state` row built again through `write`.
pub fn state_row(row: &Value, write: &mut WriteState<'_>) -> Value {
    let fs = MemFs::new(Flavour::Posix);
    let host = Host {
        fs: &fs,
        flavour: Flavour::Posix,
        cwd: b"/",
        cached: false,
    };
    let f: Vec<u32> = row["started"]
        .as_array()
        .expect("started")
        .iter()
        .map(|v| v.as_u64().expect("a field") as u32)
        .collect();
    let started = DateTime::new(i64::from(f[0]), f[1], f[2], f[3], f[4], f[5], f[6], Some(0))
        .expect("a datetime");
    let text = |k: &str| row[k].as_str().expect(k).to_string();
    let (token, version, store, host_name) =
        (text("token"), text("version"), text("store"), text("host"));
    let serving = Serving {
        pid: row["pid"].as_u64().expect("pid") as u32,
        port: row["port"].as_u64().expect("port") as u16,
        token: &token,
        version: &cps(&version),
        store: &cps(&store),
        started: &started,
        host: &cps(&host_name),
    };
    let mut sfs = MemState::default();
    let logs = match write(&host, &mut sfs, &cps(STATE_DIR), &serving) {
        Ok(line) => vec![logged(&line)],
        Err(e) => panic!("not written: {e:?}"),
    };
    let prefix = format!("{STATE_DIR}/");
    let files: serde_json::Map<String, Value> = sfs
        .files
        .iter()
        .map(|(k, v)| {
            let k = String::from_utf8(k.clone()).expect("UTF-8");
            let name = k.strip_prefix(&prefix).expect("in the folder").to_string();
            (name, json!(String::from_utf8(v.clone()).expect("UTF-8")))
        })
        .collect();
    let mut out = row.clone();
    out["files"] = Value::Object(files);
    out["logs"] = json!(logs);
    out
}

fn fault(class: &str) -> Fault {
    match class {
        "RuntimeError" | "OSError" => Fault::Exception(class.to_string()),
        "KeyboardInterrupt" | "SystemExit" => Fault::Base(class.to_string()),
        other => panic!("no class {other}"),
    }
}

/// `_stop_serving`'s effects as a row scripts them, each call counted.
pub struct ScriptStop {
    faults: BTreeMap<String, String>,
    finishes: Vec<Option<String>>,
    settled: bool,
    pub calls: Vec<String>,
}

impl ScriptStop {
    pub fn of(row: &Value) -> ScriptStop {
        let mut faults = BTreeMap::new();
        let mut finishes = Vec::new();
        for (k, v) in row["faults"].as_object().expect("faults") {
            if k == "finish_workers" {
                finishes = v
                    .as_array()
                    .expect("finishes")
                    .iter()
                    .map(|f| f.as_str().map(str::to_string))
                    .collect();
            } else {
                faults.insert(k.clone(), v.as_str().expect("a class").to_string());
            }
        }
        ScriptStop {
            faults,
            finishes,
            settled: row["settled"].as_bool().expect("settled"),
            calls: Vec::new(),
        }
    }

    fn step(&mut self, name: &str) -> Result<(), Fault> {
        self.calls.push(name.to_string());
        match self.faults.get(name) {
            Some(class) => Err(fault(class)),
            None => Ok(()),
        }
    }
}

impl Stopping for ScriptStop {
    fn close_workers(&mut self) -> Result<(), Fault> {
        self.step("close_workers")
    }
    fn stop_watch(&mut self) -> Result<(), Fault> {
        self.step("watch_stop")
    }
    fn settled(&self) -> bool {
        self.settled
    }
    fn settle(&mut self) -> Result<(), Fault> {
        self.step("settle")
    }
    fn finish_workers(&mut self) -> Result<(), Fault> {
        self.calls.push("finish_workers".to_string());
        let next = if self.finishes.is_empty() {
            None
        } else {
            self.finishes.remove(0)
        };
        match next {
            Some(class) => Err(fault(&class)),
            None => Ok(()),
        }
    }
    fn optimize_store(&mut self) -> Result<(), Fault> {
        self.step("optimize")
    }
    fn close_store(&mut self) -> Result<(), Fault> {
        self.step("close_store")
    }
    fn remove_state(&mut self) -> Result<(), Fault> {
        self.step("remove_state")
    }
    fn close_socket(&mut self) -> Result<(), Fault> {
        self.step("close_socket")
    }
}

/// The store path of every `stop` row.
pub const STOP_STORE: &str = "/nonexistent-bm-fixture/store.db";

/// What `_stop_serving` is, for a row.
pub type StopFn = dyn Fn(&mut ScriptStop, &[u32], &mut Vec<Logged>) -> Result<(), Fault>;

/// A `stop` row built again through `stop`.
pub fn stop_row(row: &Value, stop: &StopFn) -> Value {
    let mut script = ScriptStop::of(row);
    let mut log = Vec::new();
    let end = match stop(&mut script, &cps(STOP_STORE), &mut log) {
        Ok(()) => "returned".to_string(),
        Err(f) => f.name().to_string(),
    };
    json!({
        "k": "stop",
        "faults": row["faults"],
        "settled": row["settled"],
        "calls": script.calls,
        "logs": log.iter().map(logged).collect::<Vec<_>>(),
        "end": end,
    })
}
