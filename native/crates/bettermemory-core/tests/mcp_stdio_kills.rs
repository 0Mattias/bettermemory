//! Cases a plausible wrong `mcp_stdio` fails, each named for the mutant
//! it kills.

use bettermemory_core::mcp_message::Message;
use bettermemory_core::mcp_stdio::{
    frame, frame_here, read_line, read_lines, Inbound, LineReader, LINESEP,
};
use bettermemory_core::pyvalue::PyValue;

const REQ: &str = r#"{"jsonrpc":"2.0","id":1,"method":"m"}"#;
const NOTE: &str = r#"{"jsonrpc":"2.0","method":"n"}"#;

fn lines(reads: &[&[u8]]) -> Vec<(usize, String)> {
    read_lines(reads.iter().copied())
}

fn kind(line: &str) -> &'static str {
    match read_line(line) {
        Inbound::Message(m) => m.kind(),
        Inbound::Dropped => "dropped",
        Inbound::NotPorted(why) => panic!("{why}"),
    }
}

/// A reader that ends a line only at `"\n"` reads `REQ\rNOTE\n` as one
/// line, which no JSON reader takes; the reference reads two messages.
#[test]
fn a_lone_cr_ends_a_line() {
    let got = lines(&[format!("{REQ}\r{NOTE}\n").as_bytes()]);
    assert_eq!(got, [(0, format!("{REQ}\n")), (0, format!("{NOTE}\n"))]);
    assert_eq!(kind(&got[0].1), "JSONRPCRequest");
    assert_eq!(kind(&got[1].1), "JSONRPCNotification");
}

/// A `"\r"` in a message's whitespace splits it: both halves are dropped,
/// where a reader keeping the message whole would run the request.
#[test]
fn a_cr_in_whitespace_splits_a_message_and_both_halves_are_dropped() {
    let got = lines(&[b"{\"jsonrpc\":\"2.0\",\r\"id\":1,\"method\":\"m\"}\n"]);
    assert_eq!(got.len(), 2);
    assert!(got.iter().all(|(_, l)| kind(l) == "dropped"));
}

/// A `"\r"` ending a read is held until the next read says whether a
/// `"\n"` follows: a reader that hands the line on at once (and then
/// reads the `"\n"` as an empty line) answers an extra line.
#[test]
fn a_cr_at_the_end_of_a_read_waits_for_the_next() {
    let got = lines(&[format!("{REQ}\r").as_bytes(), b"\n"]);
    assert_eq!(got, [(1, format!("{REQ}\n"))]);
    let mut reader = LineReader::new();
    assert!(reader.feed(format!("{REQ}\r").as_bytes()).is_empty());
    assert!(reader.feed(b"").is_empty(), "an empty read says nothing");
    assert_eq!(reader.feed(b"x"), [format!("{REQ}\n")]);
    assert_eq!(reader.finish(), ["x"]);
    // At the end of input the held `"\r"` ends its line.
    assert_eq!(
        lines(&[format!("{REQ}\r").as_bytes()]),
        [(1, format!("{REQ}\n"))]
    );
    // `"\r\r\n"` is two line ends, `"\n\r"` two as well.
    assert_eq!(
        lines(&[b"a\r", b"\r", b"\nb"]),
        [(1, "a\n".into()), (2, "\n".into()), (3, "b".into())]
    );
    assert_eq!(
        lines(&[b"a\n\rb"]),
        [(0, "a\n".into()), (0, "\n".into()), (1, "b".into())]
    );
}

/// `str.splitlines` would end a line at U+2028, U+2029, U+0085, a
/// vertical tab, a form feed and U+001C to U+001E: the reader does not.
#[test]
fn u2028_and_the_other_splitlines_breaks_end_no_line() {
    let line = "{\"jsonrpc\":\"2.0\",\"method\":\"a\u{2028}b\u{2029}c\u{85}d\"}\n";
    let got = lines(&[line.as_bytes()]);
    assert_eq!(got, [(0, line.to_owned())]);
    assert_eq!(kind(line), "JSONRPCNotification");
    for c in ['\u{b}', '\u{c}', '\u{1c}', '\u{1d}', '\u{1e}'] {
        let text = format!("a{c}b\n");
        assert_eq!(lines(&[text.as_bytes()]), [(0, text.clone())]);
    }
}

