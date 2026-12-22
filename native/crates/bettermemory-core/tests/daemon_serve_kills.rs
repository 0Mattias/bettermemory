//! Plausible wrong implementations of `daemon_serve` that the golden rows
//! refuse. Each mutant is run over the rows of its kind and must part
//! from the reference on at least one. The bind mutants run everywhere;
//! the state and stop mutants read the POSIX-only file.

mod common;

use std::net::{Ipv4Addr, SocketAddrV4, TcpListener};

use bettermemory_core::daemon_serve::{
    address_of, bind, listen_socket, BindError, Listen, StdListen,
};
use bettermemory_core::fsdata::{OsError, PyErr};
use common::daemon_serve::{bind_row, reference_binder, ListenFn};
use serde_json::Value;

fn rows_of(file: &str, kind: &str) -> Vec<Value> {
    let rows: Vec<Value> = common::jsonl(file)
        .into_iter()
        .skip(1)
        .filter(|r| r["k"] == kind)
        .collect();
    assert!(!rows.is_empty(), "{file}: no {kind} row");
    rows
}

/// `_listen_socket` with the port's range checked before the address is
/// looked up.
fn range_first(host: &str, port: i64) -> Result<TcpListener, BindError> {
    if host.contains('\0') {
        return Err(BindError::Type);
    }
    let port = u16::try_from(port).map_err(|_| BindError::Overflow)?;
    let addr = address_of(&mut StdListen, host)?;
    StdListen
        .listen(SocketAddrV4::new(addr, port))
        .map_err(BindError::Os)
}

/// `_listen_socket` with the host's NUL found by the lookup (a gaierror)
/// rather than refused first.
fn nul_looked_up(host: &str, port: i64) -> Result<TcpListener, BindError> {
    if host.contains('\0') {
        return Err(BindError::Gai);
    }
    listen_socket(&mut StdListen, host, port)
}

fn std_listen(host: &str, port: i64) -> Result<TcpListener, BindError> {
    listen_socket(&mut StdListen, host, port)
}

type ListenOf = fn(&str, i64) -> Result<TcpListener, BindError>;

fn retry_always(h: &str, p: i64, l: &mut ListenFn<'_>) -> Result<TcpListener, BindError> {
    l(h, p).or_else(|_| l(h, 0))
}

fn never_retry(h: &str, p: i64, l: &mut ListenFn<'_>) -> Result<TcpListener, BindError> {
    l(h, p)
}

fn retry_port_zero(h: &str, p: i64, l: &mut ListenFn<'_>) -> Result<TcpListener, BindError> {
    match l(h, p) {
        Err(e) if e.is_os_error() => l(h, 0),
        other => other,
    }
}

fn retry_same(h: &str, p: i64, l: &mut ListenFn<'_>) -> Result<TcpListener, BindError> {
    match l(h, p) {
        Err(e) if e.is_os_error() && p != 0 => l(h, p),
        other => other,
    }
}

fn retry_gai_not(h: &str, p: i64, l: &mut ListenFn<'_>) -> Result<TcpListener, BindError> {
    match l(h, p) {
        Err(BindError::Os(e)) if p != 0 => l(h, 0).map_err(|_| BindError::Os(e)),
        other => other,
    }
}

#[test]
fn every_bind_mutant_is_refused() {
    let rows = rows_of("daemon_serve.jsonl", "bind");
    let binders: [(&str, &common::daemon_serve::Binder); 5] = [
        ("retries on any failure", &retry_always),
        ("never retries", &never_retry),
        ("retries a port of 0", &retry_port_zero),
        ("retries the same port", &retry_same),
        ("a gaierror not retried", &retry_gai_not),
    ];
    for (name, binder) in binders {
        let parts = rows
            .iter()
            .any(|row| bind_row(row, binder, &mut |h, p| std_listen(h, p)) != *row);
        assert!(parts, "the mutant that {name} passes every bind row");
    }
    let listens: [(&str, ListenOf); 2] = [
        ("checks the port's range first", range_first),
        ("looks a NUL up", nul_looked_up),
    ];
    for (name, listen) in listens {
        let parts = rows
            .iter()
            .any(|row| bind_row(row, &reference_binder, &mut |h, p| listen(h, p)) != *row);
        assert!(parts, "the mutant that {name} passes every bind row");
    }
}

