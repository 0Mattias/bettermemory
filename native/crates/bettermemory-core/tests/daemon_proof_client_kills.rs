//! Plausible wrong builds of `daemon_proof`'s client side, each failing
//! one of these: the proof compared as text rather than as its bytes, a
//! comparison that stops early or is skipped, `foreign` true where
//! nothing answered, the warnings' wordings swapped, the port read only
//! when it is already an int, the probe's raise swallowed, a state or an
//! answer that is not a dict read as one, and a nonce source that answers
//! the same bytes every time.

use bettermemory_core::daemon_proof::{
    self as dp, health_proof, Identified, Probe, ProbeRaise, Raise, PROOF_STATE_KEY,
};
use bettermemory_core::pyvalue::{PyError, PyValue};
use bettermemory_core::unicode;

const RANDOM: [u8; 16] = [7; 16];

fn dict(items: &[(&str, PyValue)]) -> PyValue {
    PyValue::Dict(
        items
            .iter()
            .map(|(k, v)| (PyValue::str(k), v.clone()))
            .collect(),
    )
}

fn proof_of(token: &str, nonce: &str) -> String {
    health_proof(&unicode::cps(token), nonce).unwrap()
}

struct Fixed(Result<Option<PyValue>, ProbeRaise>, Vec<String>);

impl Probe for Fixed {
    fn health(
        &mut self,
        port: &str,
        _timeout: f64,
        _nonce: Option<&str>,
    ) -> Result<Option<PyValue>, ProbeRaise> {
        self.1.push(port.to_string());
        self.0.clone()
    }
}

#[test]
fn the_proof_is_compared_as_its_replaced_utf8_bytes() {
    let state = dict(&[("token", PyValue::str("tok"))]);
    let good = proof_of("tok", "n");
    // A proof that is not ASCII, or holds a lone surrogate, is not ours
    // and raises nothing (`compare_digest` of a str would raise).
    let mut odd = unicode::cps(&good[..62]);
    odd.extend([0xE9, 0xDC80]);
    let answer = dict(&[("proof", PyValue::Str(odd))]);
    let mut seen = Vec::new();
    let got = dp::proves_by(&state, &answer, "n", &mut |a, b| {
        seen.push((a.to_vec(), b.to_vec()));
        a == b
    });
    assert_eq!(got, Ok(false));
    let mut want = good.as_bytes()[..62].to_vec();
    want.extend_from_slice("\u{e9}?".as_bytes());
    assert_eq!(seen, vec![(want, good.clone().into_bytes())]);
    // Upper-case hex is the same number and another text: not ours.
    let upper = dict(&[("proof", PyValue::str(&good.to_uppercase()))]);
    assert_eq!(dp::proves(&state, &upper, "n"), Ok(false));
    let right = dict(&[("proof", PyValue::str(&good))]);
    assert_eq!(dp::proves(&state, &right, "n"), Ok(true));
}

#[test]
fn every_str_proof_is_compared_once_whole() {
    let state = dict(&[("token", PyValue::str("tok"))]);
    let good = proof_of("tok", "n");
    let mut first_wrong = good.clone().into_bytes();
    first_wrong[0] = if first_wrong[0] == b'0' { b'1' } else { b'0' };
    let proofs = [
        String::new(),
        "x".to_string(),
        String::from_utf8(first_wrong).unwrap(),
        good[..63].to_string(),
        format!("{good}0"),
        good.clone(),
    ];
    for proof in proofs {
        let mut count = 0;
        let answer = dict(&[("proof", PyValue::str(&proof))]);
        let got = dp::proves_by(&state, &answer, "n", &mut |a, b| {
            count += 1;
            assert_eq!(a, proof.as_bytes());
            assert_eq!(b, good.as_bytes());
            a == b
        });
        assert_eq!(count, 1, "proof {proof:?}");
        assert_eq!(got, Ok(proof == good));
    }
    // A proof that is not a str is never compared.
    let mut count = 0;
    let answer = dict(&[("proof", PyValue::int(1))]);
    let got = dp::proves_by(&state, &answer, "n", &mut |_, _| {
        count += 1;
        true
    });
    assert_eq!((got, count), (Ok(false), 0));
    // The machine's comparison.
    assert!(dp::digest_eq(b"abc", b"abc"));
    assert!(!dp::digest_eq(b"abc", b"abd"));
    assert!(!dp::digest_eq(b"xbc", b"abc"));
    assert!(!dp::digest_eq(b"ab", b"abc"));
    assert!(dp::digest_eq(b"", b""));
}

