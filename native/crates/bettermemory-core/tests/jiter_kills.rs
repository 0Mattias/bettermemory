//! Inputs on which a plausible wrong reading of jiter answers otherwise
//! than `jiter::from_json` (and pydantic-core 2.50.1's `from_json`, whose
//! answer each test states, read under CPython 3.13.13).

use bettermemory_core::jiter::{from_json, line_position};
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::unicode;

fn msg(data: &[u8]) -> String {
    match from_json(data) {
        Ok(v) => panic!("{:?} loaded {v:?}", String::from_utf8_lossy(data)),
        Err(e) => unicode::to_string(&e).expect("a message is text"),
    }
}

fn ok(data: &[u8]) -> PyValue {
    from_json(data).unwrap_or_else(|e| {
        panic!(
            "{:?} refused: {}",
            String::from_utf8_lossy(data),
            unicode::to_string(&e).unwrap_or_default()
        )
    })
}

fn int(text: &str) -> PyValue {
    PyValue::Int(text.into())
}

fn nested(n: usize, inner: &[u8]) -> Vec<u8> {
    [b"[".repeat(n), inner.to_vec(), b"]".repeat(n)].concat()
}

#[test]
fn the_top_value_is_free_and_two_hundred_levels_lie_below_it() {
    assert!(matches!(ok(&nested(201, b"")), PyValue::List(_)));
    // The 202nd array is refused at its own bracket.
    assert_eq!(
        msg(&nested(202, b"")),
        "recursion limit exceeded at line 1 column 202"
    );
    // A scalar in the 201st array is a level too.
    assert_eq!(
        msg(&nested(201, b"1")),
        "recursion limit exceeded at line 1 column 202"
    );
    assert!(matches!(ok(&nested(200, b"1")), PyValue::List(_)));
    // An object's value takes a level; its key does not.
    let objects = |n: usize| [b"{\"a\":".repeat(n), b"1".to_vec(), b"}".repeat(n)].concat();
    assert!(matches!(ok(&objects(200)), PyValue::Dict(_)));
    assert_eq!(
        msg(&objects(201)),
        "recursion limit exceeded at line 1 column 1006"
    );
    // A level is given back when its value ends.
    let siblings = [b"[".repeat(200), b"1,[]".to_vec(), b"]".repeat(200)].concat();
    assert!(matches!(ok(&siblings), PyValue::List(_)));
    let back = [b"[".repeat(199), b"[],[],1".to_vec(), b"]".repeat(199)].concat();
    assert!(matches!(ok(&back), PyValue::List(_)));
}

#[test]
fn an_integer_part_of_4300_bytes_is_read_and_one_more_is_not() {
    let digits = |n: usize| "1".repeat(n);
    assert_eq!(ok(digits(4300).as_bytes()), int(&digits(4300)));
    // At the end of the input the column is the input's length.
    assert_eq!(
        msg(digits(4301).as_bytes()),
        "number out of range at line 1 column 4301"
    );
    assert_eq!(
        msg(digits(4302).as_bytes()),
        "number out of range at line 1 column 4302"
    );
    // The minus sign counts.
    assert_eq!(
        ok(format!("-{}", digits(4299)).as_bytes()),
        int(&format!("-{}", digits(4299)))
    );
    assert_eq!(
        msg(format!("-{}", digits(4300)).as_bytes()),
        "number out of range at line 1 column 4301"
    );
    // A float's integer part is held to it as well.
    assert_eq!(
        msg(format!("{}.5", digits(4301)).as_bytes()),
        "number out of range at line 1 column 4302"
    );
    assert_eq!(
        ok(format!("{}.5", digits(4300)).as_bytes()),
        PyValue::Float(f64::INFINITY)
    );
    // Counted from the number's first byte, not the input's.
    assert_eq!(
        msg(format!("[{}]", digits(4301)).as_bytes()),
        "number out of range at line 1 column 4303"
    );
}

#[test]
fn integers_keep_every_digit_and_minus_zero_is_zero() {
    assert_eq!(ok(b"-0"), int("0"));
    assert_eq!(ok(b"0"), int("0"));
    assert_eq!(ok(b"9223372036854775808"), int("9223372036854775808"));
    assert_eq!(ok(b"-99999999999999999999"), int("-99999999999999999999"));
    assert_eq!(msg(b"01"), "invalid number at line 1 column 2");
    assert_eq!(msg(b"-01"), "invalid number at line 1 column 3");
    assert_eq!(msg(b"0x1"), "trailing characters at line 1 column 2");
}

