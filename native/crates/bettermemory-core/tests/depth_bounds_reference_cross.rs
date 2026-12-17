//! The depth bounds against the host's own CPython 3.13: the deepest
//! nesting `json.loads`, `json.dumps`, `MachineFacts.from_dict`'s `str()`
//! and `Capture.from_token`'s `str()` of a key item (at the top and inside
//! ``files``) accept, asked of the reference at the top of a fresh thread,
//! compared with `json::MAX_DEPTH`, `machine::STR_MAX_DEPTH`,
//! `capture::STR_DEPTH_TOP` and `STR_DEPTH_FILES`.
//!
//! The offsets were measured on macOS, where the golden files pin them;
//! on Windows that they hold against a limit of 3,000 (1,000 on arm64) is
//! a claim this build makes, and this test is what checks it. It runs on
//! Windows when `BM_REFERENCE_PYTHON` names a CPython 3.13 that imports
//! bettermemory, and is recorded NOT RUN otherwise. On another host it
//! runs only when `BM_DEPTH_BOUNDS_ANY_HOST` is set as well (the POSIX
//! values are pinned by `json_edges.jsonl` and
//! `machine_identity_python.jsonl`).
mod common;

use bettermemory_core::capture::{STR_DEPTH_FILES, STR_DEPTH_TOP};
use bettermemory_core::json::MAX_DEPTH;
use bettermemory_core::machine::STR_MAX_DEPTH;

/// Prints `{"loads": n, "dumps": n, "machine": n, "capture_top": n,
/// "capture_files": n}`, each the deepest count of lists around an int
/// the call takes before RecursionError, or a line starting `DECLINE`.
const PROBE: &str = r#"
import json, sys, threading
if sys.version_info[:2] != (3, 13):
    print("DECLINE CPython %d.%d has no C recursion limit of 3.13's" % sys.version_info[:2])
    raise SystemExit(0)
from bettermemory import machine as m
from bettermemory import location_git as lg

def nested(n):
    v = 0
    for _ in range(n):
        v = [v]
    return v

def token(**extra):
    t = {"v": lg.TOKEN_VERSION, "cwd": "/w", "state": lg.REPO}
    t.update(extra)
    return t

def loads(n):
    json.loads("[" * n + "0" + "]" * n)

def dumps(n):
    json.dumps(nested(n))

def machine(n):
    m.MachineFacts.from_dict({"id_file": [nested(n), 1, 1]})

def capture_top(n):
    if lg.Capture.from_token(token(object=[nested(n), "1", None])) is None:
        raise ValueError("refused")

def capture_files(n):
    f = {"id": "i", "name": "n", "dir": "d", "path": "p", "object": [nested(n), "1", None]}
    if lg.Capture.from_token(token(files=[f])) is None:
        raise ValueError("refused")

def deepest(call):
    def ok(n):
        try:
            call(n)
        except RecursionError:
            return False
        return True
    lo, hi = 0, 20000
    if ok(hi):
        return None
    while hi - lo > 1:
        mid = (lo + hi) // 2
        if ok(mid):
            lo = mid
        else:
            hi = mid
    return lo

out = {}
def work():
    for call in (loads, dumps, machine, capture_top, capture_files):
        out[call.__name__] = deepest(call)

for mib in (256, 192, 128, 64, 32):
    try:
        threading.stack_size(mib * 1024 * 1024)
        break
    except ValueError:
        continue
thread = threading.Thread(target=work)
thread.start()
thread.join()
print(json.dumps(out, sort_keys=True))
"#;

fn probe() -> Result<serde_json::Value, String> {
    if !cfg!(windows) && std::env::var_os("BM_DEPTH_BOUNDS_ANY_HOST").is_none() {
        return Err("not Windows and BM_DEPTH_BOUNDS_ANY_HOST is not set".to_owned());
    }
    let python = common::created::reference_python()?;
    let home = std::env::temp_dir().join(format!("bm-depth-bounds-{}", std::process::id()));
    let out = common::created::run_reference(&python, &home, PROBE, &[]);
    let _ = std::fs::remove_dir_all(&home);
    let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    assert!(
        out.status.success(),
        "the probe failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    if let Some(why) = text.strip_prefix("DECLINE ") {
        return Err(why.to_owned());
    }
    Ok(serde_json::from_str(&text).expect("the probe prints JSON"))
}

#[test]
fn depth_bounds_match_the_host_reference() {
    let test = "depth_bounds_reference_cross";
    match probe() {
        Ok(seen) => {
            // Each answer counts the lists around an int: json's bound is
            // that count, `str()`'s counts the int as well.
            let want = serde_json::json!({
                "loads": MAX_DEPTH,
                "dumps": MAX_DEPTH,
                "machine": STR_MAX_DEPTH - 1,
                "capture_top": STR_DEPTH_TOP - 1,
                "capture_files": STR_DEPTH_FILES - 1,
            });
            assert_eq!(seen, want, "the host reference's deepest accepted nesting");
        }
        Err(why) => {
            eprintln!("NOT RUN {test}: the live reference not asked: {why}");
            common::parity::record(
                test,
                "reference Python",
                "os",
                0,
                &[test.to_owned()],
                std::slice::from_ref(&why),
            );
        }
    }
}
