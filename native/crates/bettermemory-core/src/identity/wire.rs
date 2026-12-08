//! The wire path of `identity.py` (`prime_roots`, `middleware`): a request
//! context read into [`Request`], the roots each connection offers asked
//! once and kept in a table the transport owns, and the resolved caller
//! published for the request around the handler.
//!
//! Nothing here holds a runtime. The transport implements [`WireContext`]
//! (what the reference reads off the SDK's request context) and
//! [`RootsChannel`] (the session's `roots/list` round trip, the timeout
//! enforced by the implementer), owns one [`Roots`] for the server and one
//! [`Published`] per request task, and drives the futures. Cancellation is
//! the future being dropped: nothing is written to the table, and a
//! publication already made is reset.
//!
//! The futures are `Send` whenever the context, its key and the handler's
//! future are, so a transport on a multi-threaded runtime can spawn them.

use std::collections::HashMap;
use std::future::Future;
use std::hash::Hash;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use super::{first_file_root, resolve, Published, Request, Token};
use crate::pyvalue::PyStr;

/// `identity.ROOTS_TIMEOUT_SECONDS` (2.0): how long a `roots/list` may
/// take before the connection is recorded as offering no roots.
///
/// This unit hands the bound to [`RootsChannel::list_roots`] and does not
/// enforce it, since enforcing it needs a timer and so a runtime. The MCP
/// transport unit owes the enforcement (`anyio.fail_after`) and a test
/// that a silent client's first tool call ends within it.
pub const ROOTS_TIMEOUT: Duration = Duration::from_secs(2);

/// The method whose requests prime the roots (`tools/call`).
const TOOL_CALL: &str = "tools/call";

/// The request context's session as the reference's weak table can key it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Session<K> {
    /// `session is None`, or a session that can be weakly referenced but
    /// not hashed (the `TypeError` the table's lookup raises): never
    /// primed, no entry.
    Absent,
    /// A session that cannot be weakly referenced, hashable or not: the
    /// reference asks it on
    /// every tool call and keeps no entry (`WeakKeyDictionary`'s `in`
    /// answers False and its assignment raises a `TypeError` that is
    /// swallowed). The SDK's sessions are weakly referenceable; only a
    /// stand-in is this.
    Unkeyable,
    /// A session the table keys: one entry per connection.
    Keyed(K),
}

/// A JSON-RPC request id as the SDK's `RequestId` admits it: an `int`
/// (strict, so a bool or a float is refused before the middleware runs)
/// or a `str`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RequestId {
    /// The integer's decimal text as the message gave it: an optional `-`
    /// and ASCII digits, of any length.
    Int(String),
    /// The text, code point for code point.
    Str(PyStr),
}

/// `_request_id_of`'s `str(rid)`: an int in canonical decimal (no leading
/// zeros, no sign on zero, any magnitude), a text as it is.
pub fn request_id_text(id: &RequestId) -> PyStr {
    match id {
        RequestId::Str(text) => text.clone(),
        RequestId::Int(digits) => {
            let (negative, magnitude) = match digits.strip_prefix('-') {
                Some(rest) => (true, rest),
                None => (false, digits.as_str()),
            };
            let magnitude = magnitude.trim_start_matches('0');
            let mut out = String::with_capacity(digits.len());
            if magnitude.is_empty() {
                out.push('0');
            } else {
                if negative {
                    out.push('-');
                }
                out.push_str(magnitude);
            }
            crate::unicode::cps(&out)
        }
    }
}

/// What the reference reads off a request context.
pub trait WireContext {
    /// The per-connection session key.
    type Key: Eq + Hash + Clone;
    /// `ctx.method`, None when the context has none.
    fn method(&self) -> Option<PyStr>;
    /// `request.headers.items()`, the pairs whose key and value are both
    /// text (latin-1 decoded by the transport, as Starlette's `Headers`
    /// decodes them); None when the transport has no request headers
    /// (stdio), Some(empty) for HTTP headers without `items`.
    fn headers(&self) -> Option<Vec<(PyStr, PyStr)>>;
    /// `session.client_params.client_info`'s name and version as the
    /// handshake gave them (each None when it is not text); None when
    /// there is no client info.
    fn client_info(&self) -> Option<(Option<PyStr>, Option<PyStr>)>;
    /// The request id as the message gave it, None for a notification;
    /// [`request_of`] spells it with [`request_id_text`].
    fn request_id(&self) -> Option<RequestId>;
    /// The session, as the roots table can key it.
    fn session(&self) -> Session<Self::Key>;
}