#[test]
fn foreign_is_an_answer_that_is_not_ours() {
    let none = Identified {
        answer: None,
        ours: false,
    };
    assert!(!none.foreign());
    let some = || Some(dict(&[("status", PyValue::str("ok"))]));
    assert!(Identified {
        answer: some(),
        ours: false
    }
    .foreign());
    assert!(!Identified {
        answer: some(),
        ours: true
    }
    .foreign());
    // Nothing answered: neither ours nor foreign, and the token unread.
    let mut probe = Fixed(Ok(None), Vec::new());
    let got = dp::identify(
        &dict(&[("port", PyValue::int(1))]),
        0.5,
        &RANDOM,
        &mut probe,
    );
    assert_eq!(
        got,
        Ok(Identified {
            answer: None,
            ours: false
        })
    );
}

#[test]
fn the_wording_follows_the_proof_key_alone() {
    let base = [
        ("pid", PyValue::int(9)),
        ("port", PyValue::int(80)),
        ("store", PyValue::str("/s")),
    ];
    let old = unicode::to_string(&dp::warn_unreplaceable(&dict(&base)).unwrap()).unwrap();
    assert!(old.contains("is a bettermemory daemon from before 9.0.0rc12, which offers no proof:"));
    for marker in [PyValue::None, PyValue::Bool(false), PyValue::int(1)] {
        let mut items = base.to_vec();
        items.push((PROOF_STATE_KEY, marker));
        let new = unicode::to_string(&dp::warn_unreplaceable(&dict(&items)).unwrap()).unwrap();
        assert!(new
            .contains("is a process that does not prove itself the daemon its state file names:"));
    }
    assert!(old.starts_with("the store /s is held by pid 9, and what answers at 127.0.0.1:80"));
    assert!(old.contains("Stop pid 9 (`kill 9`, or `taskkill /PID 9` on Windows)"));
    let foreign = unicode::to_string(&dp::warn_foreign(&dict(&base)).unwrap()).unwrap();
    assert_eq!(
        foreign,
        "the process answering at 127.0.0.1:80 is not the bettermemory daemon its \
         state file names (pid 9, store /s): nothing is sent to it"
    );
    // Missing keys, in the order each reads them.
    let empty = dict(&[]);
    assert_eq!(dp::warn_unreplaceable(&empty), Err(Raise::KeyError("pid")));
    assert_eq!(dp::warn_foreign(&empty), Err(Raise::KeyError("port")));
}

#[test]
fn the_port_is_read_through_int() {
    for (port, want) in [
        (PyValue::str(" 8_080\n"), "8080"),
        (PyValue::str("\u{0668}\u{0660}"), "80"),
        (PyValue::Float(80.9), "80"),
        (PyValue::Bool(true), "1"),
    ] {
        let mut probe = Fixed(Ok(None), Vec::new());
        let state = dict(&[("port", port)]);
        assert!(dp::identify(&state, 0.5, &RANDOM, &mut probe).is_ok());
        assert_eq!(probe.1, vec![want.to_string()]);
    }
    let mut probe = Fixed(Ok(None), Vec::new());
    let state = dict(&[("port", PyValue::str("80x"))]);
    assert_eq!(
        dp::identify(&state, 0.5, &RANDOM, &mut probe),
        Err(Raise::Py(PyError::ValueError))
    );
    assert!(probe.1.is_empty(), "no probe after int() raised");
}

