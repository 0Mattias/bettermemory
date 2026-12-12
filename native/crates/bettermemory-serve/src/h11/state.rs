//! h11's joint state machine (`h11/_state.py` 186-365): both roles'
//! states, keep-alive and the client's switch proposals, the event
//! triggered transitions of each role and the state triggered ones
//! applied to a fixed point, and `start_next_cycle`.

use super::Switch;

/// `CLIENT` or `SERVER`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Client,
    Server,
}

/// A role's state (`_state.py`'s sentinels).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Idle,
    SendResponse,
    SendBody,
    Done,
    MustClose,
    Closed,
    MightSwitchProtocol,
    SwitchedProtocol,
    Error,
}

/// The event types the tables read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Request,
    InformationalResponse,
    Response,
    Data,
    EndOfMessage,
    ConnectionClosed,
}

/// `_SWITCH_UPGRADE` or `_SWITCH_CONNECT`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proposal {
    Upgrade,
    Connect,
}

/// The `LocalProtocolError`s of the state machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Misuse {
    /// "can't handle event type ...": no transition for the event in the
    /// role's state. Where the event is the server's view of a request
    /// (`(Request, CLIENT)`) or a switch (`(Response, _SWITCH_CONNECT)`),
    /// h11 raises `AttributeError` instead (its message reads
    /// `__name__` off a tuple); the state after it is the same. A switch
    /// event under the client is h11's `AssertionError`, refused here with
    /// the client's state and nothing moved.
    Transition {
        role: Role,
        state: State,
        kind: Kind,
    },
    /// "Received server _SWITCH_UPGRADE event without a pending proposal".
    NoProposal,
    /// "not in a reusable state".
    NotReusable,
    /// "Can't send data when our state is ERROR".
    AfterError,
}

/// `ConnectionState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConnectionState {
    /// `keep_alive`: false once a request or response disabled it, which
    /// turns DONE into MUST_CLOSE for both roles.
    pub keep_alive: bool,
    /// `pending_switch_proposals`.
    pub proposals: Switch,
    client: State,
    server: State,
}

impl Default for ConnectionState {
    fn default() -> Self {
        ConnectionState {
            keep_alive: true,
            proposals: Switch::default(),
            client: State::Idle,
            server: State::Idle,
        }
    }
}

/// `EVENT_TRIGGERED_TRANSITIONS`. The server's `(Request, CLIENT)` entry is
/// `Kind::Request` under `Role::Server`, which only `process_event` fires.
fn transition(role: Role, state: State, kind: Kind, switch: Option<Proposal>) -> Option<State> {
    use Kind as K;
    use State as S;
    let to = match (role, state, kind, switch) {
        (Role::Client, S::Idle, K::Request, None) => S::SendBody,
        (_, S::Idle | S::Done | S::MustClose | S::Closed, K::ConnectionClosed, None) => S::Closed,
        (_, S::SendBody, K::Data, None) => S::SendBody,
        (_, S::SendBody, K::EndOfMessage, None) => S::Done,
        (Role::Server, S::Idle, K::Request, None) => S::SendResponse,
        (Role::Server, S::Idle | S::SendResponse, K::Response, None) => S::SendBody,
        (Role::Server, S::SendResponse, K::InformationalResponse, None) => S::SendResponse,
        (Role::Server, S::SendResponse, K::InformationalResponse, Some(Proposal::Upgrade))
        | (Role::Server, S::SendResponse, K::Response, Some(Proposal::Connect)) => {
            S::SwitchedProtocol
        }
        _ => return None,
    };
    Some(to)
}

impl ConnectionState {
    pub fn state(&self, role: Role) -> State {
        match role {
            Role::Client => self.client,
            Role::Server => self.server,
        }
    }

    fn set(&mut self, role: Role, state: State) {
        match role {
            Role::Client => self.client = state,
            Role::Server => self.server = state,
        }
    }