/// The session's roots channel.
pub trait RootsChannel {
    /// `session.check_client_capability(ClientCapabilities(roots=...))`;
    /// false also where the check raises (both record no roots).
    fn declares_roots(&self) -> bool;
    /// `session.list_roots()` bounded by `timeout`: the roots' URIs
    /// (`str(root.uri or "")`, None standing for the empty text), or None
    /// for a failure or a timeout.
    /// The bound is the implementer's to enforce (see [`ROOTS_TIMEOUT`]).
    fn list_roots(
        &self,
        timeout: Duration,
    ) -> impl Future<Output = Option<Vec<Option<PyStr>>>> + Send;
}

/// `identity._ROOTS`: each connection's first `file://` root, Some(None)
/// where the client was asked and offered none, absent where nobody has
/// asked. Owned by the transport, which calls [`Roots::forget`] when a
/// connection closes (the weak key's death). Each read and write takes the
/// lock alone, never across a `roots/list`, so two first requests on one
/// connection both ask, as the reference's do.
///
/// A connection's slot carries a generation drawn when its first ask
/// starts. An answer is recorded only into the slot of the generation it
/// was asked under, so an answer that arrives after [`Roots::forget`] is
/// dropped, and a later connection given the same key is asked afresh
/// (the reference's weak key is a new object for a new connection).
#[derive(Debug)]
pub struct Roots<K> {
    table: Mutex<Table<K>>,
}

#[derive(Debug)]
struct Table<K> {
    slots: HashMap<K, Slot>,
    next: u64,
}

#[derive(Debug)]
struct Slot {
    generation: u64,
    /// None while the first ask is out.
    entry: Option<Option<PyStr>>,
}

impl<K> Default for Roots<K> {
    fn default() -> Self {
        Self {
            table: Mutex::new(Table {
                slots: HashMap::new(),
                next: 0,
            }),
        }
    }
}

impl<K: Eq + Hash> Roots<K> {
    fn lock(&self) -> MutexGuard<'_, Table<K>> {
        self.table.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The entry for `session`: None when nobody has asked or the first
    /// ask is still out.
    pub fn get(&self, session: &K) -> Option<Option<PyStr>> {
        self.lock().slots.get(session)?.entry.clone()
    }

    /// The connection is closed: its entry goes, and an ask still out for
    /// it records nothing.
    pub fn forget(&self, session: &K) {
        self.lock().slots.remove(session);
    }