/// A [`Listen`] whose lookups and sockets are counted, the socket a
/// scripted answer.
struct Counted {
    lookups: Vec<String>,
    listens: Vec<SocketAddrV4>,
    answers: Vec<Result<(), OsError>>,
}

impl Listen for Counted {
    type Socket = SocketAddrV4;
    fn lookup(&mut self, name: &str) -> Option<Ipv4Addr> {
        self.lookups.push(name.to_string());
        (name == "localhost").then_some(Ipv4Addr::LOCALHOST)
    }
    fn listen(&mut self, addr: SocketAddrV4) -> Result<SocketAddrV4, OsError> {
        self.listens.push(addr);
        self.answers.remove(0).map(|()| addr)
    }
}

fn counted(answers: Vec<Result<(), OsError>>) -> Counted {
    Counted {
        lookups: Vec::new(),
        listens: Vec::new(),
        answers,
    }
}

#[test]
fn the_address_is_read_as_setipaddr_reads_it() {
    let in_use = OsError::of_class(PyErr::Os);
    let mut l = counted(vec![Ok(())]);
    assert_eq!(
        bind(&mut l, "", 7397),
        Ok(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 7397))
    );
    let mut l = counted(vec![Ok(()), Ok(())]);
    assert_eq!(
        bind(&mut l, "<broadcast>", 1),
        Ok(SocketAddrV4::new(Ipv4Addr::BROADCAST, 1))
    );
    assert_eq!(
        bind(&mut l, "255.255.255.255", 1),
        Ok(SocketAddrV4::new(Ipv4Addr::BROADCAST, 1))
    );
    assert!(l.lookups.is_empty(), "no lookup of a numeric address");
    // A name is looked up once a call; a held port asks again for 0.
    let mut l = counted(vec![Err(in_use), Ok(())]);
    assert_eq!(
        bind(&mut l, "localhost", 7397),
        Ok(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
    );
    assert_eq!(l.lookups, ["localhost", "localhost"]);
    // An unknown name: two lookups, no socket.
    let mut l = counted(Vec::new());
    assert_eq!(bind(&mut l, "nowhere", 7397), Err(BindError::Gai));
    assert_eq!(l.lookups.len(), 2);
    assert!(l.listens.is_empty());
    // A port of 0 that fails raises at once.
    let mut l = counted(vec![Err(in_use)]);
    assert_eq!(bind(&mut l, "127.0.0.1", 0), Err(BindError::Os(in_use)));
    assert_eq!(l.listens.len(), 1);
    // The port's range is read after the lookup, its C int bound before.
    let mut l = counted(Vec::new());
    assert_eq!(bind(&mut l, "localhost", 65536), Err(BindError::Overflow));
    assert_eq!(l.lookups, ["localhost"]);
    let mut l = counted(Vec::new());
    assert_eq!(bind(&mut l, "localhost", 1 << 31), Err(BindError::Overflow));
    assert!(l.lookups.is_empty());
}

#[cfg(unix)]
mod posix {
    use super::*;
    use bettermemory_core::daemon_serve::{
        daemon_state, serving_line, stop_serving, wait_for_workers, Fault, Serving, Stopping,
        KEYBOARD_INTERRUPT,
    };
    use bettermemory_core::daemon_state::write_state;
    use bettermemory_core::index_check::Logged;
    use bettermemory_core::pyvalue::PyValue;
    use bettermemory_core::unicode::cps;
    use common::daemon_serve::{state_row, stop_row, ScriptStop, StopFn};

    const POSIX: &str = "daemon_serve_posix.jsonl";

