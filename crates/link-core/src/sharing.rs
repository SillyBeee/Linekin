//! Sharing negotiation for one authenticated, ordered connection.
//!
//! The driver routes messages only over that connection, feeds in monotonic time,
//! and executes actions in order. On transport failure it calls `disconnect`.
//! Platform operations and rollback must be serialized per request: rollback
//! cancels or waits for any in-flight work before restoring Direct mode.

use std::time::{Duration, Instant};

use crate::{Connection, Mode};


/// Opposite endpoints of the authenticated connection (e.g. TLS client/server).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Side {
    Dialer,
    Listener,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RequestId {
    pub origin: Side,
    pub sequence: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Role {
    Supplier,
    Receiver,
}

impl Role {
    fn opposite(self) -> Self {
        match self {
            Self::Supplier => Self::Receiver,
            Self::Receiver => Self::Supplier,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Message {
    Request(RequestId, Role),
    Accept(RequestId),
    SupplierReady(RequestId),
    ReceiverReady(RequestId),
    Abort(RequestId),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Send(Message),
    AskApproval(RequestId, Role),
    PrepareSupplier(RequestId),
    StartDhcp(RequestId),
    Rollback(RequestId, Role),
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Phase {
    AwaitApproval,
    AwaitAccept,
    PreparingSupplier,
    AwaitSupplier,
    StartingDhcp,
    AwaitReceiver,
    Active,
    RollingBack,
}

struct Attempt {
    id: RequestId,
    role: Role,
    phase: Phase,
    deadline: Instant,
    platform_started: bool,
}

/// A fresh machine must be used for each authenticated connection.
pub struct Sharing {
    side: Side,
    timeout: Duration,
    connected: bool,
    local_sequence: u64,
    remote_sequence: u64,
    attempt: Option<Attempt>,
}

impl Sharing {
    pub fn new(connection: &Connection, side: Side, timeout: Duration) -> Option<Self> {
        if !matches!(connection, Connection::Paired(Mode::Direct)) || timeout.is_zero() {
            return None;
        }
        Some(Self {
            side,
            timeout,
            connected: true,
            local_sequence: 0,
            remote_sequence: 0,
            attempt: None,
        })
    }

    /// The committed sharing mode. Pending and rollback states have no committed
    /// sharing mode, and `Rollback` must complete before starting another attempt.
    pub fn mode(&self) -> Mode {
        match &self.attempt {
            Some(attempt) if attempt.phase == Phase::Active => match attempt.role {
                Role::Supplier => Mode::LocalShares,
                Role::Receiver => Mode::PeerShares,
            },
            _ => Mode::Direct,
        }
    }

    /// Deadline of this connection's pending request; never extended by platform work.
    pub fn request_deadline(&self, id: RequestId) -> Option<Instant> {
        self.attempt.as_ref().filter(|a| a.id == id).map(|a| a.deadline)
    }

    /// Called after capturing the baseline, before the peer can start serving DHCP.
    pub fn receiver_baseline_saved(&mut self, id: RequestId) {
        if let Some(a) = self.attempt.as_mut().filter(|a| a.id == id && a.role == Role::Receiver) {
            a.platform_started = true;
        }
    }

    pub fn current_request(&self) -> Option<(RequestId, Role, bool)> {
        self.attempt.as_ref().map(|a| (a.id, a.role, a.phase == Phase::AwaitApproval))
    }

    pub fn request(&mut self, role: Role, now: Instant) -> Vec<Action> {
        let actions = self.tick(now);
        if !actions.is_empty() || !self.connected || self.attempt.is_some() {
            return actions;
        }
        let Some(deadline) = now.checked_add(self.timeout) else {
            return actions;
        };
        let Some(sequence) = self.local_sequence.checked_add(1) else {
            return actions;
        };
        self.local_sequence = sequence;
        let id = RequestId {
            origin: self.side,
            sequence,
        };
        self.attempt = Some(Attempt {
            id,
            role,
            phase: Phase::AwaitAccept,
            deadline,
            platform_started: false,
        });
        vec![Action::Send(Message::Request(id, role))]
    }

    pub fn receive(&mut self, message: Message, now: Instant) -> Vec<Action> {
        let mut actions = self.tick(now);
        if !self.connected {
            return actions;
        }
        if let Message::Request(id, peer_role) = message {
            if id.origin == self.side || id.sequence <= self.remote_sequence {
                return actions;
            }
            self.remote_sequence = id.sequence;
            if let Some(deadline) = now.checked_add(self.timeout) {
                if self.attempt.is_none() && actions.is_empty() {
                    let role = peer_role.opposite();
                    self.attempt = Some(Attempt {
                        id,
                        role,
                        phase: Phase::AwaitApproval,
                        deadline,
                        platform_started: false,
                    });
                    actions.push(Action::AskApproval(id, role));
                    return actions;
                }
            }
            actions.push(Action::Send(Message::Abort(id)));
            return actions;
        }
        let Some(attempt) = self.attempt.as_mut() else {
            return actions;
        };
        match message {
            Message::Accept(id) if id == attempt.id && attempt.phase == Phase::AwaitAccept => {
                actions.extend(Self::begin(attempt));
            }
            Message::SupplierReady(id)
                if id == attempt.id && attempt.phase == Phase::AwaitSupplier =>
            {
                attempt.phase = Phase::StartingDhcp;
                attempt.platform_started = true;
                actions.push(Action::StartDhcp(id));
            }
            Message::ReceiverReady(id)
                if id == attempt.id && attempt.phase == Phase::AwaitReceiver =>
            {
                attempt.phase = Phase::Active;
            }
            Message::Abort(id) if id == attempt.id => actions.extend(self.abort(false)),
            _ => {}
        }
        actions
    }

    pub fn approve(&mut self, id: RequestId, approved: bool, now: Instant) -> Vec<Action> {
        self.approve_checked(id, approved, now).0
    }

    /// Returns `(actions, accepted)`. `accepted` is false when the ID is stale,
    /// the attempt is not awaiting approval, or its deadline has expired.
    pub fn approve_checked(
        &mut self,
        id: RequestId,
        approved: bool,
        now: Instant,
    ) -> (Vec<Action>, bool) {
        let mut actions = self.tick(now);
        let Some(attempt) = self.attempt.as_mut() else {
            return (actions, false);
        };
        if attempt.id != id || attempt.phase != Phase::AwaitApproval {
            return (actions, false);
        }
        if approved {
            actions.push(Action::Send(Message::Accept(id)));
            actions.extend(Self::begin(attempt));
        } else {
            actions.extend(self.abort(true));
        }
        (actions, true)
    }

    fn begin(attempt: &mut Attempt) -> Option<Action> {
        match attempt.role {
            Role::Supplier => {
                attempt.phase = Phase::PreparingSupplier;
                attempt.platform_started = true;
                Some(Action::PrepareSupplier(attempt.id))
            }
            Role::Receiver => {
                attempt.phase = Phase::AwaitSupplier;
                None
            }
        }
    }

    /// Report completion of `PrepareSupplier` or `StartDhcp`. For the supplier,
    /// success means the DHCP service and required network setup are ready.
    pub fn platform_result(&mut self, id: RequestId, succeeded: bool, now: Instant) -> Vec<Action> {
        let mut actions = self.tick(now);
        let Some(attempt) = self.attempt.as_mut() else {
            return actions;
        };
        if attempt.id != id
            || !matches!(
                attempt.phase,
                Phase::PreparingSupplier | Phase::StartingDhcp
            )
        {
            return actions;
        }
        if !succeeded {
            actions.extend(self.abort(true));
            return actions;
        }
        let message = if attempt.phase == Phase::PreparingSupplier {
            attempt.phase = Phase::AwaitReceiver;
            Message::SupplierReady(id)
        } else {
            attempt.phase = Phase::Active;
            Message::ReceiverReady(id)
        };
        actions.push(Action::Send(message));
        actions
    }

    /// Call only after rollback has finished restoring the local network.
    pub fn rollback_complete(&mut self, id: RequestId) {
        if self
            .attempt
            .as_ref()
            .is_some_and(|attempt| attempt.id == id && attempt.phase == Phase::RollingBack)
        {
            self.attempt = None;
        }
    }

    pub fn cancel(&mut self) -> Vec<Action> {
        self.abort(self.connected)
    }

    pub fn disconnect(&mut self) -> Vec<Action> {
        self.connected = false;
        self.abort(false)
    }

    pub fn tick(&mut self, now: Instant) -> Vec<Action> {
        if self.attempt.as_ref().is_some_and(|attempt| {
            !matches!(attempt.phase, Phase::Active | Phase::RollingBack) && now >= attempt.deadline
        }) {
            return self.abort(true);
        }
        Vec::new()
    }

    fn abort(&mut self, notify: bool) -> Vec<Action> {
        let Some(attempt) = self.attempt.as_mut() else {
            return Vec::new();
        };
        if attempt.phase == Phase::RollingBack {
            return Vec::new();
        }
        let mut actions = Vec::new();
        if notify {
            actions.push(Action::Send(Message::Abort(attempt.id)));
        }
        if attempt.platform_started {
            attempt.phase = Phase::RollingBack;
            actions.push(Action::Rollback(attempt.id, attempt.role));
        } else {
            self.attempt = None;
        }
        actions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TIMEOUT: Duration = Duration::from_secs(5);

    fn machine(side: Side) -> Sharing {
        Sharing::new(&Connection::Paired(Mode::Direct), side, TIMEOUT).unwrap()
    }

    fn outgoing(actions: Vec<Action>) -> (RequestId, Message) {
        let [Action::Send(message @ Message::Request(id, _))] = actions.as_slice() else {
            panic!("expected request, got {actions:?}");
        };
        (*id, *message)
    }

    #[test]
    fn requires_paired_connection() {
        assert!(Sharing::new(&Connection::Disconnected, Side::Dialer, TIMEOUT).is_none());
        assert!(Sharing::new(&Connection::Pairing, Side::Dialer, TIMEOUT).is_none());
    }

    #[test]
    fn both_request_directions_wait_for_supplier_and_handle_duplicates() {
        let now = Instant::now();
        for requested_role in [Role::Supplier, Role::Receiver] {
            let mut dialer = machine(Side::Dialer);
            let mut listener = machine(Side::Listener);
            let (id, request) = outgoing(dialer.request(requested_role, now));
            assert_eq!(
                listener.receive(request, now),
                [Action::AskApproval(id, requested_role.opposite())]
            );
            assert!(listener.receive(request, now).is_empty());
            let approval = listener.approve(id, true, now);
            assert!(listener.approve(id, true, now).is_empty());
            let acceptance = dialer.receive(Message::Accept(id), now);
            assert!(dialer.receive(Message::Accept(id), now).is_empty());
            let (supplier, receiver) = match requested_role {
                Role::Supplier => {
                    assert_eq!(approval, [Action::Send(Message::Accept(id))]);
                    assert_eq!(acceptance, [Action::PrepareSupplier(id)]);
                    (&mut dialer, &mut listener)
                }
                Role::Receiver => {
                    assert_eq!(
                        approval,
                        [
                            Action::Send(Message::Accept(id)),
                            Action::PrepareSupplier(id)
                        ]
                    );
                    assert!(acceptance.is_empty());
                    (&mut listener, &mut dialer)
                }
            };
            assert_eq!(supplier.mode(), Mode::Direct);
            assert_eq!(receiver.mode(), Mode::Direct);
            let supplier_ready = Message::SupplierReady(id);
            assert_eq!(
                supplier.platform_result(id, true, now),
                [Action::Send(supplier_ready)]
            );
            assert!(supplier.platform_result(id, true, now).is_empty());
            assert_eq!(
                receiver.receive(supplier_ready, now),
                [Action::StartDhcp(id)]
            );
            assert!(receiver.receive(supplier_ready, now).is_empty());
            let receiver_ready = Message::ReceiverReady(id);
            assert_eq!(
                receiver.platform_result(id, true, now),
                [Action::Send(receiver_ready)]
            );
            assert!(supplier.receive(receiver_ready, now).is_empty());
            assert!(supplier.receive(receiver_ready, now).is_empty());
            assert_eq!(supplier.mode(), Mode::LocalShares);
            assert_eq!(receiver.mode(), Mode::PeerShares);
            assert_eq!(
                supplier.disconnect(),
                [Action::Rollback(id, Role::Supplier)]
            );
            assert_eq!(
                receiver.disconnect(),
                [Action::Rollback(id, Role::Receiver)]
            );
            assert!(receiver.disconnect().is_empty());
            assert_eq!(supplier.mode(), Mode::Direct);
            assert_eq!(receiver.mode(), Mode::Direct);
        }
    }

    #[test]
    fn rejection_and_collision_discard_attempts_without_platform_changes() {
        let now = Instant::now();
        let mut dialer = machine(Side::Dialer);
        let mut listener = machine(Side::Listener);
        let (id, request) = outgoing(dialer.request(Role::Supplier, now));
        assert!(dialer.receive(Message::SupplierReady(id), now).is_empty());
        listener.receive(request, now);
        assert_eq!(
            listener.approve(id, false, now),
            [Action::Send(Message::Abort(id))]
        );
        assert!(dialer.receive(Message::Abort(id), now).is_empty());
        assert!(listener.receive(request, now).is_empty());
        let (dialer_id, dialer_request) = outgoing(dialer.request(Role::Supplier, now));
        let (listener_id, listener_request) = outgoing(listener.request(Role::Supplier, now));
        assert_eq!(
            listener.receive(dialer_request, now),
            [Action::Send(Message::Abort(dialer_id))]
        );
        assert_eq!(
            dialer.receive(listener_request, now),
            [Action::Send(Message::Abort(listener_id))]
        );
        assert!(dialer.receive(Message::Abort(dialer_id), now).is_empty());
        assert!(listener
            .receive(Message::Abort(listener_id), now)
            .is_empty());
        assert!(!dialer.request(Role::Receiver, now).is_empty());
    }

    #[test]
    fn timeout_and_dhcp_failure_rollback_once_and_block_replacement() {
        let now = Instant::now();
        for times_out in [true, false] {
            let mut supplier = machine(Side::Dialer);
            let mut receiver = machine(Side::Listener);
            let (id, request) = outgoing(supplier.request(Role::Supplier, now));
            receiver.receive(request, now);
            receiver.approve(id, true, now);
            supplier.receive(Message::Accept(id), now);
            supplier.platform_result(id, true, now);
            receiver.receive(Message::SupplierReady(id), now);
            let event_time = if times_out { now + TIMEOUT } else { now };
            let actions = receiver.platform_result(id, times_out, event_time);
            assert_eq!(
                actions,
                [
                    Action::Send(Message::Abort(id)),
                    Action::Rollback(id, Role::Receiver)
                ]
            );
            assert_eq!(
                supplier.receive(Message::Abort(id), now),
                [Action::Rollback(id, Role::Supplier)]
            );
            assert!(supplier.receive(Message::Abort(id), now).is_empty());
            assert!(receiver.request(Role::Supplier, now + TIMEOUT).is_empty());
            receiver.rollback_complete(id);
            assert!(!receiver.request(Role::Supplier, now + TIMEOUT).is_empty());
        }
    }
}
