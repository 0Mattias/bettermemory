//! `pyhttp` against `pyhttp.jsonl`, `pyhttp_python.jsonl` and
//! `pyhttp_platform.jsonl`: every reply row replayed through a scripted
//! socket (the reply in one piece, in single bytes and in pieces of seven)
//! and through a real listener on 127.0.0.1, a `pc` row through a scripted
//! socket in its own pieces alone, every `_get_hostport` row, the request
//! bytes, the ports outside 0-65535 (D3), and (3.13.13 on macOS alone)
//! the ports as `getaddrinfo` answers them.

mod common;

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

use bettermemory_core::pyhttp::connection::{KNOWN_NAMES, LEGAL_NAME};
use bettermemory_core::pyhttp::response::Left;
use bettermemory_core::pyhttp::{Connection, Error, Response, Socket, StdSocket};
use bettermemory_core::pyre::regex::Regex;
use common::jsonl;
use common::parity::Ledger;
use serde_json::{json, Value};

const TIMEOUT: Duration = Duration::from_secs(10);

/// Pieces (a string, or a list of strings and `[string, n]`) as bytes.
fn unpiece(v: &Value) -> Vec<u8> {
    let text = |s: &str| {
        s.chars()
            .map(|c| u8::try_from(c).expect("latin-1"))
            .collect::<Vec<u8>>()
    };
    match v {
        Value::String(s) => text(s),
        Value::Array(parts) => parts
            .iter()
            .flat_map(|p| match p {
                Value::String(s) => text(s),
                Value::Array(run) => {
                    text(run[0].as_str().unwrap()).repeat(run[1].as_u64().unwrap() as usize)
                }
                other => panic!("a piece: {other}"),
            })
            .collect(),
        other => panic!("pieces: {other}"),
    }
}

/// The generator's `spell`: runs of 16 or more of one byte as `[c, n]`.
fn spell(data: &[u8]) -> Value {
    let mut pieces: Vec<Value> = Vec::new();
    let mut i = 0;
    while i < data.len() {
        let j = i + data[i..].iter().take_while(|&&b| b == data[i]).count();
        let text: String = data[i..j].iter().map(|&b| char::from(b)).collect();
        if j - i >= 16 {
            pieces.push(json!([char::from(data[i]).to_string(), j - i]));
        } else if let Some(Value::String(last)) = pieces.last_mut() {
            last.push_str(&text);
        } else {
            pieces.push(json!(text));
        }
        i = j;
    }
    match pieces.len() {
        0 => json!(""),
        1 if pieces[0].is_string() => pieces.remove(0),
        _ => Value::Array(pieces),
    }
}

fn error(e: &Error) -> Value {
    match e {
        Error::IncompleteRead(p, x) => {
            json!({"c": "IncompleteRead", "p": spell(p), "x": x.as_ref().map(|x| spell(x.as_bytes()))})
        }
        Error::Os(..) | Error::ValueError(_) | Error::InvalidUrl(_) | Error::UnicodeEncodeError => {
            json!({"c": e.class()})
        }
        Error::NotPorted(why) => panic!("declined: {why}"),
        _ => json!({"c": e.class(), "a": e.args().iter().map(|a| spell(a)).collect::<Vec<_>>()}),
    }
}

fn reply<S: Socket>(r: &Response<'_, S>) -> Value {
    let len = r.length.as_ref().map(|l| match l {
        Left::Count(n) => spell(n.to_string().as_bytes()),
        Left::Past(t, 0) => spell(t.as_bytes()),
        Left::Past(..) => panic!("bytes taken before any read"),
    });
    let fields: Vec<Value> = r
        .headers
        .fields
        .iter()
        .map(|(k, v)| json!([spell(k), spell(v)]))
        .collect();
    let mut out = json!({"s": r.status, "r": spell(&r.reason), "v": r.version, "h": fields,
        "ch": r.chunked, "len": len, "wc": r.will_close});
    if let Some(u) = &r.headers.unixfrom {
        out["u"] = spell(u);
    }
    out
}

