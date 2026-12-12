//! Cases a plausible wrong body reader or state machine fails: a pipelined
//! request read before the response (no PAUSED), a body that runs into
//! the next request or a next head read out of a body, MUST_CLOSE not
//! reached on `Connection: close`, HTTP/1.0 or a closing response, the
//! size limit applied to a body or a paused buffer, `start_next_cycle`
//! allowed from MUST_CLOSE or mid-body, and the switch, `100-continue`
//! and end-of-input rules.

use bettermemory_serve::h11::{
    ConnectionState, Event, Kind, Misuse, Proposal, Reader, ReceiveBuffer, Refusal, Role,
    ServerEvent, State,
};

const GET: &[u8] = b"GET / HTTP/1.1\r\nHost: a\r\n\r\n";
const GET2: &[u8] = b"GET /2 HTTP/1.1\r\nHost: a\r\n\r\n";

fn reader(data: &[u8]) -> Reader {
    let mut r = Reader::new();
    r.receive_data(data).unwrap();
    r
}

fn post(length: &str, extra: &str, body: &[u8]) -> Vec<u8> {
    let mut v = format!("POST / HTTP/1.1\r\nHost: a\r\n{extra}Content-Length: {length}\r\n\r\n")
        .into_bytes();
    v.extend_from_slice(body);
    v
}

fn request(r: &mut Reader) {
    assert!(matches!(r.next_event(), Event::Request(_)));
}

fn target(event: Event) -> Vec<u8> {
    match event {
        Event::Request(head) => head.raw.target,
        other => panic!("not a request: {other:?}"),
    }
}

/// uvicorn's cycle's three sends with keep-alive as h11 writes it.
fn respond(r: &mut Reader, status: u16, close: bool) -> Result<(), Misuse> {
    let keep_alive = r.joint().keep_alive && !close;
    r.process_server_event(ServerEvent::Response { status, keep_alive })?;
    r.process_server_event(ServerEvent::Data)?;
    r.process_server_event(ServerEvent::EndOfMessage)
}

#[test]
fn a_pipelined_request_waits_for_the_response() {
    let mut data = GET.to_vec();
    data.extend_from_slice(GET2);
    let mut r = reader(&data);
    request(&mut r);
    assert_eq!(r.next_event(), Event::EndOfMessage);
    for _ in 0..3 {
        assert_eq!(r.next_event(), Event::Paused);
    }
    assert_eq!(r.trailing_data().0, GET2);
    // The next cycle cannot start before the server is DONE.
    assert_eq!(r.start_next_cycle(), Err(Misuse::NotReusable));
    assert_eq!(r.next_event(), Event::Paused);
    respond(&mut r, 200, false).unwrap();
    assert_eq!((r.state(), r.server_state()), (State::Done, State::Done));
    r.start_next_cycle().unwrap();
    assert_eq!(target(r.next_event()), b"/2");
}

#[test]
fn done_with_an_empty_buffer_needs_data_not_a_pause() {
    let mut r = reader(GET);
    request(&mut r);
    assert_eq!(r.next_event(), Event::EndOfMessage);
    assert_eq!(r.next_event(), Event::NeedData);
    r.receive_data(b"G").unwrap();
    assert_eq!(r.next_event(), Event::Paused);
}

#[test]
fn a_body_ends_at_its_length() {
    let mut data = post("3", "", b"abc");
    data.extend_from_slice(GET2);
    let mut r = reader(&data);
    request(&mut r);
    assert_eq!(r.next_event(), Event::Data(b"abc".to_vec()));
    assert_eq!(r.next_event(), Event::EndOfMessage);
    assert_eq!(r.next_event(), Event::Paused);
    assert_eq!(r.trailing_data().0, GET2);
}

