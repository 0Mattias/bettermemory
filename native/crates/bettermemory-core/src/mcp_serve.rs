//! The MCP server over a pair of byte streams, as `mcp.run("stdio")`
//! runs it: [`mcp_stdio`](crate::mcp_stdio)'s lines read and written, each
//! request answered by the [`Kernel`] inside `identity.middleware`
//! ([`crate::identity::wire`]), whose caller is lent to the tools for the
//! call (`publish`, an argument).
//!
//! Stated differences: requests are answered one at a time, in the order
//! they came, where the SDK starts a task for each; the replies carry the
//! same ids, and a store takes one writer at a time either way. A
//! `notifications/cancelled` finds its request answered already. A line
//! the input ends without a newline is read as a line.
//!
//! The input is read on a thread of its own, so that a client asked for
//! its roots and silent costs `ROOTS_TIMEOUT` and no more. What arrives
//! while the roots are awaited is kept and handled next, in order. The
//! thread ends with the input.

use std::collections::VecDeque;
use std::future::Future;
use std::io::{self, Read, Write};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use crate::identity::wire::WireContext;
use crate::identity::wire::{middleware, RequestId as WireId, Roots, RootsChannel, Session};
use crate::identity::Published;
use crate::mcp_call::{Chain, Connection, Kernel, Reply, RpcError};
use crate::mcp_http::{envelope, now};
use crate::mcp_message::{Message, RequestId};
use crate::mcp_stdio::{frame_here, read_line, Inbound, LineReader};
use crate::pyvalue::{PyStr, PyValue};
use crate::unicode::cps;

/// JSON-RPC's internal error, for a request this build does not serve.
const INTERNAL_ERROR: i64 = -32603;
/// How much is read at a time.
const READ: usize = 1 << 16;

/// What the process gives the server besides the kernel.
pub struct Process<'a> {
    /// `os.environ.get`.
    pub env: &'a (dyn Fn(&str) -> Option<PyStr> + Sync),
    /// `os.getcwd()`, None where it raises.
    pub cwd: &'a (dyn Fn() -> Option<PyStr> + Sync),
    /// Lends the caller to the tools while the answer lives.
    pub publish: &'a dyn Fn(&Published) -> Box<dyn std::any::Any>,
    /// Where a line the server drops is logged.
    pub log: &'a dyn Fn(&str),
}

/// The two streams: the messages in, and the lines out.
struct Wire<W> {
    lines: Receiver<io::Result<String>>,
    /// Messages that came while a reply of the client's was awaited.
    kept: VecDeque<Message>,
    out: W,
    /// The next id of a request to the client.
    asked: u64,
    /// The first error writing met, which ends the server.
    broken: Option<io::Error>,
}

impl<W: Write> Wire<W> {
    fn send(&mut self, json: &[u8]) {
        if self.broken.is_some() {
            return;
        }
        let framed = frame_here(&String::from_utf8_lossy(json));
        let sent = self.out.write_all(&framed).and_then(|()| self.out.flush());
        self.broken = sent.err();
    }

    /// `roots/list` asked of the client: the roots' URIs, or None for a
    /// refusal, a silence past `timeout` or the end of the input.
    fn list_roots(&mut self, timeout: Duration, log: &dyn Fn(&str)) -> Option<Vec<Option<PyStr>>> {
        let id = RequestId::Int(self.asked.to_string());
        self.asked += 1;
        self.send(
            format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{},\"method\":\"roots/list\"}}",
                self.asked - 1
            )
            .as_bytes(),
        );
        let until = Instant::now() + timeout;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let line = match self.lines.recv_timeout(left) {
                Ok(Ok(line)) => line,
                Ok(Err(e)) => {
                    log(&format!("stdin: {e}"));
                    return None;
                }
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => return None,
            };
            match parsed(&line, log) {
                Some(Message::Response { id: of, result }) if of == id => return uris(&result),
                Some(Message::Error { id: Some(of), .. }) if of == id => return None,
                Some(other) => self.kept.push_back(other),
                None => {}
            }
        }
    }
}

/// `[str(root.uri or "") for root in result.roots]`; None for a result
/// that is no `ListRootsResult`.
fn uris(result: &PyValue) -> Option<Vec<Option<PyStr>>> {
    let Some(PyValue::List(roots)) = result.get("roots") else {
        return None;
    };
    roots
        .iter()
        .map(|root| match root.get("uri") {
            Some(PyValue::Str(uri)) => Some(Some(uri.clone())),
            _ => None,
        })
        .collect()
}

fn parsed(line: &str, log: &dyn Fn(&str)) -> Option<Message> {
    match read_line(line) {
        Inbound::Message(message) => Some(message),
        Inbound::Dropped => {
            log("a line that is no JSON-RPC message was dropped");
            None
        }
        Inbound::NotPorted(why) => {
            log(&format!(
                "a message this build does not read was dropped: {why}"
            ));
            None
        }
    }
}

/// One request or notification as `identity.middleware` reads it.
struct Context<'a, W> {
    method: PyStr,
    id: Option<WireId>,
    client: Option<PyValue>,
    wire: Mutex<&'a mut Wire<W>>,
    log: Mutex<Vec<String>>,
}