/// The steps of a row on one connection: `o`, `cl` and `sk`.
fn run_steps<S: Socket>(conn: &mut Connection<S>, steps: &[Value]) -> Value {
    let mut o = Vec::new();
    let mut cl = Value::Null;
    let mut i = 0;
    while i < steps.len() {
        match steps[i].as_str() {
            Some(q) if q.starts_with("q:") => {
                o.push(
                    conn.request(&q[2..], "/x", &[], None)
                        .map_or_else(|e| error(&e), |()| Value::Null),
                );
                i += 1;
            }
            Some("g") => {
                i += 1;
                match conn.getresponse() {
                    Err(e) => {
                        o.push(error(&e));
                        cl = Value::Null;
                        break;
                    }
                    Ok(mut r) => {
                        o.push(reply(&r));
                        while i < steps.len() && !steps[i].is_string() {
                            let amt = steps[i].as_u64().map(|n| n as usize);
                            o.push(r.read(amt).map_or_else(|e| error(&e), |b| spell(&b)));
                            i += 1;
                        }
                        cl = json!(r.isclosed());
                    }
                }
            }
            _ => panic!("a read with no reply: {steps:?}"),
        }
    }
    json!({"o": o, "cl": cl, "sk": !conn.connected})
}

/// A socket that answers each request head sent with the next reply, each
/// `recv` ending at the next multiple of `chunk` bytes of the stream, then
/// the end of the stream; it records what is sent.
#[derive(Default)]
struct Scripted {
    replies: Vec<Vec<u8>>,
    data: Vec<u8>,
    at: usize,
    chunk: usize,
    sent: Vec<u8>,
}

