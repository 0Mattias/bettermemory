//! Hostile transcripts through `capture_hook`: 200,000 rows, a reply of
//! 1,000,000 code points against a tail that repeats its prefix, rows
//! that are not UTF-8, a probe text of 100,000 envelopes, and time linear
//! in the rows and in the reply.

mod timing;

use bettermemory_core::capture_hook::{read_stretch, unflushed_reply, Stretch};
use bettermemory_core::owner_probe::{probe, probe_text};
use bettermemory_core::unicode::cps;

fn transcript(n: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for i in 0..n {
        out.extend_from_slice(
            format!(
                "{{\"type\":\"user\",\"timestamp\":\"t{i}\",\"message\":{{\"role\":\"user\",\"content\":\"ask {i}\"}}}}\n"
            )
            .as_bytes(),
        );
        out.extend_from_slice(
            b"{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"done\"}]}}\n",
        );
    }
    out
}

#[test]
fn two_hundred_thousand_rows() {
    let got = read_stretch(&transcript(100_000), &probe).unwrap();
    assert_eq!(got.prompt_times.len(), 100_000);
    assert_eq!(got.tail, cps("done"));
}

#[test]
fn rows_that_are_not_text() {
    let mut data = b"\xff\xfe{\"type\":\"user\"}\n\x00\x00\n".to_vec();
    data.extend_from_slice(
        b"{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"\\ud800\"}}\n",
    );
    let got = read_stretch(&data, &probe).unwrap();
    assert!(got.chars <= 1);
}

#[test]
fn a_reply_against_a_repeating_tail() {
    let tail: String = "a".repeat(1_000_000);
    let reply = format!("{}b", "a".repeat(500_000));
    let stretch = Stretch {
        tail: cps(&tail),
        ..Stretch::default()
    };
    assert_eq!(unflushed_reply(&stretch, &cps(&reply)), 500_001);
}

#[test]
fn a_probe_of_a_hundred_thousand_envelopes() {
    let text = cps(&"<system-reminder>x</system-reminder>".repeat(100_000));
    // Each envelope leaves one space; the cut keeps the first 2,000.
    assert_eq!(probe_text(&text, true).unwrap().len(), 2_000);
    let cut = probe_text(&text, false).unwrap();
    assert_eq!(cut.len(), 100_000);
    assert!(cut.iter().all(|&c| c == u32::from(' ')));
    let open = cps(&"<system-reminder>".repeat(100_000));
    assert_eq!(probe_text(&open, false).unwrap(), open);
}

#[test]
fn the_stretch_is_linear_in_rows() {
    let (small, large) = (transcript(2_000), transcript(20_000));
    timing::grows_within(
        "stretch of 4,000 and 40,000 rows",
        timing::TENFOLD,
        &mut || timing::once(|| read_stretch(&small, &probe)),
        &mut || timing::once(|| read_stretch(&large, &probe)),
    );
}

#[test]
fn the_reply_test_is_linear() {
    let run = |n: usize| {
        let stretch = Stretch {
            tail: cps(&"ab ".repeat(n)),
            ..Stretch::default()
        };
        let reply = cps(&format!("{}c", "ab ".repeat(n / 2)));
        unflushed_reply(&stretch, &reply)
    };
    timing::grows_within(
        "reply over 20,000 and 200,000 words",
        timing::TENFOLD,
        &mut || timing::once(|| run(20_000)),
        &mut || timing::once(|| run(200_000)),
    );
}
