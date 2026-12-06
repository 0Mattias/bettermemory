//! Hostile inputs to `request_caller`: a very long cwd and session pass
//! through whole and in time linear in their length, a lone surrogate
//! passes unchanged, and `has_home` over a long or odd record id answers
//! without a panic.

mod common;
mod timing;

use bettermemory_core::location_resolve::Policy;
use bettermemory_core::request_caller::request;
use common::request_caller::replay;
use serde_json::{json, Value};

fn row(cwd: &str) -> Value {
    json!({
        "rolled_back": true, "write_token": true, "strict": false,
        "cwd": cwd, "session": cwd,
    })
}

#[test]
fn a_long_cwd_and_session_pass_whole() {
    let cwd = "/w/".to_owned() + &"é".repeat(200_000);
    let got = replay(&row(&cwd), &[0x2f], request);
    assert_eq!(got["calls"][3]["cwd"].as_str().unwrap().len(), cwd.len());
    assert_eq!(got["calls"][3]["session"].as_str().unwrap(), cwd);
}

#[test]
fn surrogates_and_controls_pass_unchanged() {
    let text: Vec<u32> = vec![0xd800, 0, 0xdfff, 0x10ffff, 0x0a];
    let req = request(
        &text,
        Policy {
            write_token: true,
            strict: true,
        },
        true,
        Some(text.clone()),
        Some(text.clone()),
    );
    assert_eq!(req.store_path, text);
    assert_eq!(req.cwd.as_deref(), Some(text.as_slice()));
    assert_eq!(req.session.as_deref(), Some(text.as_slice()));
}

#[test]
fn the_request_grows_linearly_with_the_cwd() {
    let small = "x".repeat(20_000);
    let large = "x".repeat(200_000);
    let (small, large) = (row(&small), row(&large));
    timing::grows_within(
        "request_caller replay: 20,000 and 200,000 code points",
        timing::TENFOLD,
        &mut || timing::once(|| replay(&small, &[0x2f], request)),
        &mut || timing::once(|| replay(&large, &[0x2f], request)),
    );
}

#[cfg(unix)]
mod store {
    use bettermemory_core::request_caller::has_home;
    use bettermemory_core::store::open::open_for_writing;
    use bettermemory_core::unicode::cps;

    use super::common::opened::{self, engine_provider};
    use super::common::stores::scratch;

    #[test]
    fn has_home_over_odd_ids_answers_false_without_a_panic() {
        let dir = scratch("has_home_robust");
        let c = dir.0.join("c");
        opened::made("intact", &c);
        opened::setup(
            &[serde_json::json!({"bind": "memory.sqlite"})],
            &c,
            &super::common::stores::store_id(),
        );
        let store = open_for_writing(
            &c.join("memory.sqlite"),
            &c.join("keys"),
            &engine_provider(),
        )
        .expect("open");
        let long = cps(&"a".repeat(1_000_000));
        for id in [
            long,
            vec![0],
            vec![0xd800, 0xdc00],
            cps("' OR 1=1 --"),
            cps("%_"),
        ] {
            assert!(!has_home(store.connection(), &id).expect("has_home"));
        }
        store.close().expect("close");
    }
}
