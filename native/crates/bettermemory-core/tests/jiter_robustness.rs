//! Hostile inputs to `jiter::from_json`: nesting a million deep, numbers
//! and strings of megabytes, a hundred thousand repeated keys, bad UTF-8
//! everywhere, every input of up to two bytes and a seeded sweep: no
//! panic, the 200-level limit on a small stack (2 MiB unoptimised, 512 KiB
//! optimised), and time linear in the input.

mod timing;

use std::thread;

use bettermemory_core::jiter::from_json;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::unicode;

fn msg(data: &[u8]) -> String {
    match from_json(data) {
        Ok(_) => panic!("loaded"),
        Err(e) => unicode::to_string(&e).expect("a message is text"),
    }
}

/// A splitmix64 stream: the same inputs on every run.
struct Seeded(u64);

impl Seeded {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

/// The stack for the depth test. 201 levels were measured on aarch64
/// macOS at about 1.8 KiB each unoptimised (between 352 and 384 KiB in
/// all) and under 96 KiB optimised; x86_64 Linux and Windows frames were
/// not measured, so each size leaves about five times that. A parser
/// that recursed with the input would need gigabytes for a million
/// levels and overflows either.
const STACK: usize = if cfg!(debug_assertions) {
    2 * 1024 * 1024
} else {
    512 * 1024
};

#[test]
fn a_million_levels_stop_at_the_limit_on_a_small_stack() {
    let run = thread::Builder::new()
        .stack_size(STACK)
        .spawn(|| {
            let arrays = b"[".repeat(1_000_000);
            assert_eq!(
                msg(&arrays),
                "recursion limit exceeded at line 1 column 202"
            );
            let objects = b"{\"a\":".repeat(1_000_000);
            assert_eq!(
                msg(&objects),
                "recursion limit exceeded at line 1 column 1006"
            );
            let mixed = b"[{\"\":".repeat(500_000);
            assert!(msg(&mixed).starts_with("recursion limit exceeded at line 1 column "));
            // The deepest value read is dropped and compared without recursion.
            let deepest = [b"[".repeat(201), b"]".repeat(201)].concat();
            assert_eq!(from_json(&deepest).ok(), from_json(&deepest).ok());
        })
        .expect("a thread");
    run.join().expect("no panic");
}

#[test]
fn huge_numbers_are_refused_early_or_read_whole() {
    let digits = b"7".repeat(1 << 20);
    assert_eq!(msg(&digits), "number out of range at line 1 column 4302");
    let fraction = [b"0.".to_vec(), b"3".repeat(1 << 20)].concat();
    assert!(
        matches!(from_json(&fraction), Ok(PyValue::Float(f)) if f.to_bits() == (1.0f64 / 3.0).to_bits())
    );
    let exponent = [b"1e".to_vec(), b"9".repeat(1 << 20)].concat();
    assert_eq!(
        from_json(&exponent).ok(),
        Some(PyValue::Float(f64::INFINITY))
    );
    let tiny = [b"1e-".to_vec(), b"9".repeat(1 << 20)].concat();
    assert_eq!(from_json(&tiny).ok(), Some(PyValue::Float(0.0)));
}

#[test]
fn every_input_of_two_bytes_or_fewer_answers() {
    assert!(from_json(b"").is_err());
    for a in 0..=255u8 {
        let _ = from_json(&[a]);
        for b in 0..=255u8 {
            let _ = from_json(&[a, b]);
            let _ = from_json(&[b'"', a, b, b'"']);
            let _ = from_json(&[b'"', b'\\', b'u', b'd', b'8', b'0', b'0', a, b]);
        }
    }
}

#[test]
fn a_seeded_sweep_answers_without_panic() {
    let alphabet = b"[]{}:,\"\\ \n0123456789-+.eEtrufalsnNIiy\x01\xc3\xa9\xff\xed\xa0\x80/";
    let mut rng = Seeded(9216);
    for _ in 0..200_000 {
        let len = (rng.next() % 24) as usize;
        let data: Vec<u8> = (0..len)
            .map(|_| alphabet[(rng.next() % alphabet.len() as u64) as usize])
            .collect();
        if let Err(e) = from_json(&data) {
            let text = unicode::to_string(&e).expect("a message is text");
            assert!(text.contains(" at line "), "{text}");
        }
    }
}

#[test]
fn bad_utf8_anywhere_in_a_string_is_refused() {
    let mut rng = Seeded(4300);
    for _ in 0..20_000 {
        let len = (rng.next() % 16) as usize;
        let body: Vec<u8> = (0..len).map(|_| (rng.next() as u8) | 0x80).collect();
        let data = [b"\"".to_vec(), body.clone(), b"\"".to_vec()].concat();
        match (from_json(&data), std::str::from_utf8(&body)) {
            (Ok(PyValue::Str(ref s)), Ok(text)) => assert_eq!(*s, unicode::cps(text)),
            (Err(e), Err(_)) => {
                let text = unicode::to_string(&e).expect("a message is text");
                assert!(text.starts_with("invalid unicode code point"), "{text}");
            }
            (got, want) => panic!("{data:?}: {got:?} against {want:?}"),
        }
    }
}

#[test]
fn many_keys_are_linear() {
    let keys = |n: usize, distinct: bool| {
        let mut data = b"{".to_vec();
        for i in 0..n {
            let key = if distinct { i } else { i % 3 };
            data.extend_from_slice(format!("\"k{key}\":{i},").as_bytes());
        }
        data.extend_from_slice(b"\"end\":0}");
        data
    };
    for distinct in [true, false] {
        let (small, large) = (keys(10_000, distinct), keys(100_000, distinct));
        timing::grows_within(
            "jiter_many_keys",
            timing::TENFOLD,
            &mut || timing::once(|| from_json(&small).expect("an object")),
            &mut || timing::once(|| from_json(&large).expect("an object")),
        );
    }
    match from_json(&keys(100_000, false)) {
        Ok(PyValue::Dict(ref items)) => assert_eq!(items.len(), 4),
        other => panic!("{other:?}"),
    }
}

#[test]
fn long_strings_and_arrays_are_linear() {
    let string = |n: usize| {
        [
            b"\"".to_vec(),
            b"a\\n\\u00e9\xc3\xa9".repeat(n),
            b"\"".to_vec(),
        ]
        .concat()
    };
    // A string without an escape is scanned in place, eight bytes at a
    // time, ASCII or not.
    let plain = |unit: &str, n: usize| {
        [b"\"".to_vec(), unit.repeat(n).into_bytes(), b"\"".to_vec()].concat()
    };
    for unit in ["a", "a\u{e9}\u{1f600}"] {
        let (small, large) = (plain(unit, 200_000), plain(unit, 2_000_000));
        timing::grows_within(
            "jiter_plain_string",
            timing::TENFOLD,
            &mut || timing::once(|| from_json(&small).expect("a string")),
            &mut || timing::once(|| from_json(&large).expect("a string")),
        );
    }
    let (small, large) = (string(20_000), string(200_000));
    timing::grows_within(
        "jiter_long_string",
        timing::TENFOLD,
        &mut || timing::once(|| from_json(&small).expect("a string")),
        &mut || timing::once(|| from_json(&large).expect("a string")),
    );
    let array = |n: usize| {
        [
            b"[".to_vec(),
            b"1.5,-2,true,\"x\",".repeat(n),
            b"null]".to_vec(),
        ]
        .concat()
    };
    let (small, large) = (array(20_000), array(200_000));
    timing::grows_within(
        "jiter_long_array",
        timing::TENFOLD,
        &mut || timing::once(|| from_json(&small).expect("an array")),
        &mut || timing::once(|| from_json(&large).expect("an array")),
    );
}
