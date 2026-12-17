//! `mcp_stdio` over hostile input: no panic, and each cost linear.
//!
//! - A line of ten megabytes, read whole in one read and in reads of 4 KB,
//!   as a message and as a dropped line.
//! - 100,000 lines in one read.
//! - One byte per read.
//! - A ten-megabyte line that parses and that no member takes.
//! - Invalid UTF-8 throughout, and a `"\r"` ending every read.
//!
//! Each time claim goes through `timing` (ten times the input under
//! `TENFOLD` times the time).

mod timing;

use bettermemory_core::mcp_stdio::{frame, read_line, read_lines, Inbound, LineReader};

fn request_holding(n: usize) -> String {
    format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"m\",\"params\":{{\"t\":\"{}\"}}}}\n",
        "a".repeat(n)
    )
}

fn kind(line: &str) -> &'static str {
    match read_line(line) {
        Inbound::Message(m) => m.kind(),
        Inbound::Dropped => "dropped",
        Inbound::NotPorted(why) => panic!("{why}"),
    }
}

#[test]
fn a_ten_megabyte_line_is_read_whole() {
    let line = request_holding(10_000_000);
    let whole = read_lines([line.as_bytes()]);
    assert_eq!(whole, [(0, line.clone())]);
    let pieces = read_lines(line.as_bytes().chunks(4096));
    assert_eq!(pieces.len(), 1);
    assert_eq!(pieces[0].1, line);
    assert_eq!(kind(&line), "JSONRPCRequest");
    // Cut short of its closing brace, it is dropped.
    assert_eq!(kind(&line[..line.len() - 2]), "dropped");
}

#[test]
fn a_long_line_costs_linear_time_to_read() {
    let small = request_holding(100_000).into_bytes();
    let large = request_holding(1_000_000).into_bytes();
    let run = |data: &[u8]| {
        let lines = read_lines(data.chunks(4096));
        assert_eq!(kind(&lines[0].1), "JSONRPCRequest");
    };
    timing::grows_within(
        "a long line",
        timing::TENFOLD,
        &mut || timing::once(|| run(&small)),
        &mut || timing::once(|| run(&large)),
    );
}

fn many_lines(n: usize) -> Vec<u8> {
    let mut data = Vec::new();
    for i in 0..n {
        let end: &[u8] = match i % 3 {
            0 => b"\n",
            1 => b"\r\n",
            _ => b"\r",
        };
        data.extend_from_slice(
            format!("{{\"jsonrpc\":\"2.0\",\"id\":{i},\"method\":\"m\"}}").as_bytes(),
        );
        data.extend_from_slice(end);
    }
    data
}

#[test]
fn a_hundred_thousand_lines_in_one_read() {
    let data = many_lines(100_000);
    let lines = read_lines([data.as_slice()]);
    assert_eq!(lines.len(), 100_000);
    // The last ends in `"\n"`: every line is handed on in the one read.
    assert!(lines.iter().all(|(at, _)| *at == 0));
    assert_eq!(kind(&lines[54_321].1), "JSONRPCRequest");
    let small = many_lines(10_000);
    let large = many_lines(100_000);
    timing::grows_within(
        "lines in one read",
        timing::TENFOLD,
        &mut || timing::once(|| read_lines([small.as_slice()]).len()),
        &mut || timing::once(|| read_lines([large.as_slice()]).len()),
    );
}

#[test]
fn one_byte_per_read() {
    let data = many_lines(20_000);
    let one = read_lines(data.chunks(1));
    let whole = read_lines([data.as_slice()]);
    assert_eq!(one.len(), whole.len());
    assert!(one.iter().zip(&whole).all(|(a, b)| a.1 == b.1));
    let small = many_lines(2_000);
    let large = many_lines(20_000);
    timing::grows_within(
        "one byte per read",
        timing::TENFOLD,
        &mut || timing::once(|| read_lines(small.chunks(1)).len()),
        &mut || timing::once(|| read_lines(large.chunks(1)).len()),
    );
}

#[test]
fn invalid_bytes_and_held_returns_throughout() {
    // Every byte value, each read ending in a lead byte or a `"\r"`.
    let mut reader = LineReader::new();
    let mut handed = 0;
    for b in 0..=255u8 {
        handed += reader.feed(&[b, 0xf0, 0x9f]).len();
        handed += reader.feed(&[0x98, b'\r']).len();
    }
    handed += reader.finish().len();
    assert!(handed >= 256);
    let junk: Vec<u8> = (0..1_000_000u32)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
        .collect();
    let lines = read_lines(junk.chunks(7));
    assert!(lines
        .iter()
        .all(|(_, l)| kind(l) == "dropped" || kind(l).starts_with("JSONRPC")));
    let small: Vec<u8> = junk[..100_000].to_vec();
    timing::grows_within(
        "invalid bytes",
        timing::TENFOLD,
        &mut || timing::once(|| read_lines(small.chunks(7)).len()),
        &mut || timing::once(|| read_lines(junk.chunks(7)).len()),
    );
}

#[test]
fn a_ten_megabyte_frame() {
    let text = "a\n".repeat(5_000_000);
    let out = frame(&text, "\r\n");
    assert_eq!(out.len(), 15_000_002);
    assert!(out.ends_with(b"a\r\n\r\n"));
}

/// A line that parses and that no member takes: `validate` builds the
/// error text it then drops (`repr` of the line's value for each missing
/// field), linear in the line.
#[test]
fn a_long_refused_line_costs_linear_time() {
    let refused = |n: usize| format!("{{\"x\":\"{}\"}}\n", "a".repeat(n));
    assert_eq!(kind(&refused(10_000_000)), "dropped");
    let (small, large) = (refused(100_000), refused(1_000_000));
    timing::grows_within(
        "a long refused line",
        timing::TENFOLD,
        &mut || timing::once(|| kind(&small)),
        &mut || timing::once(|| kind(&large)),
    );
}