#[test]
fn the_probes_raise_passes_out() {
    let mut probe = Fixed(Err(ProbeRaise(PyError::OverflowError)), Vec::new());
    let state = dict(&[
        ("port", PyValue::int(1 << 70)),
        ("token", PyValue::str("t")),
    ]);
    assert_eq!(
        dp::identify(&state, 0.5, &RANDOM, &mut probe),
        Err(Raise::Py(PyError::OverflowError))
    );
    assert_eq!(probe.1, vec![(1i128 << 70).to_string()]);
    // A proving reply is ours; the nonce is the random bytes' hex.
    let nonce = dp::token_hex(&RANDOM);
    assert_eq!(nonce, "07".repeat(16));
    let reply = dict(&[("proof", PyValue::str(&proof_of("t", &nonce)))]);
    let mut probe = Fixed(Ok(Some(reply.clone())), Vec::new());
    assert_eq!(
        dp::identify(&state, 0.5, &RANDOM, &mut probe),
        Ok(Identified {
            answer: Some(reply),
            ours: true
        })
    );
}

#[test]
fn a_state_that_is_not_a_dict_raises_type_error() {
    // `state[key]` over an int, a str, a list or None is TypeError, never
    // the KeyError of a dict without the key.
    let good = proof_of("t", "n");
    for state in [
        PyValue::int(3),
        PyValue::str("token"),
        PyValue::List(vec![PyValue::str("token")]),
        PyValue::None,
    ] {
        let type_error = Raise::Py(PyError::TypeError);
        let answer = dict(&[("proof", PyValue::str(&good))]);
        assert_eq!(dp::proves(&state, &answer, "n"), Err(type_error));
        // A proof that is not a str is not ours, and the state is unread.
        let answer = dict(&[("proof", PyValue::None)]);
        assert_eq!(dp::proves(&state, &answer, "n"), Ok(false));
        let mut probe = Fixed(Ok(None), Vec::new());
        assert_eq!(
            dp::identify(&state, 0.5, &RANDOM, &mut probe),
            Err(type_error)
        );
        assert!(probe.1.is_empty(), "no probe without a port");
        assert_eq!(dp::warn_unreplaceable(&state), Err(type_error));
        assert_eq!(dp::warn_foreign(&state), Err(type_error));
    }
}

#[test]
fn an_answer_that_is_not_a_dict_raises_attribute_error() {
    // `answer.get("proof")` over anything but a dict is AttributeError,
    // before the state is read: never `false`, and never a pair list
    // read as a dict.
    let good = proof_of("t", "n");
    let state = dict(&[("token", PyValue::str("t"))]);
    for answer in [
        PyValue::List(vec![PyValue::int(1)]),
        PyValue::str("proof"),
        PyValue::int(1),
        PyValue::None,
        PyValue::List(vec![PyValue::List(vec![
            PyValue::str("proof"),
            PyValue::str(&good),
        ])]),
    ] {
        let mut count = 0;
        let got = dp::proves_by(&state, &answer, "n", &mut |_, _| {
            count += 1;
            true
        });
        assert_eq!((got, count), (Err(Raise::AttributeError), 0));
        assert_eq!(
            dp::proves(&PyValue::int(3), &answer, "n"),
            Err(Raise::AttributeError)
        );
        let mut probe = Fixed(Ok(Some(answer)), Vec::new());
        let port = dict(&[("port", PyValue::int(1)), ("token", PyValue::str("t"))]);
        assert_eq!(
            dp::identify(&port, 0.5, &RANDOM, &mut probe),
            Err(Raise::AttributeError)
        );
    }
}

#[test]
fn the_system_random_source_is_not_fixed() {
    // A fixed nonce would let a recorded proof replay: the bytes are not
    // all zero, and two reads differ (a chance of 2**-128 that they agree).
    let first = dp::system_random().unwrap();
    let second = dp::system_random().unwrap();
    assert_ne!(first, [0; 16]);
    assert_ne!(second, [0; 16]);
    assert_ne!(first, second);
    assert_ne!(dp::token_hex(&first), dp::token_hex(&second));
}