#[test]
fn floats_round_correctly_and_overflow_to_infinity() {
    let bits = |data: &[u8]| match ok(data) {
        PyValue::Float(f) => f.to_bits(),
        other => panic!("not a float: {other:?}"),
    };
    assert_eq!(bits(b"-0.0"), (-0.0f64).to_bits());
    assert_eq!(bits(b"-0e0"), (-0.0f64).to_bits());
    assert_eq!(bits(b"1E5"), 100000.0f64.to_bits());
    assert_eq!(bits(b"1e400"), f64::INFINITY.to_bits());
    assert_eq!(bits(b"-1e400"), f64::NEG_INFINITY.to_bits());
    assert_eq!(bits(b"1e-400"), 0.0f64.to_bits());
    assert_eq!(bits(b"2.4703282292062328e-324"), 1);
    assert_eq!(bits(b"0.30000000000000004"), (0.1f64 + 0.2).to_bits());
    assert!(matches!(ok(b"NaN"), PyValue::Float(f) if f.is_nan()));
    assert_eq!(msg(b"1."), "EOF while parsing a value at line 1 column 2");
    assert_eq!(msg(b"1.e5"), "invalid number at line 1 column 3");
    assert_eq!(msg(b"1e+"), "EOF while parsing a value at line 1 column 3");
    assert_eq!(msg(b"[1e]"), "invalid number at line 1 column 4");
    assert_eq!(msg(b"1.0e+x"), "invalid number at line 1 column 6");
    assert_eq!(msg(b"1.5.5"), "trailing characters at line 1 column 4");
}

#[test]
fn a_bad_first_byte_is_expected_value_unless_it_starts_a_number() {
    assert_eq!(msg(b"x"), "expected value at line 1 column 1");
    assert_eq!(msg(b"+1"), "expected value at line 1 column 1");
    assert_eq!(msg(b".5"), "expected value at line 1 column 1");
    assert_eq!(msg(b"]"), "expected value at line 1 column 1");
    assert_eq!(msg(b"-x"), "invalid number at line 1 column 2");
    assert_eq!(msg(b"-NaN"), "invalid number at line 1 column 2");
    assert_eq!(msg(b"-"), "EOF while parsing a value at line 1 column 1");
    // Form feed and the byte-order mark are not white space.
    assert_eq!(msg(b"\x0c1"), "expected value at line 1 column 1");
    assert_eq!(msg(b"\xef\xbb\xbf1"), "expected value at line 1 column 1");
}

#[test]
fn literals_are_read_byte_by_byte() {
    assert_eq!(msg(b"tru"), "EOF while parsing a value at line 1 column 3");
    assert_eq!(msg(b"t"), "EOF while parsing a value at line 1 column 1");
    assert_eq!(msg(b"nulx"), "expected ident at line 1 column 4");
    assert_eq!(msg(b"nan"), "expected ident at line 1 column 2");
    assert_eq!(msg(b"Nax"), "expected ident at line 1 column 3");
    assert_eq!(msg(b"Inf"), "EOF while parsing a value at line 1 column 3");
    assert_eq!(msg(b"-Ix"), "expected ident at line 1 column 3");
    assert_eq!(msg(b"truex"), "trailing characters at line 1 column 5");
    assert_eq!(ok(b"-Infinity"), PyValue::Float(f64::NEG_INFINITY));
}

#[test]
fn escapes_and_their_refusals() {
    assert_eq!(ok(b"\"\\ud83d\\ude00\""), PyValue::Str(vec![0x1F600]));
    assert_eq!(ok(b"\"\\/\\b\\f\""), PyValue::Str(vec![0x2F, 0x08, 0x0C]));
    assert_eq!(
        msg(b"\"\\udc00\""),
        "lone leading surrogate in hex escape at line 1 column 7"
    );
    assert_eq!(
        msg(b"\"\\ud800\\u0041\""),
        "lone leading surrogate in hex escape at line 1 column 13"
    );
    assert_eq!(
        msg(b"\"\\ud800x\""),
        "unexpected end of hex escape at line 1 column 8"
    );
    assert_eq!(
        msg(b"\"\\ud800\\n\""),
        "unexpected end of hex escape at line 1 column 9"
    );
    assert_eq!(
        msg(b"\"\\ud800a"),
        "unexpected end of hex escape at line 1 column 8"
    );
    assert_eq!(
        msg(b"\"\\ud800"),
        "EOF while parsing a string at line 1 column 7"
    );
    assert_eq!(
        msg(b"\"\\ud800\\"),
        "EOF while parsing a string at line 1 column 8"
    );
    assert_eq!(
        msg(b"\"\\ud800\\uDC0"),
        "EOF while parsing a string at line 1 column 12"
    );
    assert_eq!(
        msg(b"\"\\ud800\\uZZZZ\""),
        "invalid escape at line 1 column 10"
    );
    assert_eq!(msg(b"\"\\u12g4\""), "invalid escape at line 1 column 6");
    assert_eq!(
        msg(b"\"\\u12\""),
        "EOF while parsing a string at line 1 column 6"
    );
    assert_eq!(msg(b"\"\\x\""), "invalid escape at line 1 column 3");
    assert_eq!(
        msg(b"\"\\"),
        "EOF while parsing a string at line 1 column 2"
    );
}