#[test]
fn a_head_inside_a_body_is_data() {
    let inner = b"GET /x HTTP/1.1\r\nHost: a\r\n\r\n";
    let mut r = reader(&post(&inner.len().to_string(), "", inner));
    request(&mut r);
    assert_eq!(r.next_event(), Event::Data(inner.to_vec()));
    assert_eq!(r.next_event(), Event::EndOfMessage);
    respond(&mut r, 200, false).unwrap();
    r.start_next_cycle().unwrap();
    assert_eq!(r.next_event(), Event::NeedData);
}

#[test]
fn a_zero_length_body_ends_at_once() {
    let mut r = reader(&post("0", "", b"x"));
    request(&mut r);
    assert_eq!(r.next_event(), Event::EndOfMessage);
    assert_eq!(r.trailing_data().0, b"x");
}

#[test]
fn connection_close_reaches_must_close() {
    let mut r = reader(&post("2", "Connection: close\r\n", b"ab"));
    request(&mut r);
    assert!(!r.joint().keep_alive);
    assert_eq!(r.next_event(), Event::Data(b"ab".to_vec()));
    assert_eq!(r.next_event(), Event::EndOfMessage);
    assert_eq!(r.state(), State::MustClose);
    respond(&mut r, 200, true).unwrap();
    assert_eq!(r.server_state(), State::MustClose);
    assert_eq!(r.start_next_cycle(), Err(Misuse::NotReusable));
    assert_eq!(r.state(), State::MustClose);
    r.receive_data(GET2).unwrap();
    assert_eq!(r.next_event(), Event::Refused(Refusal::UnexpectedData));
    assert_eq!(r.state(), State::Error);
}

#[test]
fn http_1_0_reaches_must_close() {
    let mut r = reader(b"GET / HTTP/1.0\r\n\r\n");
    request(&mut r);
    assert_eq!(r.next_event(), Event::EndOfMessage);
    assert_eq!(r.state(), State::MustClose);
    assert_eq!(r.their_http_version(), Some(&b"1.0"[..]));
}

#[test]
fn a_closing_response_closes_both() {
    let mut data = GET.to_vec();
    data.extend_from_slice(GET2);
    let mut r = reader(&data);
    request(&mut r);
    assert_eq!(r.next_event(), Event::EndOfMessage);
    assert_eq!(r.state(), State::Done);
    respond(&mut r, 200, true).unwrap();
    assert_eq!(
        (r.state(), r.server_state()),
        (State::MustClose, State::MustClose)
    );
    r.process_server_event(ServerEvent::ConnectionClosed)
        .unwrap();
    assert_eq!(r.server_state(), State::Closed);
    assert_eq!(r.next_event(), Event::Refused(Refusal::UnexpectedData));
}

#[test]
fn a_switch_proposal_wins_over_must_close() {
    let mut r = reader(b"CONNECT a:1 HTTP/1.0\r\n\r\n");
    request(&mut r);
    assert_eq!(r.next_event(), Event::EndOfMessage);
    assert_eq!(r.state(), State::MightSwitchProtocol);
    assert_eq!(r.next_event(), Event::Paused);
    respond(&mut r, 400, false).unwrap();
    assert_eq!(r.state(), State::MustClose);
}