impl<W> WireContext for Context<'_, W> {
    type Key = ();

    fn method(&self) -> Option<PyStr> {
        Some(self.method.clone())
    }

    fn headers(&self) -> Option<Vec<(PyStr, PyStr)>> {
        None
    }

    fn client_info(&self) -> Option<(Option<PyStr>, Option<PyStr>)> {
        let info = self.client.as_ref()?.get("clientInfo")?;
        let text = |key| match info.get(key) {
            Some(PyValue::Str(s)) => Some(s.clone()),
            _ => None,
        };
        Some((text("name"), text("version")))
    }

    fn request_id(&self) -> Option<WireId> {
        self.id.clone()
    }

    fn session(&self) -> Session<()> {
        Session::Keyed(())
    }
}

impl<W: Write + Send> RootsChannel for Context<'_, W> {
    fn declares_roots(&self) -> bool {
        let declared = self
            .client
            .as_ref()
            .and_then(|c| c.get("capabilities"))
            .and_then(|c| c.get("roots"));
        !matches!(declared, None | Some(PyValue::None))
    }

    fn list_roots(
        &self,
        timeout: Duration,
    ) -> impl Future<Output = Option<Vec<Option<PyStr>>>> + Send {
        async move {
            let said = std::cell::RefCell::new(Vec::new());
            let mut wire = self.wire.lock().unwrap_or_else(|e| e.into_inner());
            let found = wire.list_roots(timeout, &|line| said.borrow_mut().push(line.to_owned()));
            self.log
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .extend(said.into_inner());
            found
        }
    }
}

/// The server's middleware for one request.
struct Identified<'a, W> {
    context: Context<'a, W>,
    roots: &'a Roots<()>,
    process: &'a Process<'a>,
}

impl<W: Write + Send> Chain for Identified<'_, W> {
    async fn call<T>(
        &mut self,
        _method: &[u32],
        next: impl AsyncFnOnce() -> Result<T, RpcError>,
    ) -> Result<T, RpcError> {
        let (env, cwd) = (self.process.env, self.process.cwd);
        let mut published = Published::default();
        middleware(
            &self.context,
            self.roots,
            &mut published,
            &mut |name| env(name),
            &mut || cwd(),
            async |caller: &mut Published| {
                let _lent = (self.process.publish)(caller);
                next().await
            },
        )
        .await
    }
}

fn wire_id(id: &RequestId) -> WireId {
    match id {
        RequestId::Int(digits) => WireId::Int(digits.clone()),
        RequestId::Str(text) => WireId::Str(text.clone()),
    }
}

/// An absent or `null` `params` alike.
fn given(params: Option<PyValue>) -> Option<PyValue> {
    params.filter(|p| *p != PyValue::None)
}

fn reader(mut input: impl Read, lines: &std::sync::mpsc::Sender<io::Result<String>>) {
    let mut reader = LineReader::new();
    let mut buffer = vec![0; READ];
    loop {
        let read = match input.read(&mut buffer) {
            Ok(0) => {
                for line in reader.finish() {
                    let _ = lines.send(Ok(line));
                }
                return;
            }
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => {
                let _ = lines.send(Err(e));
                return;
            }
        };
        for line in reader.feed(&buffer[..read]) {
            if lines.send(Ok(line)).is_err() {
                return;
            }
        }
    }
}

/// Serves one connection until its input ends or its output breaks.
pub fn serve<R, W>(
    kernel: &Kernel<'_>,
    process: &Process<'_>,
    input: R,
    output: W,
) -> io::Result<()>
where
    R: Read + Send + 'static,
    W: Write + Send,
{
    let (sender, lines) = channel();
    thread::spawn(move || reader(input, &sender));
    let mut wire = Wire {
        lines,
        kept: VecDeque::new(),
        out: output,
        asked: 1,
        broken: None,
    };
    let (mut connection, roots) = (Connection::default(), Roots::default());
    loop {
        if let Some(e) = wire.broken.take() {
            return Err(e);
        }
        let message = match wire.kept.pop_front() {
            Some(message) => message,
            None => match wire.lines.recv() {
                Err(_) => return Ok(()),
                Ok(line) => match parsed(&line?, process.log) {
                    Some(message) => message,
                    None => continue,
                },
            },
        };
        let (id, method, params) = match message {
            Message::Request { id, method, params } => (Some(wire_id(&id)), method, given(params)),
            Message::Notification { method, params } => (None, method, given(params)),
            // An answer to nothing that is still asked.
            Message::Response { .. } | Message::Error { .. } => continue,
        };
        let mut chain = Identified {
            context: Context {
                method: method.clone(),
                id: id.clone(),
                client: connection.client_params.clone(),
                wire: Mutex::new(&mut wire),
                log: Mutex::default(),
            },
            roots: &roots,
            process,
        };
        let answered = match &id {
            None => {
                now(kernel.notify(&mut connection, &mut chain, &method, params.as_ref()));
                None
            }
            Some(_) => now(kernel.request(&mut connection, &mut chain, &method, params.as_ref())),
        };
        for line in chain.context.log.into_inner().unwrap_or_default() {
            (process.log)(&line);
        }
        let Some(id) = id else { continue };
        let refused = |text: &str| {
            let error = RpcError {
                code: INTERNAL_ERROR,
                message: cps(text),
                data: None,
            };
            envelope(Some(&id), "error", &error.value())
        };
        let body = match answered {
            Some(Reply::Result(value)) => envelope(Some(&id), "result", &value),
            Some(Reply::Error(e)) => envelope(Some(&id), "error", &e.value()),
            Some(Reply::NotPorted(why)) => {
                refused(&format!("unavailable in this native build: {why}"))
            }
            None => refused("Internal error"),
        };
        match body.or_else(|| refused("Internal error")) {
            Some(body) => wire.send(&body),
            None => (process.log)("a reply could not be written"),
        }
    }
}
