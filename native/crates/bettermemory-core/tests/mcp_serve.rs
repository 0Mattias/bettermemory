//! `mcp_serve`: the connection's order and what it drops, the roots asked
//! of the client once, and the trial entry as a process on a store it is
//! given.

use std::any::Any;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use bettermemory_core::live::{publish, published};
use bettermemory_core::mcp_args::ToolArguments;
use bettermemory_core::mcp_call::{Call, Kernel, Tools};
use bettermemory_core::mcp_params::SdkParams;
use bettermemory_core::mcp_serve::{serve, Process};
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::tool_handlers::Failure;
use bettermemory_core::unicode::{cps, to_string};
use serde_json::{json, Value};

/// Answers each call with the caller it was made for.
struct Caller;

impl Tools for Caller {
    fn call(&self, _: Call) -> Result<PyValue, Failure> {
        let caller = published();
        let client = caller.current_actor().and_then(|a| a.client.clone());
        let text = |v: Option<Vec<u32>>| v.map_or(PyValue::None, PyValue::Str);
        let root = caller.current().and_then(|c| c.workspace.path.clone());
        Ok(PyValue::Dict(vec![
            (PyValue::str("client"), text(client)),
            (PyValue::str("root"), text(root)),
        ]))
    }
}

/// An input a test feeds as it goes; dropping the sender ends it.
struct Fed(Receiver<Vec<u8>>, Vec<u8>);

impl Read for Fed {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.1.is_empty() {
            match self.0.recv() {
                Ok(bytes) => self.1 = bytes,
                Err(_) => return Ok(0),
            }
        }
        let n = self.1.len().min(out.len());
        out[..n].copy_from_slice(&self.1[..n]);
        self.1.drain(..n);
        Ok(n)
    }
}

/// Hands each write to the test, whole lines at a time.
struct Lines(Sender<Value>);

impl Write for Lines {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let line: Value = serde_json::from_slice(bytes).expect("one message a write");
        self.0
            .send(line)
            .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Client {
    to: Option<Sender<Vec<u8>>>,
    from: Receiver<Value>,
    server: thread::JoinHandle<(io::Result<()>, Vec<String>)>,
}

impl Client {
    fn start() -> Client {
        let (to, input) = channel();
        let (out, from) = channel();
        let server = thread::spawn(move || {
            let logged = Mutex::new(Vec::new());
            let kernel = Kernel {
                params: &SdkParams,
                arguments: &ToolArguments,
                tools: &Caller,
                version: "0",
            };
            let process = Process {
                env: &|_| None,
                cwd: &|| Some(cps("/cwd")),
                publish: &|c| Box::new(publish(c)) as Box<dyn Any>,
                log: &|line| logged.lock().unwrap().push(line.to_owned()),
            };
            let done = serve(&kernel, &process, Fed(input, Vec::new()), Lines(out));
            let lines = logged.lock().unwrap().clone();
            (done, lines)
        });
        Client {
            to: Some(to),
            from,
            server,
        }
    }

    fn raw(&self, bytes: &[u8]) {
        self.to.as_ref().unwrap().send(bytes.to_vec()).unwrap();
    }

    fn send(&self, message: Value) {
        self.raw(format!("{message}\n").as_bytes());
    }

    fn next(&self) -> Value {
        self.from
            .recv_timeout(Duration::from_secs(20))
            .expect("a message from the server")
    }

    fn open(&self, capabilities: Value) {
        self.send(
            json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": capabilities,
            "clientInfo": {"name": "tester", "version": "7"}}}),
        );
        assert_eq!(self.next()["id"], 0);
        self.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    }

    fn end(mut self) -> (io::Result<()>, Vec<String>) {
        self.to = None;
        self.server.join().unwrap()
    }
}

fn search(id: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
           "params": {"name": "memory_show", "arguments": {"id": "x"}}})
}