    fn pending(&self) -> bool {
        self.proposals.upgrade || self.proposals.connect
    }

    /// `process_error`.
    pub fn process_error(&mut self, role: Role) {
        self.set(role, State::Error);
        self.settle();
    }

    /// `process_keep_alive_disabled`.
    pub fn process_keep_alive_disabled(&mut self) {
        self.keep_alive = false;
        self.settle();
    }

    /// `process_client_switch_proposal`.
    pub fn process_client_switch_proposal(&mut self, proposal: Proposal) {
        match proposal {
            Proposal::Upgrade => self.proposals.upgrade = true,
            Proposal::Connect => self.proposals.connect = true,
        }
        self.settle();
    }

    /// `process_event`: a `Request` under the server or a switch event
    /// under the client is refused before anything moves (h11's asserts
    /// and the server's missing plain `Request` key); a server switch
    /// event needs its proposal; a `Response` without one clears the
    /// proposals; a client's `Request` moves the server too. A refused
    /// event leaves the states as the transitions before it left them.
    pub fn process_event(
        &mut self,
        role: Role,
        kind: Kind,
        switch: Option<Proposal>,
    ) -> Result<(), Misuse> {
        let misplaced = match role {
            Role::Client => switch.is_some(),
            Role::Server => kind == Kind::Request,
        };
        if misplaced {
            return Err(Misuse::Transition {
                role,
                state: self.state(role),
                kind,
            });
        }
        if let Some(proposal) = switch {
            let pending = match proposal {
                Proposal::Upgrade => self.proposals.upgrade,
                Proposal::Connect => self.proposals.connect,
            };
            if !pending {
                return Err(Misuse::NoProposal);
            }
        } else if kind == Kind::Response {
            self.proposals = Switch::default();
        }
        self.fire(role, kind, switch)?;
        if kind == Kind::Request {
            self.fire(Role::Server, Kind::Request, None)?;
        }
        self.settle();
        Ok(())
    }

    /// `_fire_event_triggered_transitions`.
    fn fire(&mut self, role: Role, kind: Kind, switch: Option<Proposal>) -> Result<(), Misuse> {
        let state = self.state(role);
        let to = transition(role, state, kind, switch).ok_or(Misuse::Transition {
            role,
            state,
            kind,
        })?;
        self.set(role, to);
        Ok(())
    }

    /// `_fire_state_triggered_transitions`, to a fixed point. A switch
    /// proposal takes DONE to MIGHT_SWITCH_PROTOCOL before keep-alive can
    /// take it to MUST_CLOSE.
    fn settle(&mut self) {
        use State as S;
        loop {
            let start = (self.client, self.server);
            if self.pending() && self.client == S::Done {
                self.client = S::MightSwitchProtocol;
            }
            if !self.pending() && self.client == S::MightSwitchProtocol {
                self.client = S::Done;
            }
            if !self.keep_alive {
                for role in [Role::Client, Role::Server] {
                    if self.state(role) == S::Done {
                        self.set(role, S::MustClose);
                    }
                }
            }
            match (self.client, self.server) {
                (S::MightSwitchProtocol, S::SwitchedProtocol) => self.client = S::SwitchedProtocol,
                (S::Closed | S::Error, S::Done) | (S::Closed, S::Idle) => {
                    self.server = S::MustClose
                }
                (S::Done | S::Idle, S::Closed) | (S::Done, S::Error) => self.client = S::MustClose,
                _ => {}
            }
            if (self.client, self.server) == start {
                return;
            }
        }
    }

    /// `start_next_cycle`: both roles DONE back to IDLE; any other pair is
    /// refused and left as it is.
    pub fn start_next_cycle(&mut self) -> Result<(), Misuse> {
        if (self.client, self.server) != (State::Done, State::Done) {
            return Err(Misuse::NotReusable);
        }
        self.client = State::Idle;
        self.server = State::Idle;
        Ok(())
    }
}
