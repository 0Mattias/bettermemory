//! The depth bounds written from the host's C recursion limit
//! (`pylimits::C_RECURSION_LIMIT`): each equals the limit less its
//! measured offset, the limit is the one CPython 3.13's header gives the
//! target, `pysyntax::module_expr` reads the same constant, and each
//! site answers at its bound and refuses one past it. Host-independent:
//! the same assertions hold on every target, and on Linux and macOS the
//! bounds are the values the golden files pin (`json_edges.jsonl`,
//! `machine_identity_python.jsonl`). A slip in an offset, a site left on
//! a literal, or a limit taken from the wrong `cfg` arm fails here.

use bettermemory_core::capture::{Capture, State, STR_DEPTH_FILES, STR_DEPTH_TOP};
use bettermemory_core::json::{self, DumpOptions, MAX_DEPTH};
use bettermemory_core::machine::{self, STR_MAX_DEPTH};
use bettermemory_core::pylimits::{below_c_limit, C_RECURSION_LIMIT};
use bettermemory_core::pyvalue::{PyError, PyValue};
use bettermemory_core::unicode;

/// Runs `f` on a thread with a small stack: nothing here may recurse on
/// the depth of its input.
fn on_small_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(f)
        .expect("a thread")
        .join()
        .expect("no panic on a 512 KiB stack");
}

/// `n` lists around the int 0.
fn nest(n: usize) -> PyValue {
    let mut v = PyValue::int(0);
    for _ in 0..n {
        v = PyValue::List(vec![v]);
    }
    v
}

fn nested_text(n: usize) -> Vec<u32> {
    unicode::cps(&format!("{}0{}", "[".repeat(n), "]".repeat(n)))
}

#[test]
fn the_limit_is_the_targets_header_value() {
    let want: u32 = if cfg!(all(windows, target_arch = "aarch64")) {
        1000
    } else if cfg!(windows) {
        3000
    } else {
        10_000
    };
    assert_eq!(C_RECURSION_LIMIT, want);
    assert_eq!(
        bettermemory_core::pysyntax::module_expr::C_RECURSION_LIMIT,
        C_RECURSION_LIMIT,
        "module_expr reads the shared constant"
    );
    assert_eq!(below_c_limit(0), C_RECURSION_LIMIT as usize);
    assert_eq!(below_c_limit(7), C_RECURSION_LIMIT as usize - 7);
}

#[test]
fn each_bound_is_the_limit_less_its_measured_offset() {
    let limit = C_RECURSION_LIMIT as usize;
    assert_eq!(MAX_DEPTH, limit - 2);
    assert_eq!(json::MAX_DEPTH_OFFSET, 2);
    assert_eq!(STR_MAX_DEPTH, limit - 1);
    assert_eq!(machine::STR_MAX_DEPTH_OFFSET, 1);
    assert_eq!(STR_DEPTH_TOP, limit - 1);
    assert_eq!(bettermemory_core::capture::STR_DEPTH_TOP_OFFSET, 1);
    assert_eq!(STR_DEPTH_FILES, limit - 3);
    assert_eq!(bettermemory_core::capture::STR_DEPTH_FILES_OFFSET, 3);
}

/// On Linux and macOS no bound moved: the values before the bounds
/// followed the host, which the golden files pin.
#[cfg(not(windows))]
#[test]
fn posix_bounds_are_the_pinned_values() {
    assert_eq!(MAX_DEPTH, 9998);
    assert_eq!(STR_MAX_DEPTH, 9999);
    assert_eq!(STR_DEPTH_TOP, 9999);
    assert_eq!(STR_DEPTH_FILES, 9997);
}

/// On Windows the bounds follow the host's smaller limit.
#[cfg(windows)]
#[test]
fn windows_bounds_follow_the_host() {
    let (json, top, files) = if cfg!(target_arch = "aarch64") {
        (998, 999, 997)
    } else {
        (2998, 2999, 2997)
    };
    assert_eq!(MAX_DEPTH, json);
    assert_eq!(STR_MAX_DEPTH, top);
    assert_eq!(STR_DEPTH_TOP, top);
    assert_eq!(STR_DEPTH_FILES, files);
}

#[test]
fn json_loads_reads_the_bound_and_refuses_one_past() {
    on_small_stack(|| {
        assert_eq!(json::loads(&nested_text(MAX_DEPTH)), Ok(nest(MAX_DEPTH)));
        assert_eq!(
            json::loads(&nested_text(MAX_DEPTH + 1)),
            Err(PyError::RecursionError)
        );
    });
}

#[test]
fn json_dumps_writes_the_bound_and_refuses_one_past() {
    on_small_stack(|| {
        let text = json::dumps(&nest(MAX_DEPTH), DumpOptions::DEFAULT).expect("written");
        assert_eq!(text, nested_text(MAX_DEPTH));
        assert_eq!(
            json::dumps(&nest(MAX_DEPTH + 1), DumpOptions::DEFAULT),
            Err(PyError::RecursionError)
        );
    });
}

/// `STR_MAX_DEPTH` counts the int at the bottom: one list fewer is
/// spelled, the bound's count of lists is RecursionError.
#[test]
fn machine_str_spells_below_the_bound_and_refuses_at_it() {
    on_small_stack(|| {
        let spelled = machine::py_text(&nest(STR_MAX_DEPTH - 1)).expect("spelled");
        assert_eq!(spelled.len(), 2 * (STR_MAX_DEPTH - 1) + 1);
        assert_eq!(
            machine::py_text(&nest(STR_MAX_DEPTH)),
            Err(PyError::RecursionError)
        );
    });
}

fn token(key: &str, value: PyValue) -> PyValue {
    let mut cap = Capture::new(unicode::cps("/work/alpha"), State::Repo);
    cap.object_key = Some((unicode::cps("1"), unicode::cps("2"), None));
    let mut items = match &cap.to_token() {
        PyValue::Dict(items) => items.clone(),
        _ => unreachable!("a token is a dict"),
    };
    match items.iter_mut().find(|(k, _)| *k == PyValue::str(key)) {
        Some(slot) => slot.1 = value,
        None => items.push((PyValue::str(key), value)),
    }
    PyValue::Dict(items)
}

fn key_item(n: usize) -> PyValue {
    PyValue::List(vec![nest(n), PyValue::str("1"), PyValue::None])
}

fn read(raw: &PyValue) -> &'static str {
    match Capture::from_token(raw) {
        Ok(Some(_)) => "capture",
        Ok(None) => "refused",
        Err(PyError::RecursionError) => "RecursionError",
        Err(other) => panic!("unexpected {other:?}"),
    }
}

#[test]
fn capture_keys_read_below_their_bounds_and_refuse_at_them() {
    on_small_stack(|| {
        assert_eq!(
            read(&token("object", key_item(STR_DEPTH_TOP - 1))),
            "capture"
        );
        assert_eq!(
            read(&token("object", key_item(STR_DEPTH_TOP))),
            "RecursionError"
        );
        let files = |n: usize| {
            let file = PyValue::Dict(vec![
                (PyValue::str("id"), PyValue::str("i")),
                (PyValue::str("name"), PyValue::str("n")),
                (PyValue::str("dir"), PyValue::str("d")),
                (PyValue::str("path"), PyValue::str("p")),
                (PyValue::str("object"), key_item(n)),
            ]);
            token("files", PyValue::List(vec![file]))
        };
        assert_eq!(read(&files(STR_DEPTH_FILES - 1)), "capture");
        assert_eq!(read(&files(STR_DEPTH_FILES)), "RecursionError");
    });
}