fn answered(reply: &Value) -> Value {
    serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[test]
fn requests_are_answered_in_order_for_the_client_that_shook_hands() {
    let client = Client::start();
    client.open(json!({}));
    client.send(search(json!("a")));
    client.send(json!({"jsonrpc": "2.0", "id": 2, "method": "ping", "params": null}));
    client.send(json!({"jsonrpc": "2.0", "id": 3, "method": "no/such"}));
    let first = client.next();
    assert_eq!(first["id"], "a");
    assert_eq!(
        answered(&first),
        json!({"client": "tester", "root": "/cwd"})
    );
    assert_eq!(
        client.next(),
        json!({"jsonrpc": "2.0", "id": 2, "result": {}})
    );
    let third = client.next();
    assert_eq!(
        (&third["id"], &third["error"]["code"]),
        (&json!(3), &json!(-32601))
    );
    let (done, logged) = client.end();
    done.unwrap();
    assert!(logged.is_empty(), "{logged:?}");
}

#[test]
fn a_line_that_is_no_message_is_dropped_and_a_cut_one_joined() {
    let client = Client::start();
    client.open(json!({}));
    client.raw(b"not json\n\n[]\n{\"jsonrpc\":\"2.0\",\"id\":1,");
    client.raw(b"\"method\":\"ping\"}\r\n");
    assert_eq!(client.next()["id"], 1);
    client.raw(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}");
    let from = client.from;
    drop(client.to);
    assert_eq!(from.recv_timeout(Duration::from_secs(20)).unwrap()["id"], 2);
    let (done, logged) = client.server.join().unwrap();
    done.unwrap();
    assert_eq!(logged.len(), 3, "{logged:?}");
}

#[test]
fn a_tool_before_the_handshake_is_refused() {
    let client = Client::start();
    client.send(search(json!(1)));
    assert_eq!(client.next()["error"]["code"], -32602);
    client.end().0.unwrap();
}

#[test]
fn the_roots_are_asked_once_and_what_came_meanwhile_is_answered_next() {
    let client = Client::start();
    client.open(json!({"roots": {}}));
    client.send(search(json!(1)));
    let asked = client.next();
    assert_eq!(asked["method"], "roots/list");
    client.send(json!({"jsonrpc": "2.0", "id": 2, "method": "ping"}));
    client.send(json!({"jsonrpc": "2.0", "id": 99, "result": {"roots": []}}));
    client.send(json!({"jsonrpc": "2.0", "id": asked["id"],
        "result": {"roots": [{"uri": "file:///work/here", "name": "here"}]}}));
    let first = client.next();
    assert_eq!(first["id"], 1);
    assert_eq!(answered(&first)["root"], "/work/here");
    assert_eq!(client.next()["id"], 2);
    client.send(search(json!(3)));
    let third = client.next();
    assert_eq!(
        (&third["id"], &answered(&third)["root"]),
        (&json!(3), &json!("/work/here"))
    );
    client.end().0.unwrap();
}

#[test]
fn a_client_silent_on_its_roots_costs_the_bound_once() {
    let client = Client::start();
    client.open(json!({"roots": {}}));
    let start = Instant::now();
    client.send(search(json!(1)));
    assert_eq!(client.next()["method"], "roots/list");
    assert_eq!(answered(&client.next())["root"], "/cwd");
    let waited = start.elapsed();
    assert!(waited >= Duration::from_millis(1900), "{waited:?}");
    assert!(waited < Duration::from_secs(10), "{waited:?}");
    client.send(search(json!(2)));
    assert_eq!(client.next()["id"], 2);
    client.end().0.unwrap();
}

/// Answers the `roots/list` the server sent with one folder.
fn answer_roots(client: &Client, asked: &Value, uri: &str) {
    assert_eq!(asked["method"], "roots/list", "{asked}");
    client.send(json!({"jsonrpc": "2.0", "id": asked["id"], "result": {"roots": [{"uri": uri}]}}));
}

#[test]
fn a_client_that_moved_is_asked_for_its_roots_again() {
    let client = Client::start();
    client.open(json!({"roots": {"listChanged": true}}));
    client.send(search(json!(1)));
    answer_roots(&client, &client.next(), "file:///work/one");
    assert_eq!(answered(&client.next())["root"], "/work/one");
    client.send(json!({"jsonrpc": "2.0", "method": "notifications/roots/list_changed"}));
    client.send(search(json!(2)));
    answer_roots(&client, &client.next(), "file:///work/two");
    assert_eq!(answered(&client.next())["root"], "/work/two");
    client.send(search(json!(3)));
    let third = client.next();
    assert_eq!(
        (&third["id"], &answered(&third)["root"]),
        (&json!(3), &json!("/work/two"))
    );
    client.end().0.unwrap();
}

#[test]
fn an_answer_from_before_a_move_is_not_kept() {
    let client = Client::start();
    client.open(json!({"roots": {"listChanged": true}}));
    client.send(search(json!(1)));
    let asked = client.next();
    client.send(json!({"jsonrpc": "2.0", "method": "notifications/roots/list_changed"}));
    answer_roots(&client, &asked, "file:///work/old");
    assert_eq!(answered(&client.next())["root"], "/work/old");
    client.send(search(json!(2)));
    answer_roots(&client, &client.next(), "file:///work/new");
    assert_eq!(answered(&client.next())["root"], "/work/new");
    client.end().0.unwrap();
}

#[test]
fn a_call_before_the_handshake_does_not_settle_the_roots() {
    let client = Client::start();
    client.send(search(json!(1)));
    assert_eq!(client.next()["error"]["code"], -32602);
    client.open(json!({"roots": {}}));
    client.send(search(json!(2)));
    answer_roots(&client, &client.next(), "file:///work/one");
    assert_eq!(answered(&client.next())["root"], "/work/one");
    client.end().0.unwrap();
}

#[test]
fn a_request_this_build_does_not_serve_is_an_error_not_a_silence() {
    let client = Client::start();
    client.open(json!({}));
    client.send(json!({"jsonrpc": "2.0", "id": 1, "method": "prompts/get",
                       "params": {"name": "x"}}));
    let reply = client.next();
    assert_eq!(reply["id"], 1);
    assert!(reply.get("error").is_some(), "{reply}");
    client.end().0.unwrap();
}

#[test]
fn an_output_nobody_reads_ends_the_server() {
    let client = Client::start();
    client.open(json!({}));
    drop(client.from);
    let to = client.to.unwrap();
    to.send(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n".to_vec())
        .unwrap();
    assert!(client.server.join().unwrap().0.is_err());
}

#[test]
fn the_trial_entry_serves_the_five_tools_and_keeps_the_store() {
    let root = std::env::temp_dir().join(format!("bm-stdio-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let at = |name: &str| root.join(name).to_str().unwrap().to_owned();
    let session = |calls: &[(&str, Value)]| -> Vec<Value> {
        let mut server = Command::new(env!("CARGO_BIN_EXE_bettermemory-stdio"))
            .args(["--store", &at("mem"), "--keys", &at("keys")])
            .args(["--state", &at("state")])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let mut to = server.stdin.take().unwrap();
        let mut from = BufReader::new(server.stdout.take().unwrap()).lines();
        let mut ask = |message: Value| {
            writeln!(to, "{message}").unwrap();
            let line = from.next().unwrap().unwrap();
            serde_json::from_str::<Value>(&line).unwrap()
        };
        ask(
            json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "tester", "version": "7"}}}),
        );
        let replies = calls
            .iter()
            .enumerate()
            .map(|(n, (tool, arguments))| {
                let reply = ask(
                    json!({"jsonrpc": "2.0", "id": n + 1, "method": "tools/call",
                    "params": {"name": tool, "arguments": arguments}}),
                );
                assert_eq!(reply["result"]["isError"], false, "{tool}: {reply}");
                answered(&reply)
            })
            .collect();
        drop(to);
        assert!(server.wait().unwrap().success());
        replies
    };
    let review = json!({"unsafe": 0, "secret": 0, "standing": 0});
    let made = session(&[(
        "memory_write",
        json!({"content": "The queue drains at night.", "scopes": ["ops"], "review": review}),
    )]);
    let id = made[0]["id"].as_str().unwrap().to_owned();
    let read = session(&[
        ("memory_search", json!({"query": "queue drains"})),
        ("memory_show", json!({"id": id})),
        ("memory_update", json!({"id": id, "confidence": "high"})),
        ("memory_remove", json!({"id": id})),
    ]);
    assert_eq!(read[0]["id"], json!(id));
    assert_eq!(read[1]["body"], "The queue drains at night.\n");
    assert_eq!(read[2]["confidence"], "high");
    assert_eq!(read[3]["removed"], json!(id));
    let none = Command::new(env!("CARGO_BIN_EXE_bettermemory-stdio"))
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(none.status.code(), Some(2));
    assert!(to_string(&cps(&String::from_utf8_lossy(&none.stderr)))
        .unwrap()
        .starts_with("usage: "));
    std::fs::remove_dir_all(&root).unwrap();
}

