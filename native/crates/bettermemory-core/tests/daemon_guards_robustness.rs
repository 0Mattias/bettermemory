//! Hostile requests for the daemon's checks: very long targets, escapes
//! that decode to nothing valid, thousands of headers, a Content-Length
//! of a million digits, a query of a hundred thousand fields, a path of
//! nothing but slashes, chunk lengths at the integer bounds. No panic, in
//! debug or release, and time linear in the input.

mod timing;

use bettermemory_core::daemon_guards::{
    asgi_target, guard, health_reply, int_of_bytes, query_get, route, unquote, BodyCount, Gate,
    Header, Health, Origin, Route, Routed, Scope, MAX_BODY_BYTES,
};
use bettermemory_core::daemon_proof::{health_proof, valid_nonce};

const TOKEN: &str = "fixture-token-not-a-secret";

fn routes() -> Vec<Route<'static>> {
    vec![
        Route {
            path: "/mcp",
            methods: None,
        },
        Route {
            path: "/health",
            methods: Some(&["GET"]),
        },
        Route {
            path: "/api/v1/admin/shutdown",
            methods: Some(&["POST"]),
        },
    ]
}

fn ok_headers() -> Vec<Header> {
    vec![
        (b"host".to_vec(), b"127.0.0.1:7397".to_vec()),
        (
            b"authorization".to_vec(),
            format!("Bearer {TOKEN}").into_bytes(),
        ),
    ]
}

#[test]
fn hostile_targets_decode_without_panic() {
    for target in [
        "%".repeat(100_000),
        "%FF".repeat(100_000),
        "%ED%A0%80".repeat(30_000),
        "/".repeat(200_000),
        "?".repeat(100_000),
        format!("/health{}", "%0A".repeat(10_000)),
    ] {
        let (path, _) = asgi_target(target.as_bytes()).expect("ASCII h11 takes");
        let origin = Origin {
            scheme: "http",
            host: Some(b"127.0.0.1:7397"),
            server: None,
            query: b"",
        };
        let _ = route(&routes(), "GET", &path, &origin);
    }
    assert!(asgi_target(b"").is_none());
    assert!(asgi_target(&[0x80; 1000]).is_none());
    let (all_slashes, _) = asgi_target("/".repeat(50_000).as_bytes()).unwrap();
    let origin = Origin {
        scheme: "http",
        host: None,
        server: None,
        query: b"",
    };
    assert!(
        matches!(route(&routes(), "GET", &all_slashes, &origin), Routed::Reply(r) if r.status == 404)
    );
}

#[test]
fn many_headers_and_huge_values() {
    let mut headers = ok_headers();
    for i in 0..20_000 {
        headers.push((b"x-noise".to_vec(), format!("{i}").into_bytes()));
        headers.push((b"content-length".to_vec(), b"_".to_vec()));
    }
    assert_eq!(
        guard(
            Scope::Http,
            "/api/v1/hook/stop",
            &headers,
            TOKEN,
            Some(7397)
        ),
        Gate::Pass
    );
    headers.push((
        b"content-length".to_vec(),
        "9".repeat(1_000_000).into_bytes(),
    ));
    assert_eq!(int_of_bytes(&"9".repeat(1_000_000).into_bytes()), None);
    assert!(matches!(
        guard(
            Scope::Http,
            "/api/v1/hook/stop",
            &headers,
            TOKEN,
            Some(7397)
        ),
        Gate::Pass
    ));
    let huge_host = vec![(b"host".to_vec(), vec![b'a'; 1_000_000])];
    assert!(
        matches!(guard(Scope::Http, "/health", &huge_host, TOKEN, None), Gate::Reply(r) if r.status == 421)
    );
    let huge_auth = vec![
        (b"host".to_vec(), b"localhost".to_vec()),
        (b"authorization".to_vec(), vec![b'B'; 1_000_000]),
    ];
    assert!(
        matches!(guard(Scope::Http, "/x", &huge_auth, TOKEN, None), Gate::Reply(r) if r.status == 401)
    );
}

#[test]
fn chunk_lengths_at_the_integer_bounds() {
    let mut count = BodyCount::default();
    assert!(count.take(MAX_BODY_BYTES, MAX_BODY_BYTES));
    assert!(!count.take(u64::MAX, MAX_BODY_BYTES));
    assert!(count.take(0, MAX_BODY_BYTES));
    assert!(!count.take(1, MAX_BODY_BYTES));
    let mut count = BodyCount { read: u64::MAX };
    assert!(!count.take(1, u64::MAX));
    assert_eq!(
        int_of_bytes(b"-99999999999999999999999999"),
        Some("-99999999999999999999999999".into())
    );
}

#[test]
fn health_and_proof_over_hostile_queries() {
    let query = "nonce=x&".repeat(100_000);
    let health = Health {
        version: &[],
        store: &[0xDFFF],
        pid: u32::MAX,
        orphans: None,
        token: &[0xD800],
    };
    assert_eq!(health_reply(&health, query.as_bytes()).status, 500);
    assert_eq!(query_get(query.as_bytes(), "nonce").as_deref(), Some("x"));
    assert!(!valid_nonce(Some(&"a".repeat(1_000_000))));
    assert!(health_proof(&vec![0x10FFFF; 100_000], &"0".repeat(128)).is_some());
}

#[test]
fn time_grows_linearly() {
    let run = |n: usize| {
        let target = format!("/{}?{}", "%E2%82%AC%FF".repeat(n), "a=%41+b&".repeat(n));
        let query: Vec<u8> = target.split('?').nth(1).unwrap().as_bytes().to_vec();
        let digits = "1_0".repeat(n).into_bytes();
        let slashes = format!("/health{}", "/".repeat(n));
        let origin = Origin {
            scheme: "http",
            host: Some(b"127.0.0.1:7397"),
            server: None,
            query: b"",
        };
        let routes = routes();
        timing::once(|| {
            let decoded = unquote(&target);
            let got = query_get(&query, "a");
            let int = int_of_bytes(&digits);
            let routed = route(&routes, "GET", &slashes, &origin);
            (decoded, got, int, routed)
        })
    };
    timing::grows_within(
        "the checks over 20,000 and 200,000 pieces",
        timing::TENFOLD,
        &mut || run(20_000),
        &mut || run(200_000),
    );
}