/// A sequence cut between reads is joined: decoding each read alone
/// would give two U+FFFD for an `é` cut in two.
#[test]
fn a_split_sequence_is_joined_and_an_invalid_one_replaced() {
    let got = lines(&[b"{\"jsonrpc\":\"2.0\",\"method\":\"\xc3", b"\xa9\"}\n"]);
    assert_eq!(got[0].1, "{\"jsonrpc\":\"2.0\",\"method\":\"\u{e9}\"}\n");
    // One U+FFFD per maximal subpart: `\xe2\x82` then `x` is one, a
    // surrogate's three bytes are three, `\xf0\x9f\x98` at the end one.
    let got = lines(&[b"\xe2\x82x\xed\xa0\x80", b"\xf0\x9f\x98"]);
    assert_eq!(
        got,
        [(2, "\u{fffd}x\u{fffd}\u{fffd}\u{fffd}\u{fffd}".into())]
    );
    // The replaced text inside a string still reads.
    let line = "{\"jsonrpc\":\"2.0\",\"method\":\"a\u{fffd}b\"}\n";
    assert_eq!(
        lines(&[b"{\"jsonrpc\":\"2.0\",\"method\":\"a\xffb\"}\n"])[0].1,
        line
    );
    assert_eq!(kind(line), "JSONRPCNotification");
}

/// A byte order mark is a character of the line (`utf-8`, not
/// `utf-8-sig`), and JSON does not read it: the line is dropped.
#[test]
fn a_byte_order_mark_is_kept_and_drops_its_line() {
    let got = lines(&[format!("\u{feff}{REQ}\n").as_bytes()]);
    assert_eq!(got[0].1, format!("\u{feff}{REQ}\n"));
    assert_eq!(kind(&got[0].1), "dropped");
}