#[test]
fn a_string_stops_at_each_quote_backslash_and_control_byte_wherever_it_sits() {
    // The plain run is passed over eight bytes at a time; pydantic-core
    // answers the same at every offset: a quote closes the string, a
    // backslash starts an escape, a control byte is refused at its own
    // place (a `\n` on line 2, column 0), the end of the input is `EOF
    // while parsing a string`, and every other byte is kept, those of
    // multi-byte characters whose bytes are a quote, a backslash or a
    // control byte with the high bit set (`\u{a2}`, `\u{700}`, `\u{df}`)
    // included.
    let kept = [
        " ",
        "!",
        "#",
        "[",
        "]",
        "~",
        "\u{7f}",
        "\u{a0}",
        "\u{a2}",
        "\u{df}",
        "\u{700}",
        "\u{2028}",
        "\u{1f600}",
    ];
    let tail = "b".repeat(17);
    for before in 0..20 {
        let lead = "a".repeat(before);
        let with = |mid: &[u8]| {
            [
                b"\"".as_slice(),
                lead.as_bytes(),
                mid,
                tail.as_bytes(),
                b"\"",
            ]
            .concat()
        };
        assert_eq!(
            msg(&with(b"\"")),
            format!("trailing characters at line 1 column {}", before + 3)
        );
        assert_eq!(ok(&with(b"\\n")), PyValue::str(&format!("{lead}\n{tail}")));
        for control in 0..0x20u8 {
            let place = if control == b'\n' {
                "line 2 column 0".to_string()
            } else {
                format!("line 1 column {}", before + 2)
            };
            assert_eq!(
                msg(&with(&[control])),
                format!(
                    "control character (\\u0000-\\u001F) found while parsing a string at {place}"
                )
            );
        }
        for text in kept {
            assert_eq!(
                ok(&with(text.as_bytes())),
                PyValue::str(&format!("{lead}{text}{tail}"))
            );
        }
        assert_eq!(
            msg(format!("\"{lead}").as_bytes()),
            format!("EOF while parsing a string at line 1 column {}", before + 1)
        );
    }
}

#[test]
fn bad_utf8_is_placed_in_the_decoded_bytes_after_the_quote() {
    assert_eq!(
        msg(b"\"\xff\""),
        "invalid unicode code point at line 1 column 3"
    );
    assert_eq!(
        msg(b"\"ab\xffcd\""),
        "invalid unicode code point at line 1 column 5"
    );
    // Each two-byte escape decodes to one byte: the place moves left.
    assert_eq!(
        msg(b"\"\\n\\n\\n\xff\""),
        "invalid unicode code point at line 1 column 6"
    );
    assert_eq!(
        msg(b"\"\\u00e9\xff\""),
        "invalid unicode code point at line 1 column 5"
    );
    // Checked only once the string ends: a later refusal comes first.
    assert_eq!(
        msg(b"\"\xff\x01\""),
        "control character (\\u0000-\\u001F) found while parsing a string at line 1 column 3"
    );
    assert_eq!(
        msg(b"\"\xff"),
        "EOF while parsing a string at line 1 column 2"
    );
    assert_eq!(
        msg(b"\"\xed\xa0\x80\""),
        "invalid unicode code point at line 1 column 3"
    );
    assert_eq!(ok(b"\"a\x7fb\""), PyValue::Str(vec![0x61, 0x7F, 0x62]));
}