impl Socket for Scripted {
    fn connect(&mut self, _: &str, _: &str, _: Option<Duration>) -> Result<(), Error> {
        Ok(())
    }
    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        let piece = self.chunk - self.at % self.chunk;
        let n = (self.data.len() - self.at).min(buf.len()).min(piece);
        buf[..n].copy_from_slice(&self.data[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
    fn sendall(&mut self, data: &[u8]) -> Result<(), Error> {
        self.sent.extend_from_slice(data);
        if data.ends_with(b"\r\n\r\n") && !self.replies.is_empty() {
            let next = self.replies.remove(0);
            self.data.extend(next);
        }
        Ok(())
    }
    fn set_timeout(&mut self, _: Option<Duration>) -> Result<(), Error> {
        Ok(())
    }
}

fn read_request(s: &mut TcpStream, held: &mut Vec<u8>) -> bool {
    let mut buf = [0u8; 65536];
    while !held.windows(4).any(|w| w == b"\r\n\r\n") {
        match s.read(&mut buf) {
            Ok(0) | Err(_) => return false,
            Ok(n) => held.extend_from_slice(&buf[..n]),
        }
    }
    let end = held.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    held.drain(..end);
    true
}

/// The generator's listener: a reply per request, then its side closed
/// and the client read until it closes.
fn serve(replies: Vec<Vec<u8>>) -> (u16, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = thread::spawn(move || {
        let Ok((mut s, _)) = listener.accept() else {
            return;
        };
        s.set_read_timeout(Some(TIMEOUT)).unwrap();
        let mut held = Vec::new();
        for reply in replies {
            if !read_request(&mut s, &mut held) || s.write_all(&reply).is_err() {
                break;
            }
        }
        let _ = s.shutdown(Shutdown::Write);
        let mut sink = [0u8; 65536];
        while matches!(s.read(&mut sink), Ok(n) if n > 0) {}
    });
    (port, handle)
}

fn replies_of(row: &Value) -> Vec<Vec<u8>> {
    match row.get("xs") {
        Some(xs) => xs.as_array().unwrap().iter().map(unpiece).collect(),
        None => vec![unpiece(&row["x"])],
    }
}

fn check_reply_row(row: &Value) {
    let steps: Vec<Value> = match row.get("s") {
        Some(s) => s.as_array().unwrap().clone(),
        None => vec![json!("q:GET"), json!("g"), Value::Null],
    };
    let want = json!({"o": row["o"], "cl": row["cl"], "sk": row["sk"]});
    let replies = replies_of(row);
    let total: usize = replies.iter().map(Vec::len).sum();
    if let Some(pc) = row.get("pc") {
        // The bytes past a reply follow the pieces: those of the row alone.
        let sock = Scripted {
            replies,
            chunk: pc.as_u64().unwrap() as usize,
            ..Scripted::default()
        };
        let mut conn = Connection::new(sock, "127.0.0.1", Some(7397), Some(TIMEOUT)).unwrap();
        assert_eq!(run_steps(&mut conn, &steps), want, "in pieces: {row}");
        return;
    }
    for chunk in [usize::MAX, 7, 1] {
        if chunk == 1 && total > 70_000 {
            continue;
        }
        let sock = Scripted {
            replies: replies.clone(),
            chunk,
            ..Scripted::default()
        };
        let mut conn = Connection::new(sock, "127.0.0.1", Some(7397), Some(TIMEOUT)).unwrap();
        assert_eq!(
            run_steps(&mut conn, &steps),
            want,
            "scripted in pieces of {chunk}: {row}"
        );
    }
    let (port, handle) = serve(replies);
    let mut conn = Connection::new(
        StdSocket::default(),
        "127.0.0.1",
        Some(i128::from(port)),
        Some(TIMEOUT),
    )
    .unwrap();
    let got = run_steps(&mut conn, &steps);
    drop(conn);
    handle.join().unwrap();
    assert_eq!(got, want, "through a listener: {row}");
}

fn check_hostport(row: &Value) {
    let port = row["port"].as_i64().map(i128::from);
    let got = match Connection::new(Scripted::default(), row["hp"].as_str().unwrap(), port, None) {
        Ok(c) => json!({"h": c.host, "p": c.port}),
        Err(e) => json!({"e": e.class()}),
    };
    let want = match row.get("e") {
        Some(e) => json!({"e": e}),
        None => json!({"h": row["h"], "p": row["p"]}),
    };
    assert_eq!(got, want, "{row}");
}

fn check_request(row: &Value) {
    let rq = &row["rq"];
    let host = rq
        .get("host")
        .and_then(Value::as_str)
        .unwrap_or("127.0.0.1");
    let port = rq.get("port").and_then(Value::as_i64).unwrap_or(8765);
    let mut conn =
        Connection::new(Scripted::default(), host, Some(i128::from(port)), None).unwrap();
    conn.connected = true;
    let hd: Vec<(String, String)> = rq["hd"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            (
                p[0].as_str().unwrap().to_owned(),
                p[1].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    let hd: Vec<(&str, &str)> = hd.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let body = rq
        .get("b")
        .and_then(Value::as_str)
        .map(|b| unpiece(&json!(b)));
    let done = conn.request(
        rq["m"].as_str().unwrap(),
        rq["u"].as_str().unwrap(),
        &hd,
        body.as_deref(),
    );
    let mut got = json!({});
    if let Err(e) = done {
        got["e"] = json!(e.class());
    }
    if !conn.sock.sent.is_empty() || got.get("e").is_none() {
        got["w"] = spell(&conn.sock.sent);
    }
    let mut want = json!({});
    for k in ["e", "w"] {
        if let Some(v) = row.get(k) {
            want[k] = v.clone();
        }
    }
    assert_eq!(got, want, "{row}");
}

fn check_port(row: &Value) {
    let port: i128 = row["port"].as_str().unwrap().parse().unwrap();
    let mut conn =
        Connection::new(StdSocket::default(), "127.0.0.1", Some(port), Some(TIMEOUT)).unwrap();
    let got = conn
        .request("GET", "/", &[], None)
        .err()
        .map(|e| e.class().to_owned());
    assert_eq!(json!(got), row["e"], "{row}");
}

/// The names the port knows `_is_legal_header_name` for are those the row
/// pins legal; where the engine builds the pattern it agrees.
fn check_known_names(row: &Value) {
    let pinned: Vec<(String, bool)> = row["kn"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p[0].as_str().unwrap().to_owned(), p[1].as_bool().unwrap()))
        .collect();
    let names: Vec<&str> = pinned.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, KNOWN_NAMES);
    assert!(pinned.iter().all(|(_, legal)| *legal));
    match Regex::new_bytes(LEGAL_NAME, 0) {
        Ok(re) => {
            for n in names {
                assert!(matches!(
                    re.fullmatch(n.as_bytes(), 0, isize::MAX),
                    Ok(Some(_))
                ));
            }
        }
        Err(e) => assert!(format!("{e:?}").contains("BytesCategory"), "{e:?}"),
    }
}

fn check(row: &Value) {
    if row.get("kn").is_some() {
        check_known_names(row);
    } else if row.get("hp").is_some() {
        check_hostport(row);
    } else if row.get("rq").is_some() {
        check_request(row);
    } else if row.get("port").is_some() {
        check_port(row);
    } else {
        check_reply_row(row);
    }
}

#[test]
fn pyhttp_every_case() {
    let rows = jsonl("pyhttp.jsonl");
    let header = &rows[0];
    assert_eq!(header["cases"].as_u64(), Some(rows.len() as u64 - 1));
    assert_eq!(header["maxline"], json!(bettermemory_core::pyhttp::MAXLINE));
    assert_eq!(
        header["maxheaders"],
        json!(bettermemory_core::pyhttp::MAXHEADERS)
    );
    assert_eq!(
        header["max_interim"],
        json!(bettermemory_core::pyhttp::MAX_INTERIM)
    );
    let stated = header["stated_differences"].as_object().unwrap();
    let mut seen = std::collections::BTreeSet::new();
    let mut differing = 0;
    for row in &rows[1..] {
        if let Some(id) = row.get("difference") {
            assert!(stated.contains_key(id.as_str().unwrap()), "{row}");
            assert!(row.get("reference").is_none(), "{row}");
            seen.insert(id.as_str().unwrap().to_owned());
            differing += 1;
        }
        check(row);
    }
    assert!(!stated.is_empty() && differing > 0);
    let named: std::collections::BTreeSet<String> = stated.keys().cloned().collect();
    assert_eq!(seen, named, "every stated difference has its rows");
    common::assert_count(
        "pyhttp.jsonl",
        rows.len() - 1,
        header["cases"].as_u64().unwrap() as usize,
    );
}

#[test]
fn pyhttp_python_every_case() {
    let name = "pyhttp_python.jsonl";
    let rows = jsonl(name);
    let mut ledger = Ledger::new("pyhttp_python_every_case", name);
    for (i, row) in rows.iter().enumerate() {
        ledger.case(format!("{name}:{}", i + 1), || {
            if i == 0 {
                assert_eq!(row["python"], "3.13.13");
                assert!(row.get("declined").is_none(), "declined: {row}");
                assert_eq!(row["cases"].as_u64(), Some(rows.len() as u64 - 1));
                return;
            }
            check(row);
        });
    }
    ledger.finish(rows.len());
}

#[test]
fn pyhttp_platform_every_case() {
    let name = "pyhttp_platform.jsonl";
    let rows = jsonl(name);
    let mut ledger = Ledger::new("pyhttp_platform_every_case", name);
    for (i, row) in rows.iter().enumerate() {
        ledger.case(format!("{name}:{}", i + 1), || {
            if i == 0 {
                assert_eq!(row["python"], "3.13.13");
                assert!(row.get("declined").is_none(), "declined: {row}");
                assert_eq!(row["cases"].as_u64(), Some(rows.len() as u64 - 1));
                return;
            }
            check(row);
        });
    }
    ledger.finish(rows.len());
}
