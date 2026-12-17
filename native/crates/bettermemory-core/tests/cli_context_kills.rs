//! Cases a plausible wrong `cli_context`, `open_owner_store` or
//! `cli_recorder` fails: a bundle check after the open (or none), a store
//! left open when the run at open raises or closed when it does not, the
//! run's line written rather than returned, a run when `migrate` is false,
//! an open after a config that does not load, a refusal with another code
//! or text, the one-shot config warnings repeated under shared guards, and
//! an empty session id kept rather than drawn afresh. POSIX only: the
//! cases run over real scratch files through `SystemFs`, which is not
//! compared with Windows' `pathlib`.

#![cfg(unix)]

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use bettermemory_core::cli::common::context::{
    cli_context, cli_context_with, cli_recorder, open_owner_store, CliContext, ContextError,
    ContextRun, MigrateHook, OwnerError, OwnerOpenError, RecorderHost,
};
use bettermemory_core::config::create::SystemCreate;
use bettermemory_core::config::report::SystemFs;
use bettermemory_core::config::{
    config_from_data, Config, Ctx, Env, Flavour, Guards, Locations, ManagedSource, Source, World,
};
use bettermemory_core::event_recorder::{EventActor, EventSink, PyException};
use bettermemory_core::identity::Published;
use bettermemory_core::log::ring::KeyUnreadable;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::session::Effects;
use bettermemory_core::toml;
use bettermemory_core::unicode::cps;

static N: AtomicUsize = AtomicUsize::new(0);

struct Root(PathBuf);

impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn root() -> Root {
    let n = N.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("bm-clictx-kills-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("store")).unwrap();
    Root(std::fs::canonicalize(&dir).unwrap())
}

fn text(p: &Path) -> String {
    p.to_str().unwrap().to_owned()
}

type Calls = RefCell<Vec<String>>;
type Run = ContextRun<&'static str, &'static str, &'static str, &'static str>;

/// `cli_context_with` over a scratch root whose config file holds `body`
/// (none when None), `BETTERMEMORY_DIR` naming `<root>/store`, the bundle
/// check answering `refusal`, the opener answering `open`, and the hook.
fn run(
    body: Option<&str>,
    refusal: Option<&str>,
    open: impl FnOnce(&Path) -> Result<&'static str, OwnerOpenError<&'static str>>,
    hook: Option<MigrateHook<'_, &'static str, &'static str>>,
    calls: &Calls,
    guards: &mut Guards,
) -> Run {
    let r = root();
    run_at(&r.0, body, refusal, open, hook, calls, guards)
}

#[allow(clippy::too_many_arguments)]
fn run_at(
    root: &Path,
    body: Option<&str>,
    refusal: Option<&str>,
    open: impl FnOnce(&Path) -> Result<&'static str, OwnerOpenError<&'static str>>,
    hook: Option<MigrateHook<'_, &'static str, &'static str>>,
    calls: &Calls,
    guards: &mut Guards,
) -> Run {
    if let Some(body) = body {
        std::fs::write(root.join("config.toml"), body).unwrap();
    }
    let fs = SystemFs {
        home: Some(text(root)),
        cwd: Some(text(root)),
    };
    let mut env = Env::new();
    env.insert("BETTERMEMORY_DIR".into(), text(&root.join("store")));
    let locations = Locations {
        user_config: text(&root.join("config.toml")),
        managed: ManagedSource::File(text(&root.join("managed.toml"))),
        default_keys_dir: String::new(),
        default_state_dir: String::new(),
        system_dirs: Vec::new(),
        flavour: if cfg!(windows) {
            Flavour::Windows
        } else {
            Flavour::Posix
        },
    };
    let world = World {
        fs: &fs,
        env: &env,
        locations: &locations,
    };
    cli_context_with(
        &world,
        &SystemCreate,
        guards,
        |_: &Path| {
            calls.borrow_mut().push("bundle".into());
            Ok::<_, &'static str>(refusal.map(cps))
        },
        |path: &Path| {
            calls.borrow_mut().push("open".into());
            open(path)
        },
        hook,
        |store| calls.borrow_mut().push(format!("close {store}")),
    )
}

fn ok(_: &Path) -> Result<&'static str, OwnerOpenError<&'static str>> {
    Ok("store")
}

fn calls_of(c: &Calls) -> Vec<String> {
    c.borrow().clone()
}

#[test]
fn a_bundle_is_refused_before_any_open() {
    let calls = Calls::default();
    let mut hook = |s, _: &Config| (s, Ok(None));
    let out = run(
        Some(""),
        Some("refused here"),
        ok,
        Some(&mut hook),
        &calls,
        &mut Guards::new(),
    );
    assert_eq!(calls_of(&calls), ["bundle"]);
    match out.result {
        Err(ContextError::Exit(exit)) => {
            assert_eq!(exit.code, 1);
            assert_eq!(exit.stderr, cps("bettermemory: refused here\n"));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_bundle_check_comes_before_the_open_when_it_passes() {
    let calls = Calls::default();
    let out = run(Some(""), None, ok, None, &calls, &mut Guards::new());
    assert_eq!(calls_of(&calls), ["bundle", "open"]);
    assert!(out.result.is_ok());
}

#[test]
fn a_raising_run_closes_the_store_and_passes_its_error_on() {
    let calls = Calls::default();
    let mut hook = |s, _: &Config| (s, Err("hook failed"));
    let out = run(
        Some(""),
        None,
        ok,
        Some(&mut hook),
        &calls,
        &mut Guards::new(),
    );
    assert_eq!(calls_of(&calls), ["bundle", "open", "close store"]);
    assert!(matches!(
        out.result,
        Err(ContextError::Migrate("hook failed"))
    ));
    assert_eq!(out.migrated, None);
}

#[test]
fn a_run_that_answers_leaves_the_store_open() {
    for answer in [
        None,
        Some("bettermemory: membership migrated: 1 records homed\n"),
    ] {
        let calls = Calls::default();
        let mut hook = |s, _: &Config| (s, Ok(answer.map(str::to_owned)));
        let out = run(
            Some(""),
            None,
            ok,
            Some(&mut hook),
            &calls,
            &mut Guards::new(),
        );
        assert_eq!(calls_of(&calls), ["bundle", "open"]);
        let ctx = out.result.expect("a context");
        assert_eq!(ctx.store, "store");
        assert_eq!(
            out.migrated.as_deref(),
            answer,
            "the line is returned as given"
        );
    }
}

#[test]
fn the_hook_gets_the_opened_store_and_the_loaded_config() {
    let calls = Calls::default();
    let seen = RefCell::new(None);
    let mut hook = |s: &'static str, c: &Config| {
        *seen.borrow_mut() = Some((s, c.get("telemetry", "enabled").as_bool()));
        (s, Ok(None))
    };
    let out = run(
        Some("[telemetry]\nenabled = false\n"),
        None,
        ok,
        Some(&mut hook),
        &calls,
        &mut Guards::new(),
    );
    assert_eq!(*seen.borrow(), Some(("store", false)));
    assert!(!out
        .result
        .unwrap()
        .config
        .get("telemetry", "enabled")
        .as_bool());
}

#[test]
fn no_run_when_migrate_is_false() {
    let calls = Calls::default();
    let out = run(Some(""), None, ok, None, &calls, &mut Guards::new());
    assert_eq!(calls_of(&calls), ["bundle", "open"]);
    assert_eq!(out.migrated, None);
    assert!(out.result.is_ok());
}

#[test]
fn a_config_that_does_not_load_opens_nothing() {
    let calls = Calls::default();
    let out = run(
        Some("[broken\n"),
        None,
        ok,
        None,
        &calls,
        &mut Guards::new(),
    );
    assert!(calls_of(&calls).is_empty());
    assert!(matches!(out.result, Err(ContextError::Config(_))));
    assert_eq!(out.created, None);
}

#[test]
fn a_missing_config_is_written_and_said_once() {
    let calls = Calls::default();
    let out = run(None, None, ok, None, &calls, &mut Guards::new());
    let notice = out.created.expect("the first-run notice");
    assert!(notice.starts_with("[bettermemory] created default config at "));
    assert!(notice.ends_with("config.toml\n"));
}

#[test]
fn an_unreadable_key_and_a_refused_store_end_in_one_line_with_exit_1() {
    let calls = Calls::default();
    let key = |_: &Path| {
        Err(OwnerOpenError::KeyUnreadable(KeyUnreadable {
            path: PathBuf::from("/k/current.key"),
            errno: Some(13),
            reason: "Permission denied".into(),
        }))
    };
    let mut hook = |s, _: &Config| (s, Ok(None));
    let out = run(
        Some(""),
        None,
        key,
        Some(&mut hook),
        &calls,
        &mut Guards::new(),
    );
    assert_eq!(calls_of(&calls), ["bundle", "open"], "no run, no close");
    let Err(ContextError::Exit(exit)) = out.result else {
        panic!("not an exit")
    };
    assert_eq!(exit.code, 1);
    let key_path = text(Path::new("/k/current.key"));
    assert_eq!(
        exit.stderr,
        cps(&format!(
            "bettermemory: the key file {key_path} is there and cannot be read \
             (Permission denied); the store is not rekeyed over it; make it readable \
             and run the command again\n"
        ))
    );

    let calls = Calls::default();
    let refused = |_: &Path| Err(OwnerOpenError::Refused(cps("x is not opened: why")));
    let out = run(Some(""), None, refused, None, &calls, &mut Guards::new());
    let Err(ContextError::Exit(exit)) = out.result else {
        panic!("not an exit")
    };
    assert_eq!(exit.code, 1);
    assert_eq!(exit.stderr, cps("bettermemory: x is not opened: why\n"));
}

#[test]
fn another_open_error_passes_out_unchanged_with_nothing_closed() {
    let calls = Calls::default();
    let other = |_: &Path| Err(OwnerOpenError::Other("boom"));
    let mut hook = |s, _: &Config| (s, Err("never"));
    let out = run(
        Some(""),
        None,
        other,
        Some(&mut hook),
        &calls,
        &mut Guards::new(),
    );
    assert_eq!(calls_of(&calls), ["bundle", "open"]);
    assert!(matches!(out.result, Err(ContextError::Open("boom"))));
}

#[test]
fn open_owner_store_alone() {
    let path = Path::new("/s/memory.sqlite");
    let got: Result<u8, OwnerError<()>> = open_owner_store(path, |p| {
        assert_eq!(p, path);
        Ok(7)
    });
    assert_eq!(got, Ok(7));
    let got: Result<u8, OwnerError<()>> =
        open_owner_store(path, |_| Err(OwnerOpenError::Refused(cps("why\nnext"))));
    let Err(OwnerError::Exit(exit)) = got else {
        panic!()
    };
    // D1: the reference writes `str(exc)` as it is, so a line break in
    // the refused path makes the one line two; this build passes the line
    // through `printable`.
    assert_ne!(exit.stderr, cps("bettermemory: why\nnext\n"));
    assert_eq!(exit.stderr, cps("bettermemory: why\\nnext\n"));
}

#[test]
fn shared_guards_warn_once() {
    let body = "[telemetry]\nmax_bytes = 10\n";
    let mut guards = Guards::new();
    let r = root();
    let calls = Calls::default();
    let first = run_at(&r.0, Some(body), None, ok, None, &calls, &mut guards).warnings;
    assert_eq!(first.len(), 1, "{first:?}");
    let again = run_at(&r.0, Some(body), None, ok, None, &calls, &mut guards).warnings;
    assert!(again.is_empty(), "{again:?}");
    // Another file warns again under the same guards: the guard is per
    // (resolved file, key).
    let other = root();
    let third = run_at(&other.0, Some(body), None, ok, None, &calls, &mut guards).warnings;
    assert_eq!(third.len(), 1);
}

#[test]
fn the_real_bundle_check_refuses_a_bundle_directory() {
    let r = root();
    let store = r.0.join("store");
    std::fs::write(
        store.join("manifest.json"),
        r#"{"format": "bettermemory.backup"}"#,
    )
    .unwrap();
    let fs = SystemFs {
        home: Some(text(&r.0)),
        cwd: Some(text(&r.0)),
    };
    let mut env = Env::new();
    env.insert("BETTERMEMORY_DIR".into(), text(&store));
    let locations = Locations {
        user_config: text(&r.0.join("config.toml")),
        managed: ManagedSource::File(text(&r.0.join("managed.toml"))),
        default_keys_dir: String::new(),
        default_state_dir: String::new(),
        system_dirs: Vec::new(),
        flavour: if cfg!(windows) {
            Flavour::Windows
        } else {
            Flavour::Posix
        },
    };
    let world = World {
        fs: &fs,
        env: &env,
        locations: &locations,
    };
    let opened = RefCell::new(false);
    let out = cli_context::<(), (), ()>(
        &world,
        &SystemCreate,
        &mut Guards::new(),
        |_| {
            *opened.borrow_mut() = true;
            Ok(())
        },
        None,
        |_| {},
    );
    assert!(!*opened.borrow());
    let Err(ContextError::Exit(exit)) = out.result else {
        panic!("{:?}", out.result)
    };
    assert_eq!(exit.code, 1);
    assert!(
        String::from_iter(exit.stderr.iter().map(|&c| char::from_u32(c).unwrap()))
            .contains("is in a backup bundle")
    );
}

struct NoSink;

impl EventSink for NoSink {
    fn record_event(
        &mut self,
        _: &[u32],
        _: PyValue,
        _: EventActor,
        _: Option<bool>,
        _: Option<u32>,
        _: Option<f64>,
        _: Vec<(PyStr, PyValue)>,
    ) -> Result<(), PyException> {
        Ok(())
    }
}

struct Draws(u32);

impl Effects for Draws {
    fn time(&mut self) -> f64 {
        panic!("no clock")
    }
    fn token_hex8(&mut self) -> String {
        self.0 += 1;
        format!("{:016x}", self.0)
    }
}

fn ctx(enabled: bool) -> CliContext<()> {
    let mut guards = Guards::new();
    let mut data = toml::loads(&format!("[telemetry]\nenabled = {enabled}\n")).unwrap();
    CliContext {
        config: config_from_data(&mut data, &Source::registry(), &mut Ctx::new(&mut guards))
            .unwrap(),
        directory: String::new(),
        store: (),
    }
}

fn host() -> RecorderHost<impl FnMut(&Published) -> Result<Option<PyStr>, PyException>> {
    RecorderHost {
        declaration: Box::new(|_: &Published| Ok(None)),
        capture_worktree: |_: &Published| Ok(None),
        warn: Box::new(|_| Ok(())),
    }
}

#[test]
fn an_empty_session_id_is_drawn_afresh_and_a_given_one_kept() {
    let c = ctx(true);
    let mut fx = Draws(0);
    let empty = cli_recorder(
        &c,
        |_| NoSink,
        &cps("cli_x"),
        Some(&[]),
        &[],
        &mut fx,
        host(),
    );
    assert_eq!(empty.session_id, cps("sess_0000000000000001"));
    let none = cli_recorder(&c, |_| NoSink, &cps("cli_x"), None, &[], &mut fx, host());
    assert_eq!(none.session_id, cps("sess_0000000000000002"));
    let given = cli_recorder(
        &c,
        |_| NoSink,
        &cps("cli_x"),
        Some(&cps("s")),
        &[],
        &mut fx,
        host(),
    );
    assert_eq!(given.session_id, cps("s"));
    assert_eq!(fx.0, 2, "a given id draws nothing");
}

#[test]
fn the_recorder_follows_the_telemetry_switch_and_keeps_its_stamps() {
    let mut fx = Draws(0);
    for enabled in [true, false] {
        let c = ctx(enabled);
        let mut rec = cli_recorder(
            &c,
            |_| NoSink,
            &cps("cli_a"),
            None,
            &cps("capture"),
            &mut fx,
            host(),
        );
        assert_eq!(rec.enabled, enabled);
        assert_eq!(rec.attribution, cps("cli_a"));
        assert_eq!(rec.triggered_from, cps("capture"));
        assert_eq!(rec.worktree_root, None);
        let sample = cps("nothing secret here");
        assert_eq!(
            (rec.secret_spans)(&sample),
            bettermemory_core::store::recorder::secret_spans(&sample)
        );
    }
}

#[test]
fn hostile_sizes_do_not_panic() {
    let long = "x".repeat(1 << 20);
    let got: Result<(), OwnerError<()>> = open_owner_store(Path::new(&long), |_| {
        Err(OwnerOpenError::Refused(cps(&long)))
    });
    let Err(OwnerError::Exit(exit)) = got else {
        panic!()
    };
    assert_eq!(exit.stderr.len(), long.len() + "bettermemory: \n".len());
    let lone: PyStr = vec![0xD800, 0x41, 0x10FFFF];
    let got: Result<(), OwnerError<()>> = open_owner_store(Path::new("/s"), |_| {
        Err(OwnerOpenError::Refused(lone.clone()))
    });
    let Err(OwnerError::Exit(exit)) = got else {
        panic!()
    };
    // The lone surrogate is written as its escape (D1's `printable`).
    assert_eq!(exit.stderr, cps("bettermemory: \\ud800A\u{10FFFF}\n"));
    let c = ctx(false);
    let id = vec![0xDFFF; 1 << 16];
    let rec = cli_recorder(&c, |_| NoSink, &id, Some(&id), &id, &mut Draws(0), host());
    assert_eq!(rec.session_id, id);
}