#[test]
fn arrays_and_objects_refuse_in_place() {
    assert_eq!(msg(b"[1,]"), "trailing comma at line 1 column 4");
    assert_eq!(msg(b"[1,"), "EOF while parsing a value at line 1 column 3");
    assert_eq!(msg(b"[1"), "EOF while parsing a list at line 1 column 2");
    assert_eq!(msg(b"[1 2]"), "expected `,` or `]` at line 1 column 4");
    assert_eq!(msg(b"{"), "EOF while parsing an object at line 1 column 1");
    assert_eq!(
        msg(b"{\"a\""),
        "EOF while parsing an object at line 1 column 4"
    );
    assert_eq!(msg(b"{\"a\" 1}"), "expected `:` at line 1 column 6");
    assert_eq!(msg(b"{\"a\":1,}"), "trailing comma at line 1 column 8");
    assert_eq!(
        msg(b"{\"a\":1,"),
        "EOF while parsing a value at line 1 column 7"
    );
    assert_eq!(
        msg(b"{\"a\":1 \"b\":2}"),
        "expected `,` or `}` at line 1 column 8"
    );
    assert_eq!(msg(b"{,}"), "key must be a string at line 1 column 2");
    assert_eq!(
        msg(b"{\"a\":1,1}"),
        "key must be a string at line 1 column 8"
    );
    assert_eq!(msg(b"{\"a\":}"), "expected value at line 1 column 6");
    // Away from the end of the input, the place of a trailing comma is the
    // closing bracket's own.
    assert_eq!(msg(b"[[1,]]"), "trailing comma at line 1 column 5");
    assert_eq!(
        msg(b"{\"a\":{\"b\":1,}}"),
        "trailing comma at line 1 column 13"
    );
    assert_eq!(msg(b"[1,] "), "trailing comma at line 1 column 4");
    assert_eq!(msg(b"[1,\n]x"), "trailing comma at line 2 column 1");
}

#[test]
fn a_repeated_key_keeps_its_first_place_and_its_last_value() {
    let got = ok(b"{\"b\":1,\"a\":2,\"b\":3,\"c\":4,\"\\u0061\":5}");
    let want = PyValue::Dict(vec![
        (PyValue::str("b"), int("3")),
        (PyValue::str("a"), int("5")),
        (PyValue::str("c"), int("4")),
    ]);
    assert_eq!(got, want);
}

#[test]
fn lines_and_columns_count_bytes_from_each_newline() {
    assert_eq!(
        msg(b"\"a\nb\""),
        "control character (\\u0000-\\u001F) found while parsing a string at line 2 column 0"
    );
    assert_eq!(msg(b"1\n\n x"), "trailing characters at line 3 column 2");
    assert_eq!(msg(b"\r\n[1,\r\n2,]"), "trailing comma at line 3 column 3");
    assert_eq!(
        msg(b"[1,\n2"),
        "EOF while parsing a list at line 2 column 1"
    );
    assert_eq!(
        msg(b"\"\xc3\xa9\" x"),
        "trailing characters at line 1 column 6"
    );
    assert_eq!(msg(b""), "EOF while parsing a value at line 1 column 0");
    assert_eq!(msg(b" "), "EOF while parsing a value at line 1 column 1");
    assert_eq!(line_position(b"ab\ncd", 99), (2, 2));
    assert_eq!(line_position(b"ab\n", 99), (2, 0));
}

/// Python's `json.loads` taken for jiter answers otherwise on each of these.
#[test]
fn python_json_taken_for_jiter_is_told_apart() {
    // A lone surrogate escape: `json` loads it, jiter refuses it.
    assert_eq!(
        msg(b"\"\\ud800\""),
        "unexpected end of hex escape at line 1 column 8"
    );
    assert_eq!(
        msg(b"\"\\udfff\""),
        "lone leading surrogate in hex escape at line 1 column 7"
    );
    // 202 levels: `json` loads them, jiter stops at its limit.
    assert_eq!(
        msg(&nested(202, b"")),
        "recursion limit exceeded at line 1 column 202"
    );
    // A repeated key: the last value, never the first.
    assert_eq!(
        ok(b"{\"a\":1,\"a\":2}"),
        PyValue::Dict(vec![(PyValue::str("a"), int("2"))])
    );
    // The column counts the bytes before the place: `json` says one more
    // at the end of the input (column 1 and 3 here).
    assert_eq!(msg(b""), "EOF while parsing a value at line 1 column 0");
    assert_eq!(msg(b"  "), "EOF while parsing a value at line 1 column 2");
    // NaN and the infinities load.
    let all = ok(b"[NaN,Infinity,-Infinity]");
    let PyValue::List(items) = &all else {
        panic!("not a list: {all:?}")
    };
    assert!(matches!(items[0], PyValue::Float(f) if f.is_nan()));
    assert_eq!(items[1], PyValue::Float(f64::INFINITY));
    assert_eq!(items[2], PyValue::Float(f64::NEG_INFINITY));
    // 4,301 digits are not read; with its minus sign 4,300 are not either,
    // which `json` reads.
    assert_eq!(
        msg("1".repeat(4301).as_bytes()),
        "number out of range at line 1 column 4301"
    );
    assert_eq!(
        msg(format!("-{}", "1".repeat(4300)).as_bytes()),
        "number out of range at line 1 column 4301"
    );
}