    /// How many connections have an entry.
    pub fn len(&self) -> usize {
        self.lock()
            .slots
            .values()
            .filter(|s| s.entry.is_some())
            .count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The entry when there is one; else the generation an ask starting
    /// now records under, the slot made if the connection has none.
    fn entry_or_generation(&self, session: K) -> Result<Option<PyStr>, u64> {
        let mut table = self.lock();
        if let Some(slot) = table.slots.get(&session) {
            return match &slot.entry {
                Some(entry) => Ok(entry.clone()),
                None => Err(slot.generation),
            };
        }
        let generation = table.next;
        table.next += 1;
        table.slots.insert(
            session,
            Slot {
                generation,
                entry: None,
            },
        );
        Err(generation)
    }

    /// Records `path` for `session` when its slot is still the one of
    /// `generation`.
    fn insert(&self, session: &K, generation: u64, path: Option<PyStr>) {
        if let Some(slot) = self.lock().slots.get_mut(session) {
            if slot.generation == generation {
                slot.entry = Some(path);
            }
        }
    }
}

/// `_principal_of`: the SDK's `authenticated_principal`. The daemon
/// authenticates with its own bearer check and configures no SDK auth, so
/// there is never an access token and the binding answers None.
pub fn authenticated_principal() -> Option<PyStr> {
    None
}

/// The request context as `resolve` reads it: `_headers_of` and
/// `_carries_http` (the headers), `_client_info_of`, `_principal_of`,
/// `_request_id_of`, and `_roots_of` (the table's entry for a keyed
/// session, None otherwise).
pub fn request_of<C: WireContext>(ctx: &C, roots: &Roots<C::Key>) -> Request {
    let root = match ctx.session() {
        Session::Keyed(key) => roots.get(&key).flatten(),
        Session::Absent | Session::Unkeyable => None,
    };
    Request {
        headers: ctx.headers(),
        client_info: ctx.client_info(),
        principal: authenticated_principal(),
        request_id: ctx.request_id().as_ref().map(request_id_text),
        root,
    }
}

/// `prime_roots(ctx)`: the connection's entry when it has one; else, for a
/// client that declares roots, one `roots/list` bounded by
/// [`ROOTS_TIMEOUT`] whose first usable `file://` root (None on a failure,
/// a timeout, no file root or a URI `urlparse` refuses) is recorded and
/// answered. An answer that arrives after the connection was forgotten
/// is answered but not recorded.
pub async fn prime_roots<C: WireContext + RootsChannel>(
    ctx: &C,
    roots: &Roots<C::Key>,
) -> Option<PyStr> {
    let key = match ctx.session() {
        Session::Absent => return None,
        Session::Unkeyable => None,
        Session::Keyed(key) => {
            let generation = roots.entry_or_generation(key.clone());
            match generation {
                Ok(entry) => return entry,
                Err(generation) => Some((key, generation)),
            }
        }
    };
    let mut path = None;
    if ctx.declares_roots() {
        if let Some(uris) = ctx.list_roots(ROOTS_TIMEOUT).await {
            path = first_file_root(&uris).ok().flatten();
        }
    }
    if let Some((key, generation)) = key {
        roots.insert(&key, generation, path.clone());
    }
    path
}

/// Resets the publication when dropped: on return, on a panic, and when
/// the request's future is dropped mid-call.
struct Reset<'a> {
    published: &'a mut Published,
    token: Option<Token>,
}

impl Drop for Reset<'_> {
    fn drop(&mut self) {
        if let Some(token) = self.token.take() {
            self.published.reset(token);
        }
    }
}

/// `middleware(ctx, call_next)`: for a `tools/call`, prime the roots,
/// and on a keyed session the request's root is what `prime_roots`
/// answered (the reference's `resolve` reads back the entry its own call
/// just recorded, so an answer that arrives after the connection was
/// forgotten is still this call's root, never the process cwd or the
/// entry of a later connection with the same key); then publish
/// `resolve` of the request into `published` (the request task's own)
/// and lend it to `call_next`, which reads `published.current()`. The publication is reset however the call
/// ends. `env` and `cwd` are `resolve`'s, `Send` so the future can be.
pub async fn middleware<C, T>(
    ctx: &C,
    roots: &Roots<C::Key>,
    published: &mut Published,
    env: &mut (dyn FnMut(&str) -> Option<PyStr> + Send),
    cwd: &mut (dyn FnMut() -> Option<PyStr> + Send),
    call_next: impl AsyncFnOnce(&mut Published) -> T,
) -> T
where
    C: WireContext + RootsChannel,
{
    let primed = if ctx
        .method()
        .is_some_and(|m| m == crate::unicode::cps(TOOL_CALL))
    {
        Some(prime_roots(ctx, roots).await)
    } else {
        None
    };
    let mut request = request_of(ctx, roots);
    if let (Some(primed), Session::Keyed(_)) = (primed, ctx.session()) {
        request.root = primed;
    }
    let caller = resolve(Some(&request), env, cwd);
    let token = published.publish(caller);
    let guard = Reset {
        published,
        token: Some(token),
    };
    call_next(&mut *guard.published).await
}