    type Edit = fn(&Serving<'_>, &mut Vec<(PyValue, PyValue)>, &mut Logged);

    fn set(items: &mut [(PyValue, PyValue)], key: &str, value: PyValue) {
        let k = PyValue::Str(cps(key));
        for (ik, iv) in items.iter_mut() {
            if *ik == k {
                *iv = value;
                return;
            }
        }
        panic!("no key {key}");
    }

    fn state_mutant(edit: Edit) -> bool {
        rows_of(POSIX, "state").iter().any(|row| {
            let got = state_row(row, &mut |h, sfs, dir, s| {
                let PyValue::Dict(items) = &daemon_state(s) else {
                    panic!("a dict")
                };
                let mut items = items.clone();
                let mut line = serving_line(s);
                edit(s, &mut items, &mut line);
                write_state(h, sfs, dir, &PyValue::Dict(items), s.pid)?;
                Ok(line)
            });
            got != *row
        })
    }

    #[test]
    fn every_state_mutant_is_refused() {
        let edits: [(&str, Edit); 7] = [
            ("started without the Z", |s, items, _| {
                set(items, "started", PyValue::Str(cps(&s.started.isoformat())))
            }),
            ("started with six digits always", |s, items, _| {
                let t = s.started;
                let text = format!(
                    "{}.{:06}Z",
                    t.strftime("%Y-%m-%dT%H:%M:%S").expect("a time"),
                    t.microsecond
                );
                set(items, "started", PyValue::Str(cps(&text)))
            }),
            ("the port as text", |s, items, _| {
                set(items, "port", PyValue::Str(cps(&s.port.to_string())))
            }),
            ("the proof's key true", |_, items, _| {
                set(items, "health_proof", PyValue::Bool(true))
            }),
            ("no proof key", |_, items, _| items.truncate(6)),
            ("the line without the host", |s, _, line| {
                let mut text = cps("bettermemory daemon ");
                text.extend_from_slice(s.version);
                text.extend(cps(&format!(" on port {}, store ", s.port)));
                text.extend_from_slice(s.store);
                line.text = text;
            }),
            ("the line logged as a warning", |_, _, line| {
                line.level = "warning"
            }),
        ];
        for (name, edit) in edits {
            assert!(state_mutant(edit), "the mutant with {name} passes");
        }
    }

    #[derive(Clone, Copy, Default)]
    struct Mutant {
        /// Each step of the store's close in a group of its own.
        apart: bool,
        /// The socket closed whatever `remove_state` raised.
        socket_always: bool,
        /// The first fault raised propagates.
        first_wins: bool,
        /// `settle`'s `BaseException` logged as an `Exception` is.
        settle_catches_all: bool,
        /// `finish_workers` called once, its interrupt raised.
        no_wait: bool,
        /// A failed close of the workers raised.
        close_raises: bool,
        /// `settle` run however the holder stands.
        always_settle: bool,
        /// The close of the store skipped where the watch's stop failed.
        no_finally: bool,
    }

    fn err_line(parts: &[&[u32]]) -> Logged {
        Logged {
            level: "error",
            text: parts.concat(),
        }
    }

    fn mutated(
        m: Mutant,
        s: &mut ScriptStop,
        store: &[u32],
        log: &mut Vec<Logged>,
    ) -> Result<(), Fault> {
        let mut raised: Vec<Fault> = Vec::new();
        if let Err(f) = s.close_workers() {
            if m.close_raises {
                return Err(f);
            }
            log.push(err_line(&[&cps(
                "closing the daemon's workers was cut short",
            )]));
        }
        let outer: Result<(), Fault> = (|| {
            s.stop_watch()?;
            if m.always_settle || !s.settled() {
                match s.settle() {
                    Err(Fault::Exception(_)) => log.push(err_line(&[
                        &cps("saving the removed store "),
                        store,
                        &cps(" failed"),
                    ])),
                    Err(f) if m.settle_catches_all => {
                        drop(f);
                        log.push(err_line(&[
                            &cps("saving the removed store "),
                            store,
                            &cps(" failed"),
                        ]))
                    }
                    other => other?,
                }
            }
            Ok(())
        })();
        if let Err(f) = &outer {
            if m.no_finally {
                return Err(f.clone());
            }
            raised.push(f.clone());
        }
        let closing = |log: &mut Vec<Logged>| {
            log.push(err_line(&[
                &cps("closing the store "),
                store,
                &cps(" failed"),
            ]))
        };
        let inner = if m.apart {
            let mut out = Ok(());
            let waited = if m.no_wait {
                s.finish_workers()
            } else {
                wait_for_workers(s, log)
            };
            for r in [waited, s.optimize_store(), s.close_store()] {
                match r {
                    Err(Fault::Exception(_)) => closing(log),
                    Err(f) => out = Err(f),
                    Ok(()) => {}
                }
            }
            out
        } else {
            match (|| {
                if m.no_wait {
                    s.finish_workers()?;
                } else {
                    wait_for_workers(s, log)?;
                }
                s.optimize_store()?;
                s.close_store()
            })() {
                Err(Fault::Exception(_)) => {
                    closing(log);
                    Ok(())
                }
                other => other,
            }
        };
        if let Err(f) = &inner {
            raised.push(f.clone());
        }
        let removed = s.remove_state();
        if let Err(f) = &removed {
            raised.push(f.clone());
            if !m.socket_always {
                return Err(if m.first_wins {
                    raised[0].clone()
                } else {
                    f.clone()
                });
            }
        }
        if let Err(f) = s.close_socket() {
            raised.push(f);
        }
        match raised.len() {
            0 => Ok(()),
            _ if m.first_wins => Err(raised[0].clone()),
            n => Err(raised[n - 1].clone()),
        }
    }

    #[test]
    fn the_reference_order_passes_its_own_rows() {
        let stop: &StopFn = &|s, store, log| mutated(Mutant::default(), s, store, log);
        for row in rows_of(POSIX, "stop") {
            assert_eq!(stop_row(&row, stop), row);
            assert_eq!(stop_row(&row, &|s, st, l| stop_serving(s, st, l)), row);
        }
    }

    #[test]
    fn every_stop_mutant_is_refused() {
        let rows = rows_of(POSIX, "stop");
        let mutants: [(&str, Mutant); 8] = [
            (
                "closes each part of the store apart",
                Mutant {
                    apart: true,
                    ..Mutant::default()
                },
            ),
            (
                "closes the socket whatever",
                Mutant {
                    socket_always: true,
                    ..Mutant::default()
                },
            ),
            (
                "raises the first fault",
                Mutant {
                    first_wins: true,
                    ..Mutant::default()
                },
            ),
            (
                "catches settle's every fault",
                Mutant {
                    settle_catches_all: true,
                    ..Mutant::default()
                },
            ),
            (
                "does not wait through an interrupt",
                Mutant {
                    no_wait: true,
                    ..Mutant::default()
                },
            ),
            (
                "raises a failed close of the workers",
                Mutant {
                    close_raises: true,
                    ..Mutant::default()
                },
            ),
            (
                "settles a settled store",
                Mutant {
                    always_settle: true,
                    ..Mutant::default()
                },
            ),
            (
                "skips the close after a failed watch",
                Mutant {
                    no_finally: true,
                    ..Mutant::default()
                },
            ),
        ];
        for (name, m) in mutants {
            let stop: &StopFn = &move |s, store, log| mutated(m, s, store, log);
            let parts = rows.iter().any(|row| stop_row(row, stop) != *row);
            assert!(parts, "the stop that {name} passes every row");
        }
    }

    #[test]
    fn an_interrupt_is_the_only_fault_waited_through() {
        struct Finishes(Vec<Fault>, usize);
        impl Stopping for Finishes {
            fn close_workers(&mut self) -> Result<(), Fault> {
                Ok(())
            }
            fn stop_watch(&mut self) -> Result<(), Fault> {
                Ok(())
            }
            fn settled(&self) -> bool {
                true
            }
            fn settle(&mut self) -> Result<(), Fault> {
                Ok(())
            }
            fn finish_workers(&mut self) -> Result<(), Fault> {
                self.1 += 1;
                if self.0.is_empty() {
                    Ok(())
                } else {
                    Err(self.0.remove(0))
                }
            }
            fn optimize_store(&mut self) -> Result<(), Fault> {
                Ok(())
            }
            fn close_store(&mut self) -> Result<(), Fault> {
                Ok(())
            }
            fn remove_state(&mut self) -> Result<(), Fault> {
                Ok(())
            }
            fn close_socket(&mut self) -> Result<(), Fault> {
                Ok(())
            }
        }
        let ki = || Fault::Base(KEYBOARD_INTERRUPT.to_string());
        let mut f = Finishes(vec![ki(), ki(), ki()], 0);
        let mut log = Vec::new();
        assert_eq!(wait_for_workers(&mut f, &mut log), Ok(()));
        assert_eq!((f.1, log.len()), (4, 3));
        // A `KeyboardInterrupt` that is an `Exception` by its kind is not one.
        let mut f = Finishes(vec![Fault::Exception(KEYBOARD_INTERRUPT.to_string())], 0);
        assert!(wait_for_workers(&mut f, &mut Vec::new()).is_err());
        assert_eq!(f.1, 1);
    }
}