/// JSON mode reads what `validate_python(from_json(...))` reads: `NaN`
/// and `Infinity`, a float `id` that makes a notification, a `code` from
/// a string or a bool, a repeated key's last value; and refuses a lone
/// surrogate escape, nesting past 200 levels and a fractional `code`.
#[test]
fn json_mode_takes_the_same_member_as_python_mode() {
    let req =
        |params: &str| format!(r#"{{"jsonrpc":"2.0","id":1,"method":"m","params":{params}}}"#);
    assert_eq!(kind(&req(r#"{"a":NaN,"b":-Infinity}"#)), "JSONRPCRequest");
    assert_eq!(
        kind(r#"{"jsonrpc":"2.0","id":1.0,"method":"m"}"#),
        "JSONRPCNotification"
    );
    assert_eq!(
        kind(r#"{"jsonrpc":"2.0","id":true,"method":"m"}"#),
        "JSONRPCNotification"
    );
    assert_eq!(kind(r#"{"jsonrpc":"2.0","id":1.0,"result":{}}"#), "dropped");
    let error = |code: &str| {
        format!(r#"{{"jsonrpc":"2.0","id":1,"error":{{"code":{code},"message":"e"}}}}"#)
    };
    assert_eq!(kind(&error(r#"" 12 ""#)), "JSONRPCError");
    assert_eq!(kind(&error("true")), "JSONRPCError");
    assert_eq!(kind(&error("1.5")), "dropped");
    assert_eq!(
        kind(r#"{"jsonrpc":"2.0","id":1,"method":5,"method":"b"}"#),
        "JSONRPCRequest"
    );
    assert_eq!(
        kind(r#"{"jsonrpc":"2.0","id":1,"method":"a","method":5}"#),
        "dropped"
    );
    assert_eq!(kind(&req(r#"{"a":"\ud800"}"#)), "dropped");
    // An escaped backslash reads (the fixture holds none: see
    // `gen_mcp_stdio`'s escapes row).
    match read_line(&req(r#"{"a":"\\"}"#)) {
        Inbound::Message(Message::Request { params, .. }) => assert_eq!(
            params,
            Some(PyValue::Dict(vec![(PyValue::str("a"), PyValue::str("\\"))]))
        ),
        other => panic!("{other:?}"),
    }
    let nest = |n: usize| req(&format!("{{\"a\":{}{}}}", "[".repeat(n), "]".repeat(n)));
    assert_eq!(kind(&nest(199)), "JSONRPCRequest");
    assert_eq!(kind(&nest(200)), "dropped");
    // The line's own newline is whitespace; a blank line is dropped.
    assert_eq!(kind(&format!("{REQ}\n")), "JSONRPCRequest");
    assert_eq!(kind("\n"), "dropped");
}

/// A refused line is answered with nothing: no parse error, no invalid
/// request, no message.
#[test]
fn a_dropped_line_is_answered_with_nothing() {
    for line in ["{\n", "[]\n", "{}\n", "{\"jsonrpc\":\"2.0\"}\n", "x\n"] {
        assert_eq!(read_line(line), Inbound::Dropped, "{line:?}");
    }
}

/// Every line feed is written as the line separator, the last one too;
/// on Windows that is `"\r\n"`, elsewhere `"\n"` (`os.linesep`).
#[test]
fn each_line_feed_is_written_as_the_line_separator() {
    assert_eq!(frame(REQ, "\n"), format!("{REQ}\n").into_bytes());
    assert_eq!(frame(REQ, "\r\n"), format!("{REQ}\r\n").into_bytes());
    assert_eq!(frame("a\nb\r", "\r\n"), b"a\r\nb\r\r\n");
    assert_eq!(frame("", "\r\n"), b"\r\n");
    assert_eq!(frame("\u{e9}\u{2028}", "\n"), "\u{e9}\u{2028}\n".as_bytes());
    #[cfg(windows)]
    assert_eq!(LINESEP, "\r\n");
    #[cfg(not(windows))]
    assert_eq!(LINESEP, "\n");
    assert_eq!(frame_here(REQ), frame(REQ, LINESEP));
}

/// The last line may lack its newline and is handed on at the end of
/// input; empty input hands on nothing.
#[test]
fn the_last_line_needs_no_newline() {
    assert_eq!(lines(&[REQ.as_bytes()]), [(1, REQ.to_owned())]);
    assert_eq!(kind(REQ), "JSONRPCRequest");
    assert!(lines(&[]).is_empty());
    assert_eq!(lines(&[b"\xe2\x82"]), [(1, "\u{fffd}".into())]);
}

/// CPython's stateful decoder holds 0xED and 0xA0 to 0xBF at the end of
/// a read (a surrogate cut short), so a `"\r"` before them waits with
/// them; any other invalid pair is replaced at once and the `"\r"` ends
/// its line in the same read. A decoder that replaces at once (Rust's
/// lossy rule alone) hands the line on a read early.
#[test]
fn a_surrogate_half_at_the_end_of_a_read_is_held() {
    let held = lines(&[format!("{REQ}\r").as_bytes(), b"\xed\xa0", b"\x80\n"]);
    assert_eq!(held[0], (2, format!("{REQ}\n")));
    let held = lines(&[b"a\r\xed\xbf"]);
    assert_eq!(held, [(1, "a\n".into()), (1, "\u{fffd}\u{fffd}".into())]);
    let at_once = lines(&[b"a\r\xf4\x90", b"\x80\n"]);
    assert_eq!(at_once[0], (0, "a\n".into()));
    let at_once = lines(&[b"a\r\xed\x80\x80"]);
    assert_eq!(at_once[0], (0, "a\n".into()));
    // Joined with what follows, the three bytes are three replacements.
    let mut reader = LineReader::new();
    assert!(reader.feed(b"a\r\xed\xa0").is_empty());
    assert_eq!(
        reader.feed(b"\x80\n"),
        ["a\n", "\u{fffd}\u{fffd}\u{fffd}\n"]
    );
}