#[test]
fn the_size_limit_never_reads_a_body() {
    // A buffer past 16 KiB inside a body is read whole, in pieces or not.
    let mut r = reader(&post("40000", "", b""));
    request(&mut r);
    assert_eq!(r.next_event(), Event::NeedData);
    r.receive_data(&[b'a'; 20_000]).unwrap();
    assert_eq!(r.next_event(), Event::Data(vec![b'a'; 20_000]));
    assert_eq!(r.next_event(), Event::NeedData);
    let mut got = 20_000;
    for _ in 0..5 {
        r.receive_data(&[b'a'; 4000]).unwrap();
        match r.next_event() {
            Event::Data(d) => got += d.len(),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(got, 40_000);
    assert_eq!(r.next_event(), Event::EndOfMessage);
}

#[test]
fn the_size_limit_never_reads_a_paused_buffer() {
    let mut r = reader(GET);
    request(&mut r);
    assert_eq!(r.next_event(), Event::EndOfMessage);
    r.receive_data(&[b'a'; 20_000]).unwrap();
    assert_eq!(r.next_event(), Event::Paused);
    assert_eq!(r.state(), State::Done);
    respond(&mut r, 200, false).unwrap();
    r.start_next_cycle().unwrap();
    assert_eq!(r.next_event(), Event::Refused(Refusal::TooLong));
}

#[test]
fn start_next_cycle_needs_both_done() {
    let mut r = reader(&post("3", "", b"a"));
    request(&mut r);
    assert_eq!(r.start_next_cycle(), Err(Misuse::NotReusable));
    assert_eq!(r.next_event(), Event::Data(b"a".to_vec()));
    assert_eq!(r.state(), State::SendBody);
    let mut s = ConnectionState::default();
    assert_eq!(s.start_next_cycle(), Err(Misuse::NotReusable));
    s.process_event(Role::Client, Kind::Request, None).unwrap();
    // A transition the client's table does not hold changes nothing.
    assert_eq!(
        s.process_event(Role::Client, Kind::Request, None),
        Err(Misuse::Transition {
            role: Role::Client,
            state: State::SendBody,
            kind: Kind::Request
        })
    );
    assert_eq!(s.state(Role::Client), State::SendBody);
    assert_eq!(s.state(Role::Server), State::SendResponse);
}

#[test]
fn the_end_of_input() {
    let mut r = reader(&post("5", "", b"ab"));
    request(&mut r);
    assert_eq!(r.next_event(), Event::Data(b"ab".to_vec()));
    r.receive_data(b"").unwrap();
    assert_eq!(
        r.next_event(),
        Event::Refused(Refusal::BodyClosed {
            received: 2,
            expected: 5
        })
    );
    // DONE, then the end of input: the client CLOSED, the server must close
    // once it is DONE.
    let mut r = reader(GET);
    request(&mut r);
    assert_eq!(r.next_event(), Event::EndOfMessage);
    r.receive_data(b"").unwrap();
    assert_eq!(r.next_event(), Event::Closed);
    assert_eq!(r.state(), State::Closed);
    respond(&mut r, 200, false).unwrap();
    assert_eq!(r.server_state(), State::MustClose);
    // Between requests: the server too.
    let mut r = Reader::new();
    r.receive_data(b"").unwrap();
    assert_eq!(r.next_event(), Event::Closed);
    assert_eq!(r.server_state(), State::MustClose);
    // A huge declared length is counted, not overflowed.
    let mut r = reader(&post("99999999999999999999", "", b"ab"));
    request(&mut r);
    assert_eq!(r.next_event(), Event::Data(b"ab".to_vec()));
    r.receive_data(b"").unwrap();
    assert_eq!(
        r.next_event(),
        Event::Refused(Refusal::BodyClosed {
            received: 2,
            expected: 99_999_999_999_999_999_999
        })
    );
}

#[test]
fn switches() {
    // A 101 upgrades only a pending Upgrade.
    let mut r = reader(GET);
    request(&mut r);
    assert_eq!(
        r.process_server_event(ServerEvent::InformationalResponse { status: 101 }),
        Err(Misuse::NoProposal)
    );
    assert_eq!(r.server_state(), State::Error);
    assert_eq!(
        r.process_server_event(ServerEvent::Data),
        Err(Misuse::AfterError)
    );
    let up = b"GET / HTTP/1.1\r\nHost: a\r\nUpgrade: h2c\r\n\r\nrest";
    let mut r = reader(up);
    request(&mut r);
    assert!(r.joint().proposals.upgrade);
    assert_eq!(r.next_event(), Event::EndOfMessage);
    assert_eq!(r.next_event(), Event::Paused);
    // A 2xx response is no switch for an Upgrade: it clears the proposal.
    let mut other = r.clone();
    respond(&mut other, 200, false).unwrap();
    assert!(!other.joint().proposals.upgrade);
    assert_eq!(other.state(), State::Done);
    // An informational response other than 101 keeps it.
    r.process_server_event(ServerEvent::InformationalResponse { status: 100 })
        .unwrap();
    assert_eq!(r.state(), State::MightSwitchProtocol);
    r.process_server_event(ServerEvent::InformationalResponse { status: 101 })
        .unwrap();
    assert_eq!(
        (r.state(), r.server_state()),
        (State::SwitchedProtocol, State::SwitchedProtocol)
    );
    assert_eq!(r.next_event(), Event::Paused);
    assert_eq!(r.trailing_data().0, b"rest");
    // CONNECT: a 2xx switches, anything else refuses.
    let mut r = reader(b"CONNECT a:1 HTTP/1.1\r\nHost: a\r\n\r\n");
    request(&mut r);
    assert_eq!(r.next_event(), Event::EndOfMessage);
    let mut refused = r.clone();
    respond(&mut refused, 300, false).unwrap();
    assert_eq!(refused.state(), State::Done);
    r.process_server_event(ServerEvent::Response {
        status: 299,
        keep_alive: true,
    })
    .unwrap();
    assert_eq!(r.server_state(), State::SwitchedProtocol);
    assert!(matches!(
        r.process_server_event(ServerEvent::Data),
        Err(Misuse::Transition { .. })
    ));
}

#[test]
fn waiting_for_100_continue() {
    let expect = "Expect: 100-continue\r\n";
    let mut r = reader(&post("2", expect, b""));
    request(&mut r);
    assert!(r.waiting_for_continue());
    assert_eq!(r.next_event(), Event::NeedData);
    assert!(r.waiting_for_continue());
    r.receive_data(b"a").unwrap();
    assert_eq!(r.next_event(), Event::Data(b"a".to_vec()));
    assert!(!r.waiting_for_continue());
    let mut r = reader(&post("2", expect, b""));
    request(&mut r);
    r.process_server_event(ServerEvent::InformationalResponse { status: 100 })
        .unwrap();
    assert!(!r.waiting_for_continue());
    let mut r = reader(b"POST / HTTP/1.0\r\nExpect: 100-continue\r\n\r\n");
    request(&mut r);
    assert!(!r.waiting_for_continue());
}

#[test]
fn a_server_error_closes_the_client_after_its_message() {
    let mut r = reader(&post("2", "", b"a"));
    request(&mut r);
    assert!(r.process_server_event(ServerEvent::Data).is_err());
    assert_eq!(r.server_state(), State::Error);
    assert_eq!(r.next_event(), Event::Data(b"a".to_vec()));
    r.receive_data(b"b").unwrap();
    assert_eq!(r.next_event(), Event::Data(b"b".to_vec()));
    assert_eq!(r.next_event(), Event::EndOfMessage);
    assert_eq!(r.state(), State::MustClose);
}

#[test]
fn a_request_while_the_server_is_not_idle() {
    let mut r = Reader::new();
    r.process_server_event(ServerEvent::Response {
        status: 200,
        keep_alive: true,
    })
    .unwrap();
    r.receive_data(GET).unwrap();
    assert!(matches!(
        r.next_event(),
        Event::Refused(Refusal::Unhandled(Misuse::Transition {
            role: Role::Server,
            state: State::SendBody,
            kind: Kind::Request
        }))
    ));
    assert_eq!(r.state(), State::Error);
}

#[test]
fn a_misplaced_event_moves_nothing() {
    // h11: a Request under SERVER has no key in SERVER[IDLE]
    // (LocalProtocolError), a switch event under CLIENT fails an assert;
    // both before any state or proposal moves.
    let mut s = ConnectionState::default();
    assert_eq!(
        s.process_event(Role::Server, Kind::Request, None),
        Err(Misuse::Transition {
            role: Role::Server,
            state: State::Idle,
            kind: Kind::Request
        })
    );
    assert_eq!(s, ConnectionState::default());
    s.process_client_switch_proposal(Proposal::Upgrade);
    let proposed = s;
    for (kind, switch) in [
        (Kind::InformationalResponse, Proposal::Upgrade),
        (Kind::Response, Proposal::Connect),
    ] {
        assert_eq!(
            s.process_event(Role::Client, kind, Some(switch)),
            Err(Misuse::Transition {
                role: Role::Client,
                state: State::Idle,
                kind
            })
        );
        assert_eq!(s, proposed);
    }
}

#[test]
fn the_server_closing_an_idle_connection_closes_the_client() {
    let mut r = reader(GET);
    request(&mut r);
    assert_eq!(r.next_event(), Event::EndOfMessage);
    respond(&mut r, 200, false).unwrap();
    r.start_next_cycle().unwrap();
    r.process_server_event(ServerEvent::ConnectionClosed)
        .unwrap();
    assert_eq!(
        (r.state(), r.server_state()),
        (State::MustClose, State::Closed)
    );
    r.receive_data(GET2).unwrap();
    assert_eq!(r.next_event(), Event::Refused(Refusal::UnexpectedData));
}

#[test]
fn their_http_version_is_the_last_requests() {
    let mut data = GET.to_vec();
    data.extend_from_slice(b"GET /2 HTTP/1.0\r\n\r\n");
    let mut r = reader(&data);
    request(&mut r);
    assert_eq!(r.next_event(), Event::EndOfMessage);
    assert_eq!(r.their_http_version(), Some(&b"1.1"[..]));
    respond(&mut r, 200, false).unwrap();
    r.start_next_cycle().unwrap();
    request(&mut r);
    assert_eq!(r.their_http_version(), Some(&b"1.0"[..]));
}

#[test]
fn chunked_is_declined_and_nothing_is_read() {
    let body = b"5\r\nhello\r\n0\r\n\r\n";
    let mut data = b"POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
    data.extend_from_slice(body);
    let mut r = reader(&data);
    request(&mut r);
    for _ in 0..2 {
        assert_eq!(r.next_event(), Event::Declined("h11chunked"));
    }
    assert_eq!(r.trailing_data().0, body);
    assert_eq!(r.state(), State::SendBody);
}

#[test]
fn the_state_machine_settles() {
    let mut s = ConnectionState::default();
    s.process_event(Role::Client, Kind::Request, None).unwrap();
    assert_eq!(s.state(Role::Server), State::SendResponse);
    s.process_client_switch_proposal(Proposal::Connect);
    s.process_keep_alive_disabled();
    s.process_event(Role::Client, Kind::EndOfMessage, None)
        .unwrap();
    assert_eq!(s.state(Role::Client), State::MightSwitchProtocol);
    s.process_error(Role::Server);
    assert_eq!(s.state(Role::Client), State::MightSwitchProtocol);
    let mut s = ConnectionState::default();
    s.process_event(Role::Client, Kind::Request, None).unwrap();
    s.process_event(Role::Client, Kind::EndOfMessage, None)
        .unwrap();
    s.process_error(Role::Server);
    assert_eq!(s.state(Role::Client), State::MustClose);
    let mut s = ConnectionState::default();
    s.process_error(Role::Client);
    assert_eq!(s.state(Role::Server), State::Idle);
    s.process_event(Role::Server, Kind::Response, None).unwrap();
    s.process_event(Role::Server, Kind::EndOfMessage, None)
        .unwrap();
    assert_eq!(s.state(Role::Server), State::MustClose);
}

#[test]
fn extract_at_most() {
    let mut b = ReceiveBuffer::default();
    assert_eq!(b.extract_at_most(5), None);
    b.push(b"abcdef");
    assert_eq!(b.extract_at_most(0), None);
    assert_eq!(b.extract_at_most(4), Some(b"abcd".to_vec()));
    assert_eq!(b.extract_at_most(u128::MAX), Some(b"ef".to_vec()));
    assert!(b.is_empty());
    b.push(b"gh");
    assert_eq!(b.as_bytes(), b"gh");
}