/// An agent in a temporary worktree: the folder its server started in is
/// deleted, and the tools go on without a place.
#[cfg(unix)]
#[test]
fn the_tools_outlive_the_folder_they_started_in() {
    let root = std::env::temp_dir().join(format!("bm-stdio-gone-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let here = root.join("here");
    std::fs::create_dir_all(&here).unwrap();
    let mut server = Command::new(env!("CARGO_BIN_EXE_bettermemory-stdio"))
        .arg("--store")
        .arg(root.join("mem"))
        .arg("--keys")
        .arg(root.join("keys"))
        .arg("--state")
        .arg(root.join("state"))
        .current_dir(&here)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let mut to = server.stdin.take().unwrap();
    let mut from = BufReader::new(server.stdout.take().unwrap()).lines();
    let mut ask = |method: &str, params: Value| {
        let message = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        writeln!(to, "{message}").unwrap();
        serde_json::from_str::<Value>(&from.next().unwrap().unwrap()).unwrap()
    };
    ask(
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {},
               "clientInfo": {"name": "tester", "version": "7"}}),
    );
    let mut call = |tool: &str, arguments: Value| {
        let reply = ask("tools/call", json!({"name": tool, "arguments": arguments}));
        assert_eq!(reply["result"]["isError"], false, "{tool}: {reply}");
        // An empty list is answered without a text.
        if reply["result"]["content"] == json!([]) {
            return Value::Null;
        }
        answered(&reply)
    };
    let review = json!({"unsafe": 0, "secret": 0, "standing": 0});
    let made = call(
        "memory_write",
        json!({"content": "The queue drains at night.", "scopes": ["ops"], "review": review}),
    );
    std::fs::remove_dir(&here).unwrap();
    let id = made["id"].clone();
    // With no place, the record of a project is not in sight of a search.
    let queue = json!({"query": "queue"});
    assert_eq!(call("memory_search", queue.clone()), Value::Null);
    assert_eq!(call("memory_show", json!({"id": id}))["id"], id);
    call("memory_verify", json!({"id": id, "note": "read again"}));
    call("memory_admin", json!({"action": "health"}));
    call("memory_admin", json!({"action": "conflicts"}));
    let other = call(
        "memory_write",
        json!({"content": "Invoices leave on Tuesday.", "scopes": ["ops"], "review": review}),
    );
    assert_eq!(other["status"], "committed", "{other}");
    std::fs::create_dir(&here).unwrap();
    assert_eq!(call("memory_search", queue), Value::Null);
    drop(to);
    assert!(server.wait().unwrap().success());
    std::fs::remove_dir_all(&root).unwrap();
}
