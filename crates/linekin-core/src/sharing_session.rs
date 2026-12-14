//! Single-owner coordinator for one authenticated sharing channel and local network session.
//!
//! `main.rs` integration: declare `mod sharing_session;` and call
//! `sharing_session::SharingHandle::start(Config { ... })`; place the resulting
//! handle in Tauri managed state. Its synchronous methods serialize through the
//! owner thread. `stop()` waits; on rollback error the worker retains the session
//! and stays available for another `stop()` retry.

pub trait SessionTrace: Send + Sync {
    fn attempt_id(&self) -> &str;
    fn event(&self, stage: &str, outcome: &str, message: Option<&str>);
    fn failure(&self, stage: &str, message: &str, retryable: bool);
}

struct DefaultTrace(String);
impl SessionTrace for DefaultTrace {
    fn attempt_id(&self) -> &str {
        &self.0
    }
    fn event(&self, _stage: &str, _outcome: &str, _message: Option<&str>) {}
    fn failure(&self, _stage: &str, _message: &str, _retryable: bool) {}
}

use link_core::{
    pairing::{CertificatePin, PairingIdentity},
    sharing::{Action, Message, RequestId, Role, Sharing},
    sharing_transport::{SharingListener, SharingTransport},
    Connection, Mode,
};
use std::{
    io,
    net::{IpAddr, SocketAddr},
    sync::{mpsc, Arc, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub const SHARING_PORT: u16 = 42792;
const IO_TICK: Duration = Duration::from_millis(40);
// Allow the peer to finish the macOS authorization dialog (60 s) and DHCP (15 s).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionMode {
    Direct,
    LocalShares,
    PeerShares,
}

/// Local command token. Wire IDs are unique only within a single TLS connection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SessionRequestId {
    pub generation: u64,
    pub wire: RequestId,
}

fn new_generation() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .expect("sharing connection generation exhausted")
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Status {
    pub peer_info: Option<link_core::pairing::DeviceInfo>,
    pub listening: bool,
    pub connected: bool,
    pub disconnected: bool,
    pub reconnecting: bool,
    pub connection_attempts: u64,
    pub mode: SessionMode,
    pub request: Option<(SessionRequestId, Role)>,
    pub awaiting_approval: bool,
    pub restoring: bool,
    pub rollback_error: Option<String>,
    pub last_error: Option<String>,
    pub peer_pin: Option<String>,
    pub interface: Option<String>,
    pub attempt_id: Option<String>,
    pub last_connected_at: Option<u64>,
}
impl Default for Status {
    fn default() -> Self {
        Self {
            peer_info: None,
            listening: false,
            connected: false,
            disconnected: false,
            reconnecting: false,
            connection_attempts: 0,
            mode: SessionMode::Direct,
            request: None,
            awaiting_approval: false,
            restoring: false,
            rollback_error: None,
            last_error: None,
            peer_pin: None,
            interface: None,
            attempt_id: None,
            last_connected_at: None,
        }
    }
}

#[derive(Clone)]
pub struct Config {
    pub local_profile: Option<link_core::pairing::DeviceInfo>,
    /// Concrete USB link-local local address, including IPv6 interface scope.
    /// Port zero or 42792 is accepted; the listener always binds 42792.
    pub local: SocketAddr,
    pub expected_peer: IpAddr,
    /// `Some(address)` makes this endpoint the deterministic dialer; `None` makes it the listener.
    /// A dial target must be the expected peer's USB address at port 42792.
    pub connect_to: Option<SocketAddr>,
    pub interface: String,
    pub identity: Arc<PairingIdentity>,
    pub trusted_pin: CertificatePin,
    pub trace: Option<Arc<dyn SessionTrace>>,
}

#[derive(Debug)]
pub enum SessionError {
    Unsupported(&'static str),
    Invalid(String),
    Busy,
    Stopped,
    Io(io::Error),
    Worker(String),
}
impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported(s) => write!(f, "unsupported: {s}"),
            Self::Invalid(s) | Self::Worker(s) => f.write_str(s),
            Self::Busy => f.write_str("a sharing request or rollback is already in progress"),
            Self::Stopped => f.write_str("sharing session is stopped"),
            Self::Io(e) => e.fmt(f),
        }
    }
}
impl std::error::Error for SessionError {}
impl From<io::Error> for SessionError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

#[derive(Clone, Copy)]
enum StopReason {
    User,
    ReplacePeer,
}

enum Command {
    Request(Role, mpsc::SyncSender<Result<SessionRequestId, String>>),
    Approve(
        SessionRequestId,
        Role,
        bool,
        mpsc::SyncSender<Result<(), String>>,
    ),
    Cancel(SessionRequestId, mpsc::SyncSender<Result<(), String>>),
    Stop(StopReason, mpsc::SyncSender<Result<(), String>>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PeerDirection {
    Listener,
    Dialer(SocketAddr),
}

fn peer_direction(config: &Config) -> Result<PeerDirection, SessionError> {
    if config.local.port() != 0 && config.local.port() != SHARING_PORT {
        return Err(SessionError::Invalid(format!(
            "sharing listener port is fixed at {SHARING_PORT}"
        )));
    }
    let link_local = |ip: IpAddr| match ip {
        IpAddr::V4(ip) => ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_unicast_link_local(),
    };
    let test_loopback =
        cfg!(test) && config.local.ip().is_loopback() && config.expected_peer.is_loopback();
    if (!link_local(config.local.ip()) || !link_local(config.expected_peer)) && !test_loopback {
        return Err(SessionError::Invalid(
            "sharing endpoints must be USB link-local addresses".into(),
        ));
    }
    if config.local.is_ipv4() != config.expected_peer.is_ipv4() {
        return Err(SessionError::Invalid(
            "local and peer USB address families differ".into(),
        ));
    }
    if config.interface.is_empty() {
        return Err(SessionError::Invalid("USB interface is required".into()));
    }
    if let SocketAddr::V6(local) = config.local {
        if local.ip().is_unicast_link_local()
            && (local.scope_id() == 0
                || matches!(config.connect_to, Some(SocketAddr::V6(peer)) if peer.scope_id() != local.scope_id()))
        {
            return Err(SessionError::Invalid(
                "sharing endpoints must use the selected local USB interface index".into(),
            ));
        }
    }
    match config.connect_to {
        None => Ok(PeerDirection::Listener),
        Some(remote) if remote.ip() == config.expected_peer && remote.port() == SHARING_PORT => {
            Ok(PeerDirection::Dialer(remote))
        }
        Some(_) => Err(SessionError::Invalid(format!(
            "dial target must be the expected USB peer at port {SHARING_PORT}"
        ))),
    }
}

/// Cloneable synchronous command API. One worker exclusively owns protocol state,
/// TLS transport and the NetworkSession; callers can never execute them concurrently.
#[derive(Clone)]
pub struct SharingHandle {
    tx: mpsc::SyncSender<Command>,
    status: Arc<Mutex<Status>>,
    join: Arc<Mutex<Option<JoinHandle<()>>>>,
    supplier_availability: SupplierAvailability,
}
impl SharingHandle {
    pub fn start(config: Config) -> Result<Self, SessionError> {
        Self::start_with_platform(config, new_network, || {
            if cfg!(any(target_os = "linux", windows)) {
                Ok(())
            } else {
                Err("standalone network configuration requires Linux".into())
            }
        })
    }
    pub fn start_with_platform(
        config: Config,
        network_factory: NetworkFactory,
        supplier_availability: SupplierAvailability,
    ) -> Result<Self, SessionError> {
        #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
        return Err(SessionError::Unsupported(
            "unsupported direct session platform",
        ));
        #[cfg(any(target_os = "macos", target_os = "linux", windows))]
        {
            let direction = peer_direction(&config)?;
            let (tx, rx) = mpsc::sync_channel(32);
            let status = Arc::new(Mutex::new(Status::default()));
            let worker_status = status.clone();
            let join = thread::Builder::new()
                .name("linekin-sharing".into())
                .spawn(move || {
                    run_worker(
                        config,
                        direction,
                        rx,
                        worker_status,
                        network_factory,
                        supplier_availability,
                    )
                })?;
            Ok(Self {
                tx,
                status,
                join: Arc::new(Mutex::new(Some(join))),
                supplier_availability,
            })
        }
    }
    pub fn request(&self, role: Role) -> Result<SessionRequestId, SessionError> {
        if role == Role::Supplier {
            (self.supplier_availability)().map_err(SessionError::Worker)?;
        }
        self.call(|reply| Command::Request(role, reply))?
            .map_err(SessionError::Worker)
    }
    /// `role` must equal the role shown by `status().request`; both ID and role are checked.
    pub fn approve(
        &self,
        id: SessionRequestId,
        role: Role,
        approved: bool,
    ) -> Result<(), SessionError> {
        self.call(|reply| Command::Approve(id, role, approved, reply))?
            .map_err(SessionError::Worker)
    }
    pub fn cancel(&self, id: SessionRequestId) -> Result<(), SessionError> {
        self.call(|reply| Command::Cancel(id, reply))?
            .map_err(SessionError::Worker)
    }
    pub fn status(&self) -> Result<Status, SessionError> {
        let worker = self
            .join
            .lock()
            .map_err(|e| SessionError::Worker(e.to_string()))?;
        if worker.as_ref().is_none_or(|join| join.is_finished()) {
            return Err(SessionError::Stopped);
        }
        self.status
            .lock()
            .map(|s| s.clone())
            .map_err(|e| SessionError::Worker(e.to_string()))
    }
    /// A failed rollback is reported without dropping its NetworkSession; call stop again to retry.
    pub fn stop(&self) -> Result<(), SessionError> {
        self.stop_with_reason(StopReason::User)
    }
    pub fn stop_for_replacement(&self) -> Result<(), SessionError> {
        match self.status() {
            Ok(s)
                if s.restoring
                    || s.rollback_error.is_some()
                    || s.request.is_some()
                    || s.mode != SessionMode::Direct =>
            {
                Err(SessionError::Busy)
            }
            Ok(_) => self.stop_with_reason(StopReason::ReplacePeer),
            Err(SessionError::Stopped) => {
                if let Some(worker) = self
                    .join
                    .lock()
                    .map_err(|e| SessionError::Worker(e.to_string()))?
                    .take()
                {
                    worker
                        .join()
                        .map_err(|_| SessionError::Worker("sharing worker panicked".into()))?;
                }
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
    fn stop_with_reason(&self, reason: StopReason) -> Result<(), SessionError> {
        let result = self.call(|reply| Command::Stop(reason, reply))?;
        if result.is_ok() {
            if let Some(join) = self
                .join
                .lock()
                .map_err(|e| SessionError::Worker(e.to_string()))?
                .take()
            {
                join.join()
                    .map_err(|_| SessionError::Worker("sharing worker panicked".into()))?;
            }
        }
        result.map_err(SessionError::Worker)
    }
    fn call<T>(
        &self,
        make: impl FnOnce(mpsc::SyncSender<T>) -> Command,
    ) -> Result<T, SessionError> {
        if self
            .join
            .lock()
            .map_err(|e| SessionError::Worker(e.to_string()))?
            .is_none()
        {
            return Err(SessionError::Stopped);
        }
        let (tx, rx) = mpsc::sync_channel(1);
        self.tx.send(make(tx)).map_err(|_| SessionError::Stopped)?;
        rx.recv().map_err(|_| SessionError::Stopped)
    }
}

trait Transport {
    fn goodbye(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn send(&mut self, message: Message) -> io::Result<()>;
    fn receive(&mut self) -> io::Result<Option<Message>>;
    fn receive_direct(&mut self) -> io::Result<Option<Message>> {
        self.receive()
    }
}
impl Transport for SharingTransport {
    fn goodbye(&mut self) -> io::Result<()> {
        SharingTransport::goodbye(self, IO_TICK)
    }
    fn send(&mut self, message: Message) -> io::Result<()> {
        SharingTransport::send(self, message, IO_TICK)
    }
    fn receive(&mut self) -> io::Result<Option<Message>> {
        SharingTransport::receive(self, IO_TICK)
    }
    fn receive_direct(&mut self) -> io::Result<Option<Message>> {
        SharingTransport::receive_direct(self, IO_TICK)
    }
}

pub use platform_net::{LocalMode, NetworkOps, ROLLBACK_VERIFICATION_TIMED_OUT};
pub type NetworkFactory = fn(&str, LocalMode) -> Result<Box<dyn NetworkOps>, String>;
type SupplierAvailability = fn() -> Result<(), String>;

fn new_network(interface: &str, _mode: LocalMode) -> Result<Box<dyn NetworkOps>, String> {
    #[cfg(target_os = "linux")]
    return Ok(Box::new(platform_net::linux::LinuxNetwork::begin(
        interface,
    )?));
    #[cfg(windows)]
    return Ok(Box::new(platform_net::windows::WindowsNetwork::begin(
        interface,
    )?));
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = interface;
        Err("standalone network configuration requires Linux".into())
    }
}

struct RollbackRetryPolicy {
    explicit_retry_required: bool,
}
impl RollbackRetryPolicy {
    fn new() -> Self {
        Self {
            explicit_retry_required: false,
        }
    }
    fn should_attempt(&mut self, explicit_retry: bool) -> bool {
        if explicit_retry {
            self.explicit_retry_required = false;
            true
        } else {
            !self.explicit_retry_required
        }
    }
    fn record_failure(&mut self, error: &str) {
        if matches!(
            error,
            AUTHORIZATION_CANCELLED | AUTHORIZATION_TIMED_OUT | ROLLBACK_VERIFICATION_TIMED_OUT
        ) {
            self.explicit_retry_required = true;
        }
    }
}

const AUTHORIZATION_CANCELLED: &str = "已取消 USB 网络配置授权";
const AUTHORIZATION_TIMED_OUT: &str = "Timed out waiting for macOS administrator authorization";

// Enable with LINEKIN_SHARING_TRACE=1 before starting the GUI or headless process.
// Only protocol enums, request tokens, and fixed event labels belong in this stream.
fn trace(generation: u64, event: std::fmt::Arguments<'_>) {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ENABLED.get_or_init(|| {
        std::env::var_os("LINEKIN_SHARING_TRACE").as_deref() == Some(std::ffi::OsStr::new("1"))
    }) {
        use std::io::Write;
        let _ = writeln!(
            io::stderr().lock(),
            "linekin-sharing generation={generation} {event}"
        );
    }
}

struct Dispatcher<T: Transport> {
    generation: u64,
    machine: Sharing,
    network: Option<Box<dyn NetworkOps>>,
    network_factory: NetworkFactory,
    supplier_availability: SupplierAvailability,
    transport: T,
    interface: String,
    preparing_platform: Option<RequestId>,
    pending_rollback: Option<(RequestId, Role)>,
    rollback_retry_policy: RollbackRetryPolicy,
    status: Arc<Mutex<Status>>,
}
impl<T: Transport> Dispatcher<T> {
    fn handle(&mut self, actions: Vec<Action>, now: Instant) {
        let mut transport_failed = false;
        for action in actions {
            if transport_failed && !matches!(action, Action::Rollback(_, _)) {
                continue;
            }
            match action {
                Action::Send(message) => {
                    trace(self.generation, format_args!("send {message:?}"));
                    if let Err(e) = self.transport.send(message) {
                        trace(
                            self.generation,
                            format_args!("send_failed {message:?} kind={:?}", e.kind()),
                        );
                        self.set_error(e.to_string());
                        transport_failed = true;
                    }
                }
                Action::AskApproval(id, role) => {
                    trace(
                        self.generation,
                        format_args!("ask_approval id={id:?} role={role:?}"),
                    );
                    if role == Role::Supplier && (self.supplier_availability)().is_err() {
                        let reject = self.machine.approve(id, false, now);
                        self.handle(reject, now);
                        self.set_error("local supplier is unavailable".into());
                        continue;
                    }
                }
                Action::PrepareSupplier(id) => {
                    trace(self.generation, format_args!("PrepareSupplier id={id:?}"));
                    let result = self.prepare(LocalMode::Share);
                    if result.is_ok()
                        && self
                            .network
                            .as_ref()
                            .is_some_and(|n| n.platform_is_pending())
                    {
                        self.preparing_platform = Some(id);
                        continue;
                    }
                    let finished = Instant::now();
                    let next = self.machine.platform_result(id, result.is_ok(), finished);
                    self.handle(next, finished);
                    if let Err(e) = result {
                        self.set_error(e);
                    }
                }
                Action::StartDhcp(id) => {
                    trace(self.generation, format_args!("StartDhcp id={id:?}"));
                    let result = self.prepare(LocalMode::Receive);
                    if result.is_ok()
                        && self
                            .network
                            .as_ref()
                            .is_some_and(|n| n.platform_is_pending())
                    {
                        self.preparing_platform = Some(id);
                        continue;
                    }
                    // An interrupted authorization can leave the applied state uncertain.
                    if matches!(
                        result.as_ref().err().map(String::as_str),
                        Some(AUTHORIZATION_TIMED_OUT)
                    ) {
                        self.rollback_retry_policy
                            .record_failure(AUTHORIZATION_TIMED_OUT);
                        self.update(|s| s.rollback_error = Some(AUTHORIZATION_TIMED_OUT.into()));
                    }
                    let finished = Instant::now();
                    let next = self.machine.platform_result(id, result.is_ok(), finished);
                    self.handle(next, finished);
                    if let Err(e) = result {
                        self.set_error(e);
                    }
                }
                Action::Rollback(id, role) => {
                    self.preparing_platform = None;
                    self.pending_rollback = Some((id, role));
                    self.update(|s| {
                        s.restoring = true;
                        s.request = Some((self.scoped(id), role));
                        s.awaiting_approval = false;
                    });
                    self.retry_rollback();
                }
            }
        }
        if transport_failed {
            let followup = self.machine.disconnect();
            if !followup.is_empty() {
                self.handle(followup, now);
            }
        }
        self.refresh_status();
    }
    fn poll_platform(&mut self, now: Instant) {
        let Some(id) = self.preparing_platform else {
            return;
        };
        let Some(deadline) = self.machine.request_deadline(id) else {
            return;
        };
        if now >= deadline {
            let actions = self.machine.tick(now);
            self.handle(actions, now);
            return;
        }
        let result = self
            .network
            .as_mut()
            .expect("preparing supplier")
            .poll_platform(deadline);
        if matches!(result, Ok(false)) {
            return;
        }
        trace(
            self.generation,
            format_args!("platform_completed id={id:?} success={}", result.is_ok()),
        );
        self.preparing_platform = None;
        let finished = Instant::now();
        let actions = self.machine.platform_result(id, result.is_ok(), finished);
        self.handle(actions, finished);
        if let Err(error) = result {
            self.set_error(error);
        }
    }
    fn receive_message(&mut self, message: Message) {
        trace(self.generation, format_args!("receive {message:?}"));
        let now = Instant::now();
        let actions = self.machine.receive(message, now);
        self.handle(actions, now);
    }
    fn prepare(&mut self, mode: LocalMode) -> Result<(), String> {
        if self.network.is_none() {
            self.network = Some((self.network_factory)(&self.interface, mode)?);
        }
        self.network
            .as_mut()
            .expect("network session created")
            .apply(mode)
    }
    fn retry_rollback(&mut self) {
        self.retry_rollback_with_intent(false);
    }
    fn retry_rollback_explicit(&mut self) {
        self.retry_rollback_with_intent(true);
    }
    fn retry_rollback_with_intent(&mut self, explicit_retry: bool) {
        let Some((id, _role)) = self.pending_rollback else {
            return;
        };
        if !self.rollback_retry_policy.should_attempt(explicit_retry) {
            return;
        }
        self.update(|s| {
            s.restoring = true;
            s.rollback_error = None;
        });
        let result = self.network.as_mut().map_or(Ok(()), |n| n.rollback());
        match result {
            Ok(()) => {
                self.network = None; // only after successful restore
                self.machine.rollback_complete(id);
                self.pending_rollback = None;
                self.update(|s| {
                    s.restoring = false;
                    s.mode = SessionMode::Direct;
                    s.request = None;
                    s.awaiting_approval = false;
                    s.rollback_error = None;
                });
            }
            Err(e) => {
                self.rollback_retry_policy.record_failure(&e);
                self.update(|s| s.rollback_error = Some(e));
            }
        }
        self.refresh_status();
    }
    fn scoped(&self, wire: RequestId) -> SessionRequestId {
        SessionRequestId {
            generation: self.generation,
            wire,
        }
    }
    fn cancel(&mut self, id: SessionRequestId) -> Result<(), String> {
        if !self
            .machine
            .current_request()
            .is_some_and(|(wire, _, _)| self.scoped(wire) == id)
        {
            return Err("request id is not active".into());
        }
        if self.pending_rollback.is_some() {
            self.retry_rollback_explicit();
        } else {
            let actions = self.machine.cancel();
            self.handle(actions, Instant::now());
        }
        self.pending_rollback
            .map_or(Ok(()), |_| Err(current_rollback_error(&self.status)))
    }
    fn stop_session(&mut self, reason: StopReason) -> Result<(), String> {
        if matches!(reason, StopReason::ReplacePeer) && self.machine.current_request().is_some() {
            return Err(if self.pending_rollback.is_some() {
                current_rollback_error(&self.status)
            } else {
                "existing sharing request still owns the interface".into()
            });
        }
        if self.pending_rollback.is_some() {
            self.retry_rollback_with_intent(matches!(reason, StopReason::User));
        } else {
            let actions = self.machine.cancel();
            self.handle(actions, Instant::now());
        }
        self.pending_rollback
            .map_or(Ok(()), |_| Err(current_rollback_error(&self.status)))
    }
    fn publish(&mut self, actions: Vec<Action>, now: Instant) -> Result<(), String> {
        if let Some((id, Role::Receiver, _)) = self.machine.current_request() {
            if actions.iter().any(|action| matches!(action, Action::Send(Message::Request(wire, _) | Message::Accept(wire)) if *wire == id)) {
                match (self.network_factory)(&self.interface, LocalMode::Receive) {
                    Ok(network) => self.network = Some(network),
                    Err(error) => {
                        let abort = self.machine.cancel();
                        self.handle(abort, now);
                        self.set_error(error.clone());
                        return Err(error);
                    }
                }
                self.machine.receiver_baseline_saved(id);
                let expired = self.machine.tick(now.max(Instant::now()));
                if !expired.is_empty() {
                    self.handle(expired, now);
                    return Err("receiver request expired during baseline capture".into());
                }
            }
        }
        self.handle(actions, now);
        Ok(())
    }
    fn approve_at(
        &mut self,
        id: SessionRequestId,
        role: Role,
        approved: bool,
        now: Instant,
    ) -> Result<(), String> {
        if !self
            .machine
            .current_request()
            .is_some_and(|(wire, r, pending)| self.scoped(wire) == id && role == r && pending)
        {
            trace(
                self.generation,
                format_args!("approval_rejected id={id:?} role={role:?}"),
            );
            return Err("request id, role or approval state does not match".into());
        }
        let (actions, accepted) = self.machine.approve_checked(id.wire, approved, now);
        trace(
            self.generation,
            format_args!(
                "approval id={id:?} role={role:?} approved={approved} accepted={accepted}"
            ),
        );
        self.publish(actions, now)?;
        if accepted {
            Ok(())
        } else {
            Err("request approval expired".into())
        }
    }
    fn refresh_status(&self) {
        let mode = match self.machine.mode() {
            Mode::Direct => SessionMode::Direct,
            Mode::LocalShares => SessionMode::LocalShares,
            Mode::PeerShares => SessionMode::PeerShares,
        };
        let current = self.machine.current_request();
        self.update(|s| {
            let request = current.map(|(wire, role, _)| (self.scoped(wire), role));
            let pending = current.is_some_and(|(_, _, pending)| pending);
            if s.mode != mode || s.request != request || s.awaiting_approval != pending {
                trace(
                    self.generation,
                    format_args!(
                        "state {:?}->{mode:?} request={request:?} awaiting_approval={pending}",
                        s.mode
                    ),
                );
            }
            s.mode = mode;
            s.request = current.map(|(wire, role, _)| (self.scoped(wire), role));
            s.awaiting_approval = current.is_some_and(|(_, _, pending)| pending);
        });
    }
    fn set_error(&self, e: String) {
        trace(
            self.generation,
            format_args!("failure request={:?}", self.machine.current_request()),
        );
        self.update(|s| s.last_error = Some(e));
    }
    fn update(&self, f: impl FnOnce(&mut Status)) {
        if let Ok(mut s) = self.status.lock() {
            f(&mut s);
        }
    }
}

// TCP may stay established after unplug. Never reuse an IPv6 scope just
// because a replacement USB interface has the same name and address.
fn link_lost(interface: &str, local: SocketAddr) -> bool {
    match local {
        SocketAddr::V6(local) if local.ip().is_unicast_link_local() => {
            crate::interface_index(interface).ok() != Some(local.scope_id())
                || crate::interface_address(interface, Some(*local.ip()), Duration::ZERO).is_err()
        }
        _ => false,
    }
}

fn run_worker(
    config: Config,
    direction: PeerDirection,
    rx: mpsc::Receiver<Command>,
    status: Arc<Mutex<Status>>,
    network_factory: NetworkFactory,
    supplier_availability: SupplierAvailability,
) {
    let trace = config.trace.clone().unwrap_or_else(|| {
        Arc::new(DefaultTrace(format!(
            "{}-{}",
            std::process::id(),
            new_generation()
        )))
    });
    if let Ok(mut s) = status.lock() {
        s.interface = Some(config.interface.clone());
        s.peer_pin = Some(config.trusted_pin.to_string());
        s.attempt_id = Some(trace.attempt_id().to_owned());
    }
    let mut stop_requested = false;
    let mut reconnect_deadline: Option<Instant> = None;
    loop {
        if let Some(deadline) = reconnect_deadline {
            let link_changed = link_lost(&config.interface, config.local);
            if Instant::now() >= deadline || link_changed {
                if let Ok(mut s) = status.lock() {
                    s.reconnecting = false;
                    s.disconnected = true;
                    s.listening = false;
                }
                trace.event("disconnected", "stopped", None);
                while !idle_commands(&rx, &mut stop_requested) {
                    thread::sleep(IO_TICK);
                }
                break;
            }
        }
        let attempt_number = if let Ok(mut s) = status.lock() {
            s.listening = matches!(direction, PeerDirection::Listener);
            s.connection_attempts = s.connection_attempts.saturating_add(1);
            s.connection_attempts
        } else {
            0
        };
        if attempt_number == 1 {
            trace.event(
                "sharing_starting",
                "started",
                Some(match direction {
                    PeerDirection::Listener => "tls-listen",
                    PeerDirection::Dialer(_) => "tls-dial",
                }),
            );
        } else {
            trace.event("retrying", "retrying", Some("sharing_tls"));
        }
        let result = match direction {
            PeerDirection::Listener => {
                let mut local = config.local;
                local.set_port(SHARING_PORT);
                SharingListener::bind(local, config.expected_peer).and_then(|listener| {
                    // This timeout bounds both accept and TLS handshake. It is long enough
                    // for authentication and retried afterwards so stop remains bounded.
                    listener.accept_with_profile(
                        Duration::from_secs(5),
                        &config.identity,
                        config.trusted_pin,
                        config.local_profile.as_ref(),
                    )
                })
            }
            PeerDirection::Dialer(remote) => {
                let mut local = config.local;
                local.set_port(0);
                SharingTransport::connect_with_profile(
                    local,
                    remote,
                    Duration::from_secs(5),
                    &config.identity,
                    config.trusted_pin,
                    config.local_profile.as_ref(),
                )
            }
        };
        match result {
            Ok(transport) => {
                trace.event(
                    "sharing_connected",
                    "succeeded",
                    Some(&format!("tls_attempt={attempt_number}")),
                );
                let connected_at = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis()
                    .try_into()
                    .unwrap_or(u64::MAX);
                let side = transport.side();
                if let Ok(mut s) = status.lock() {
                    s.peer_info = transport.peer_info.clone();
                    s.connected = true;
                    s.disconnected = false;
                    s.reconnecting = false;
                    s.listening = false;
                    s.last_error = None;
                    s.last_connected_at = Some(connected_at);
                }
                let machine =
                    Sharing::new(&Connection::Paired(Mode::Direct), side, REQUEST_TIMEOUT)
                        .expect("valid direct sharing state");
                let mut d = Dispatcher {
                    generation: new_generation(),
                    machine,
                    network: None,
                    network_factory,
                    supplier_availability,
                    transport,
                    interface: config.interface.clone(),
                    preparing_platform: None,
                    pending_rollback: None,
                    rollback_retry_policy: RollbackRetryPolicy::new(),
                    status: status.clone(),
                };
                let stop = drive(
                    &rx,
                    &mut d,
                    &mut stop_requested,
                    trace.as_ref(),
                    config.local,
                );
                let actions = d.machine.disconnect();
                let has_rollback = actions.iter().any(|a| matches!(a, Action::Rollback(_, _)));
                d.handle(actions, Instant::now());
                if d.pending_rollback.is_none() && !has_rollback {
                    d.update(|s| {
                        s.request = None;
                        s.awaiting_approval = false;
                    });
                }
                if let Ok(mut s) = status.lock() {
                    // Keep the last authenticated peer profile while transport reconnects.
                    s.connected = false;
                }
                // Never drop the dispatcher/session after a failed rollback.
                while d.pending_rollback.is_some() {
                    d.retry_rollback();
                    if d.pending_rollback.is_none() {
                        break;
                    }
                    match rx.recv_timeout(Duration::from_secs(1)) {
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => {
                            stop_requested = true;
                            // No owner remains to issue a manual retry. Preserve the session
                            // while waiting, without spinning or re-prompting for authorization.
                            thread::sleep(Duration::from_secs(1));
                        }
                        Ok(command) => match command {
                            Command::Stop(reason, reply) => {
                                let result = d.stop_session(reason);
                                stop_requested = result.is_ok();
                                if stop_requested && matches!(reason, StopReason::User) {
                                    let _ = Transport::goodbye(&mut d.transport);
                                }
                                let _ = reply.send(result);
                            }
                            Command::Cancel(id, reply) => {
                                let _ = reply.send(d.cancel(id));
                            }
                            other => reject_during_rollback(other),
                        },
                    }
                }
                if (stop || stop_requested) && d.pending_rollback.is_none() {
                    break;
                }
                let peer_ended = status.lock().map(|s| s.disconnected).unwrap_or(true);
                if peer_ended {
                    trace.event("disconnected", "stopped", None);
                    while !idle_commands(&rx, &mut stop_requested) {
                        thread::sleep(IO_TICK);
                    }
                    break;
                }
                reconnect_deadline = Some(Instant::now() + Duration::from_secs(15));
                if let Ok(mut s) = status.lock() {
                    s.reconnecting = true;
                    s.last_error = None;
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                trace.failure(
                    "failed",
                    &format!("sharing_tls timeout attempt={attempt_number}: {e}"),
                    true,
                );
                if let Ok(mut s) = status.lock() {
                    s.last_error = Some(e.to_string());
                }
                if idle_commands(&rx, &mut stop_requested) {
                    break;
                }
            }
            Err(e) => {
                trace.failure(
                    "failed",
                    &format!("sharing_tls attempt={attempt_number}: {e}"),
                    true,
                );
                if let Ok(mut s) = status.lock() {
                    s.last_error = Some(e.to_string());
                }
                if idle_commands(&rx, &mut stop_requested) {
                    break;
                }
                thread::sleep(IO_TICK);
            }
        }
        if stop_requested {
            break;
        }
    }
    if let Ok(mut s) = status.lock() {
        s.listening = false;
        s.connected = false;
        s.mode = SessionMode::Direct;
        s.request = None;
        s.awaiting_approval = false;
        s.rollback_error = None;
    }
}

fn drive<T: Transport>(
    rx: &mpsc::Receiver<Command>,
    d: &mut Dispatcher<T>,
    stop: &mut bool,
    connection_trace: &dyn SessionTrace,
    local: SocketAddr,
) -> bool {
    let mut next_check = Instant::now();
    let mut missed = false;
    loop {
        if Instant::now() >= next_check {
            let lost = link_lost(&d.interface, local);
            if lost && missed {
                // Publish before rollback, which can itself block on platform work.
                d.update(|s| {
                    s.connected = false;
                    s.disconnected = true;
                    s.reconnecting = false;
                });
                connection_trace.failure("failed", "USB link lost", true);
                return false;
            }
            missed = lost;
            next_check = Instant::now() + Duration::from_millis(if lost { 250 } else { 1000 });
        }
        let command = match rx.recv_timeout(IO_TICK) {
            Ok(command) => Some(command),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                *stop = true;
                let actions = d.machine.cancel();
                d.handle(actions, Instant::now());
                if d.pending_rollback.is_none() {
                    return true;
                }
                return false; // disconnected cleanup owns the retained rollback
            }
        };
        if let Some(command) = command {
            match command {
                Command::Request(role, reply) => {
                    let actions = d.machine.request(role, Instant::now());
                    trace(
                        d.generation,
                        format_args!("request_admission role={role:?} actions={actions:?}"),
                    );
                    let request = actions.iter().find_map(|a| match a {
                        Action::Send(Message::Request(id, role)) => Some((*id, *role)),
                        _ => None,
                    });
                    let id = request.map(|r| d.scoped(r.0));
                    let result = d.publish(actions, Instant::now()).and_then(|_| {
                        id.ok_or_else(|| "sharing request is not available".to_string())
                    });
                    let _ = reply.send(result);
                }
                Command::Approve(id, role, yes, reply) => {
                    let _ = reply.send(d.approve_at(id, role, yes, Instant::now()));
                }
                Command::Cancel(id, reply) => {
                    let _ = reply.send(d.cancel(id));
                }
                Command::Stop(reason, reply) => {
                    *stop = true;
                    let result = d.stop_session(reason);
                    let success = result.is_ok();
                    let _ = reply.send(result);
                    if success {
                        if matches!(reason, StopReason::User) {
                            let _ = Transport::goodbye(&mut d.transport);
                        }
                        return true;
                    }
                    *stop = false;
                }
            }
        }
        let idle = d.status.lock().is_ok_and(|s| {
            s.mode == SessionMode::Direct
                && s.request.is_none()
                && !s.restoring
                && s.rollback_error.is_none()
        });
        let received = if idle {
            d.transport.receive_direct()
        } else {
            d.transport.receive()
        };
        match received {
            Ok(Some(message)) => d.receive_message(message),
            Ok(None) => {}
            Err(e) => {
                connection_trace.failure(
                    "failed",
                    &format!("sharing_transport_disconnected: {e}"),
                    true,
                );
                d.update(|s| s.connected = false);
                let peer_ended = link_core::sharing_transport::peer_ended(&e);
                if peer_ended {
                    d.update(|s| {
                        s.disconnected = true;
                        s.last_error = None;
                    });
                } else {
                    d.set_error(e.to_string());
                }
                let actions = d.machine.disconnect();
                d.handle(actions, Instant::now());
                return false;
            }
        }
        let timed_out = d.machine.tick(Instant::now());
        if !timed_out.is_empty() {
            let rollback = timed_out
                .iter()
                .any(|a| matches!(a, Action::Rollback(_, _)));
            d.handle(timed_out, Instant::now());
            if !rollback && d.pending_rollback.is_none() {
                d.update(|s| {
                    s.request = None;
                    s.awaiting_approval = false;
                });
            }
        }
        d.poll_platform(Instant::now());
        if d.pending_rollback.is_some() {
            d.retry_rollback();
        }
        if *stop && d.pending_rollback.is_none() {
            return true;
        }
    }
}

fn current_rollback_error(status: &Arc<Mutex<Status>>) -> String {
    status
        .lock()
        .ok()
        .and_then(|s| s.rollback_error.clone())
        .unwrap_or_else(|| "rollback remains pending".into())
}
fn reject_during_rollback(command: Command) {
    match command {
        Command::Request(_, r) => {
            let _ = r.send(Err("sharing session is rolling back".into()));
        }
        Command::Approve(_, _, _, r) => {
            let _ = r.send(Err("sharing session is rolling back".into()));
        }
        Command::Cancel(_, r) => {
            let _ = r.send(Err("sharing session is rolling back".into()));
        }
        Command::Stop(_, r) => {
            let _ = r.send(Err("rollback remains pending".into()));
        }
    }
}
fn idle_commands(rx: &mpsc::Receiver<Command>, stop: &mut bool) -> bool {
    loop {
        match rx.try_recv() {
            Ok(Command::Stop(_, r)) => {
                *stop = true;
                let _ = r.send(Ok(()));
                return true;
            }
            Ok(Command::Request(_, r)) => {
                let _ = r.send(Err("no authenticated peer is connected".into()));
            }
            Ok(Command::Approve(_, _, _, r)) => {
                let _ = r.send(Err("no authenticated peer is connected".into()));
            }
            Ok(Command::Cancel(_, r)) => {
                let _ = r.send(Err("no authenticated peer is connected".into()));
            }
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => {
                *stop = true;
                return true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use link_core::sharing::Side;
    struct FakeTransport {
        sent: Vec<Message>,
        fail_send: bool,
        incoming: std::collections::VecDeque<Message>,
    }
    impl Transport for FakeTransport {
        fn send(&mut self, m: Message) -> io::Result<()> {
            if self.fail_send {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "injected send failure",
                ));
            }
            self.sent.push(m);
            Ok(())
        }
        fn receive(&mut self) -> io::Result<Option<Message>> {
            Ok(self.incoming.pop_front())
        }
    }
    struct FakeNetwork {
        events: Arc<Mutex<Vec<&'static str>>>,
        fail_rollback: Arc<std::sync::atomic::AtomicBool>,
    }
    impl NetworkOps for FakeNetwork {
        fn apply(&mut self, m: LocalMode) -> Result<(), String> {
            self.events.lock().unwrap().push(match m {
                LocalMode::Share => "share",
                LocalMode::Receive => "receive",
            });
            Ok(())
        }
        fn rollback(&mut self) -> Result<(), String> {
            self.events.lock().unwrap().push("rollback");
            if self.fail_rollback.load(std::sync::atomic::Ordering::SeqCst) {
                Err("rollback injected failure".into())
            } else {
                Ok(())
            }
        }
    }
    fn driver() -> Dispatcher<FakeTransport> {
        let status = Arc::new(Mutex::new(Status::default()));
        status.lock().unwrap().connected = true;
        Dispatcher {
            generation: new_generation(),
            machine: Sharing::new(
                &Connection::Paired(Mode::Direct),
                Side::Dialer,
                REQUEST_TIMEOUT,
            )
            .unwrap(),
            network: None,
            supplier_availability: || Ok(()),
            network_factory: |_, _| {
                Ok(Box::new(FakeNetwork {
                    events: Default::default(),
                    fail_rollback: Default::default(),
                }))
            },
            transport: FakeTransport {
                sent: Vec::new(),
                fail_send: false,
                incoming: std::collections::VecDeque::new(),
            },
            interface: "test-usb".into(),
            preparing_platform: None,
            pending_rollback: None,
            rollback_retry_policy: RollbackRetryPolicy::new(),
            status,
        }
    }
    #[test]
    fn vanished_usb_scope_ends_connected_session_without_waiting_for_tcp() {
        let (_tx, rx) = mpsc::channel();
        let mut d = driver();
        let local = "[fe80::1%4294967295]:42792".parse().unwrap();
        assert!(!link_lost("test-usb", "[::1]:42792".parse().unwrap()));
        let mut stop = false;
        assert!(!drive(
            &rx,
            &mut d,
            &mut stop,
            &DefaultTrace("test".into()),
            local
        ));
        let status = d.status.lock().unwrap();
        assert!(status.disconnected && !status.connected && !status.reconnecting);
    }

    fn pending_receiver(d: &mut Dispatcher<FakeTransport>, now: Instant) -> SessionRequestId {
        let wire = RequestId {
            origin: Side::Listener,
            sequence: 1,
        };
        let actions = d
            .machine
            .receive(Message::Request(wire, Role::Supplier), now);
        d.handle(actions, now);
        let token = d.scoped(wire);
        assert_eq!(
            d.status.lock().unwrap().request,
            Some((token, Role::Receiver))
        );
        token
    }

    #[test]
    fn reconnect_rejects_old_approval_even_when_wire_id_and_role_repeat() {
        let now = Instant::now();
        let mut old = driver();
        let stale = pending_receiver(&mut old, now);
        let actions = old.machine.disconnect();
        old.handle(actions, now);

        let mut d = driver();
        let current = pending_receiver(&mut d, now);
        assert_eq!(stale.wire, current.wire);
        assert_ne!(stale.generation, current.generation);
        for approved in [true, false] {
            assert!(d.approve_at(stale, Role::Receiver, approved, now).is_err());
        }
        assert!(d.cancel(stale).is_err());
        assert!(d.transport.sent.is_empty());
        assert!(d.status.lock().unwrap().awaiting_approval);
        d.approve_at(current, Role::Receiver, true, now).unwrap();
        assert_eq!(d.transport.sent, [Message::Accept(current.wire)]);
    }

    #[test]
    fn approval_at_deadline_expires_but_immediately_before_is_accepted() {
        let now = Instant::now();
        let deadline = now + REQUEST_TIMEOUT;
        let mut early = driver();
        let token = pending_receiver(&mut early, now);
        early
            .approve_at(
                token,
                Role::Receiver,
                true,
                deadline - Duration::from_nanos(1),
            )
            .unwrap();
        assert_eq!(early.transport.sent, [Message::Accept(token.wire)]);

        let mut d = driver();
        let token = pending_receiver(&mut d, now);
        assert_eq!(
            d.approve_at(token, Role::Receiver, true, deadline)
                .unwrap_err(),
            "request approval expired"
        );
        assert_eq!(d.transport.sent, [Message::Abort(token.wire)]);
        assert!(d.network.is_none());
        let status = d.status.lock().unwrap();
        assert_eq!(status.mode, SessionMode::Direct);
        assert_eq!(status.request, None);
        assert!(!status.awaiting_approval);
    }

    #[test]
    fn unrelated_abort_does_not_clear_incoming_approval() {
        let mut d = driver();
        let remote_id = RequestId {
            origin: Side::Listener,
            sequence: 41,
        };
        d.receive_message(Message::Request(remote_id, Role::Supplier));
        assert_eq!(
            d.status.lock().unwrap().request,
            Some((d.scoped(remote_id), Role::Receiver))
        );
        assert!(d.status.lock().unwrap().awaiting_approval);

        let unrelated = RequestId {
            origin: Side::Listener,
            sequence: 42,
        };
        d.receive_message(Message::Abort(unrelated));

        assert_eq!(
            d.status.lock().unwrap().request,
            Some((d.scoped(remote_id), Role::Receiver))
        );
        assert!(d.status.lock().unwrap().awaiting_approval);
    }

    #[test]
    fn rejects_remote_supplier_role_when_platform_reports_unavailable() {
        let mut d = driver();
        d.supplier_availability = || Err("supplier unavailable".into());
        let remote_id = RequestId {
            origin: Side::Listener,
            sequence: 90,
        };
        d.receive_message(Message::Request(remote_id, Role::Receiver));
        assert!(d.network.is_none());
        assert!(!d.status.lock().unwrap().awaiting_approval);
        assert!(d.transport.sent.contains(&Message::Abort(remote_id)));
    }

    #[test]
    fn send_failure_stops_action_batch_before_network_change() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let mut d = driver();
        let actions = d.machine.request(Role::Supplier, Instant::now());
        let id = match actions.as_slice() {
            [Action::Send(Message::Request(id, _))] => *id,
            _ => panic!(),
        };
        d.network = Some(Box::new(FakeNetwork {
            events: events.clone(),
            fail_rollback: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }));
        d.transport.fail_send = true;

        d.handle(
            vec![
                Action::Send(Message::SupplierReady(id)),
                Action::PrepareSupplier(id),
            ],
            Instant::now(),
        );

        assert!(events.lock().unwrap().is_empty());
        assert_eq!(d.machine.mode(), Mode::Direct);
        assert!(d.network.is_some());
        assert!(d
            .status
            .lock()
            .unwrap()
            .last_error
            .as_deref()
            .unwrap()
            .contains("injected send failure"));
    }

    #[test]
    fn pending_supplier_yields_to_stop_peer_abort_disconnect_and_deadline() {
        struct Waiting(Arc<Mutex<Vec<&'static str>>>);
        impl NetworkOps for Waiting {
            fn apply(&mut self, _: LocalMode) -> Result<(), String> {
                self.0.lock().unwrap().push("prepare");
                Ok(())
            }
            fn platform_is_pending(&self) -> bool {
                true
            }
            fn poll_platform(&mut self, _: Instant) -> Result<bool, String> {
                self.0.lock().unwrap().push("poll");
                Ok(false)
            }
            fn rollback(&mut self) -> Result<(), String> {
                self.0.lock().unwrap().push("rollback");
                Ok(())
            }
        }
        for event in ["stop", "abort", "disconnect", "deadline"] {
            let now = Instant::now();
            let calls = Arc::new(Mutex::new(Vec::new()));
            let mut d = driver();
            let actions = d.machine.request(Role::Supplier, now);
            let [Action::Send(Message::Request(id, _))] = actions.as_slice() else {
                panic!()
            };
            let id = *id;
            d.network = Some(Box::new(Waiting(calls.clone())));
            d.receive_message(Message::Accept(id));
            assert_eq!(d.preparing_platform, Some(id));
            d.poll_platform(now);
            match event {
                "stop" => d.stop_session(StopReason::User).unwrap(),
                "abort" => d.receive_message(Message::Abort(id)),
                "disconnect" => {
                    let actions = d.machine.disconnect();
                    d.handle(actions, now);
                }
                _ => d.poll_platform(now + REQUEST_TIMEOUT),
            }
            d.poll_platform(now + REQUEST_TIMEOUT);
            assert_eq!(
                calls.lock().unwrap().as_slice(),
                ["prepare", "poll", "rollback"]
            );
            assert!(d.preparing_platform.is_none() && d.network.is_none());
            assert!(!d.transport.sent.contains(&Message::SupplierReady(id)));
        }
    }

    #[test]
    fn receiver_publishes_only_after_baseline_capture_and_can_cancel_pending_dhcp() {
        struct Waiting;
        impl NetworkOps for Waiting {
            fn apply(&mut self, mode: LocalMode) -> Result<(), String> {
                assert_eq!(mode, LocalMode::Receive);
                Ok(())
            }
            fn platform_is_pending(&self) -> bool {
                true
            }
            fn poll_platform(&mut self, _: Instant) -> Result<bool, String> {
                Ok(false)
            }
            fn rollback(&mut self) -> Result<(), String> {
                Ok(())
            }
        }
        for incoming in [true, false] {
            for fail_snapshot in [true, false] {
                for timeout in [true, false] {
                    let now = Instant::now();
                    let mut d = driver();
                    d.network_factory = if fail_snapshot {
                        |_, _| Err("baseline unavailable".into())
                    } else {
                        |_, _| Ok(Box::new(Waiting))
                    };
                    let (id, published) = if incoming {
                        let token = pending_receiver(&mut d, now);
                        (token.wire, d.approve_at(token, Role::Receiver, true, now))
                    } else {
                        let actions = d.machine.request(Role::Receiver, now);
                        let id = d.machine.current_request().unwrap().0;
                        (id, d.publish(actions, now))
                    };
                    if fail_snapshot {
                        assert!(published.is_err());
                        assert!(!d
                            .transport
                            .sent
                            .iter()
                            .any(|m| matches!(m, Message::Accept(_) | Message::Request(_, _))));
                        continue;
                    }
                    published.unwrap();
                    assert!(d.network.is_some());
                    if !incoming {
                        d.receive_message(Message::Accept(id));
                    }
                    d.receive_message(Message::SupplierReady(id));
                    assert_eq!(d.preparing_platform, Some(id));
                    if timeout {
                        d.poll_platform(now + REQUEST_TIMEOUT);
                    } else {
                        d.receive_message(Message::Abort(id));
                    }
                    assert!(d.network.is_none() && d.preparing_platform.is_none());
                    assert!(!d.transport.sent.contains(&Message::ReceiverReady(id)));
                }
            }
        }
    }

    #[test]
    fn supplier_protocol_and_network_actions_keep_order() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let mut d = driver();
        let actions = d.machine.request(Role::Supplier, Instant::now());
        let id = match actions.as_slice() {
            [Action::Send(Message::Request(id, Role::Supplier))] => *id,
            x => panic!("{x:?}"),
        };
        d.refresh_status();
        d.network = Some(Box::new(FakeNetwork {
            events: events.clone(),
            fail_rollback: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }));
        let actions = d.machine.receive(Message::Accept(id), Instant::now());
        assert_eq!(actions, [Action::PrepareSupplier(id)]);
        d.handle(actions, Instant::now());
        assert_eq!(events.lock().unwrap().as_slice(), ["share"]);
        assert_eq!(d.transport.sent, [Message::SupplierReady(id)]);
        let actions = d
            .machine
            .receive(Message::ReceiverReady(id), Instant::now());
        d.handle(actions, Instant::now());
        assert_eq!(d.machine.mode(), Mode::LocalShares);
    }
    #[test]
    fn rollback_authorization_cancellation_requires_an_explicit_retry() {
        const CANCELLED: &str = AUTHORIZATION_CANCELLED;

        struct CancelTwice(Arc<std::sync::atomic::AtomicUsize>);
        impl NetworkOps for CancelTwice {
            fn apply(&mut self, _: LocalMode) -> Result<(), String> {
                Ok(())
            }
            fn rollback(&mut self) -> Result<(), String> {
                if self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < 2 {
                    Err(CANCELLED.into())
                } else {
                    Ok(())
                }
            }
        }
        let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut d = driver();
        let now = Instant::now();
        let actions = d.machine.request(Role::Receiver, now);
        let id = match actions.as_slice() {
            [Action::Send(Message::Request(id, _))] => *id,
            _ => panic!(),
        };
        d.network = Some(Box::new(CancelTwice(attempts.clone())));
        d.receive_message(Message::Accept(id));
        d.receive_message(Message::SupplierReady(id));
        assert_eq!(d.machine.mode(), Mode::PeerShares);
        let token = d.scoped(id);
        assert_eq!(d.cancel(token).unwrap_err(), CANCELLED);
        let actions = d.machine.disconnect();
        d.handle(actions, now);
        for expected in [1, 2] {
            assert_eq!(
                d.stop_session(StopReason::ReplacePeer).unwrap_err(),
                CANCELLED
            );
            d.retry_rollback(); // periodic connected and disconnected worker paths
            d.retry_rollback();
            assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), expected);
            assert!(d.network.is_some());
            assert_eq!(d.pending_rollback, Some((id, Role::Receiver)));
            assert_eq!(current_rollback_error(&d.status), CANCELLED);
            if expected == 1 {
                assert_eq!(d.cancel(token).unwrap_err(), CANCELLED);
            }
        }
        d.stop_session(StopReason::User).unwrap(); // explicit Stop after a second refusal
        assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 3);
        assert!(d.network.is_none() && d.pending_rollback.is_none());
        assert!(d.status.lock().unwrap().rollback_error.is_none());
    }

    #[test]
    fn receiver_auth_timeout_during_apply_or_rollback_requires_user_retry() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct TimedOut {
            during_apply: bool,
            error: &'static str,
            restores: Arc<AtomicUsize>,
        }
        impl NetworkOps for TimedOut {
            fn apply(&mut self, _: LocalMode) -> Result<(), String> {
                if self.during_apply {
                    Err(self.error.into())
                } else {
                    Ok(())
                }
            }
            fn rollback(&mut self) -> Result<(), String> {
                let first = self.restores.fetch_add(1, Ordering::SeqCst) == 0;
                if first && !self.during_apply {
                    Err(self.error.into())
                } else {
                    Ok(())
                }
            }
        }
        for (during_apply, error) in [
            (true, AUTHORIZATION_TIMED_OUT),
            (false, AUTHORIZATION_TIMED_OUT),
            (false, ROLLBACK_VERIFICATION_TIMED_OUT),
        ] {
            let mut d = driver();
            let now = Instant::now();
            let token = pending_receiver(&mut d, now);
            d.approve_at(token, Role::Receiver, true, now).unwrap();
            let restores = Arc::new(AtomicUsize::new(0));
            d.network = Some(Box::new(TimedOut {
                during_apply,
                error,
                restores: restores.clone(),
            }));
            d.receive_message(Message::SupplierReady(token.wire));
            let actions = d.machine.disconnect();
            d.handle(actions, now);
            for _ in 0..3 {
                d.retry_rollback();
                assert_eq!(d.stop_session(StopReason::ReplacePeer).unwrap_err(), error);
                assert!(d.network.is_some());
            }
            assert_eq!(restores.load(Ordering::SeqCst), usize::from(!during_apply));
            d.stop_session(StopReason::User).unwrap();
            assert_eq!(
                restores.load(Ordering::SeqCst),
                usize::from(!during_apply) + 1
            );
            assert!(d.network.is_none());
            assert!(d.status.lock().unwrap().rollback_error.is_none());
        }
    }

    #[test]
    fn cancellation_publishes_restoring_before_slow_rollback_and_retains_failed_request() {
        struct Slow {
            entered: mpsc::Sender<()>,
            release: mpsc::Receiver<Result<(), String>>,
        }
        impl NetworkOps for Slow {
            fn apply(&mut self, _: LocalMode) -> Result<(), String> {
                Ok(())
            }
            fn rollback(&mut self) -> Result<(), String> {
                self.entered.send(()).unwrap();
                self.release.recv_timeout(Duration::from_secs(2)).unwrap()
            }
        }
        for local in [true, false] {
            let (entered, observe) = mpsc::channel();
            let (release, wait) = mpsc::channel();
            let mut d = driver();
            let status = d.status.clone();
            let now = Instant::now();
            let actions = d.machine.request(Role::Receiver, now);
            let id = d.machine.current_request().unwrap().0;
            d.handle(actions, now);
            d.receive_message(Message::Accept(id));
            d.network = Some(Box::new(Slow {
                entered,
                release: wait,
            }));
            d.receive_message(Message::SupplierReady(id));
            assert_eq!(status.lock().unwrap().mode, SessionMode::PeerShares);
            let token = d.scoped(id);
            thread::scope(|scope| {
                scope.spawn(move || {
                    for attempt in 0..2 {
                        observe.recv_timeout(Duration::from_secs(2)).unwrap();
                        let snapshot = status.lock().unwrap().clone();
                        assert!(snapshot.restoring);
                        assert_eq!(snapshot.request, Some((token, Role::Receiver)));
                        if snapshot.rollback_error.is_some() {
                            panic!("retry retained obsolete error");
                        }
                        if attempt == 0 {
                            release.send(Err("injected failure".into())).unwrap();
                        } else {
                            release.send(Ok(())).unwrap();
                        }
                    }
                });
                if local {
                    assert!(d.cancel(token).is_err());
                } else {
                    d.receive_message(Message::Abort(id));
                }
                {
                    let failed = d.status.lock().unwrap();
                    assert!(failed.restoring);
                    assert_eq!(failed.rollback_error.as_deref(), Some("injected failure"));
                }
                d.cancel(token).unwrap();
                let done = d.status.lock().unwrap();
                assert!(!done.restoring);
                assert_eq!(done.mode, SessionMode::Direct);
                assert!(done.request.is_none());
            });
        }
    }

    #[test]
    fn rollback_resource_is_retained_until_retry_succeeds() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let mut d = driver();
        let actions = d.machine.request(Role::Supplier, Instant::now());
        let id = match actions.as_slice() {
            [Action::Send(Message::Request(id, _))] => *id,
            _ => panic!(),
        };
        let fail_rollback = Arc::new(std::sync::atomic::AtomicBool::new(true));
        d.network = Some(Box::new(FakeNetwork {
            events: events.clone(),
            fail_rollback: fail_rollback.clone(),
        }));
        let actions = d.machine.receive(Message::Accept(id), Instant::now());
        d.handle(actions, Instant::now());
        d.transport.fail_send = true;
        let token = d.scoped(id);
        assert_eq!(d.cancel(token).unwrap_err(), "rollback injected failure");
        assert_eq!(
            d.status.lock().unwrap().request,
            Some((token, Role::Supplier))
        );
        assert!(d.network.is_some());
        assert!(d.pending_rollback.is_some());
        assert_eq!(
            d.status.lock().unwrap().rollback_error.as_deref(),
            Some("rollback injected failure")
        );
        fail_rollback.store(false, std::sync::atomic::Ordering::SeqCst);
        d.retry_rollback();
        assert!(d.network.is_none());
        assert!(d.pending_rollback.is_none());
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn dialer_retries_failed_connections_until_stopped() {
        let identity = Arc::new(PairingIdentity::generate().unwrap());
        let target = SocketAddr::new(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), SHARING_PORT);
        let handle = SharingHandle::start(Config {
            local_profile: None,
            local: SocketAddr::from(([127, 0, 0, 1], 0)),
            expected_peer: IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            connect_to: Some(target),
            interface: "test-interface".into(),
            trusted_pin: identity.pin(),
            trace: None,
            identity,
        })
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if handle.status().unwrap().connection_attempts >= 2 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "dialer did not retry a failed connection"
            );
            thread::sleep(Duration::from_millis(10));
        }
        assert!(handle.status().unwrap().last_error.is_some());
        handle.stop().unwrap();
    }

    static LOOPBACK_TEST_PORT: Mutex<()> = Mutex::new(());

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[test]
    fn listener_reports_disconnect_until_explicit_reconnect() {
        let _port = LOOPBACK_TEST_PORT.lock().unwrap();
        let server = Arc::new(PairingIdentity::generate().unwrap());
        let client = Arc::new(PairingIdentity::generate().unwrap());
        let local = SocketAddr::from(([127, 0, 0, 1], 0));
        let config = |identity, trusted_pin, connect_to| Config {
            local_profile: Some(link_core::pairing::DeviceInfo {
                name: "USB host".into(),
                platform: "linux".into(),
                details: Some(serde_json::json!({"usbIpv4": "169.254.1.2"})),
            }),
            local,
            expected_peer: local.ip(),
            connect_to,
            interface: "test-interface".into(),
            identity,
            trusted_pin,
            trace: None,
        };
        let listener = SharingHandle::start(config(server.clone(), client.pin(), None)).unwrap();
        let mut dialer_config = config(
            client,
            server.pin(),
            Some(SocketAddr::new(local.ip(), SHARING_PORT)),
        );
        let wait = |handle: &SharingHandle| {
            let until = Instant::now() + Duration::from_secs(8);
            while !handle.status().unwrap().connected {
                assert!(Instant::now() < until, "sharing TLS did not reconnect");
                thread::sleep(Duration::from_millis(10));
            }
        };
        let dialer = SharingHandle::start(dialer_config.clone()).unwrap();
        wait(&dialer);
        wait(&listener);
        let attempts = listener.status().unwrap().connection_attempts;
        dialer.stop().unwrap();
        let disconnected_by = Instant::now() + Duration::from_secs(5);
        loop {
            let status = listener.status().unwrap();
            if !status.connected {
                assert!(
                    status.peer_info.is_some(),
                    "last authenticated peer profile must survive transport disconnect"
                );
                break;
            }
            assert!(
                Instant::now() < disconnected_by,
                "listener did not observe transport disconnect"
            );
            thread::sleep(Duration::from_millis(10));
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while !listener.status().unwrap().disconnected {
            assert!(
                Instant::now() < deadline,
                "listener did not report disconnect"
            );
            thread::sleep(Duration::from_millis(10));
        }
        thread::sleep(Duration::from_millis(300));
        assert_eq!(listener.status().unwrap().connection_attempts, attempts);
        listener.stop_for_replacement().unwrap();
        let listener =
            SharingHandle::start(config(server.clone(), dialer_config.identity.pin(), None))
                .unwrap();
        dialer_config.local_profile.as_mut().unwrap().details =
            Some(serde_json::json!({"usbIpv4": "169.254.1.3"}));
        let replacement = SharingHandle::start(dialer_config.clone()).unwrap();
        wait(&replacement);
        wait(&listener);
        assert_eq!(
            listener
                .status()
                .unwrap()
                .peer_info
                .unwrap()
                .details
                .unwrap()["usbIpv4"],
            "169.254.1.3"
        );
        replacement.stop_for_replacement().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !listener.status().unwrap().reconnecting {
            assert!(
                Instant::now() < deadline,
                "listener did not start bounded reconnect"
            );
            thread::sleep(Duration::from_millis(10));
        }
        let replacement = SharingHandle::start(dialer_config).unwrap();
        wait(&replacement);
        wait(&listener);
        assert!(!listener.status().unwrap().disconnected);
        replacement.stop().unwrap();
        listener.stop().unwrap();
    }

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[test]
    fn concurrent_commands_are_serialized_by_the_owner_thread() {
        let _port = LOOPBACK_TEST_PORT.lock().unwrap();
        let identity = Arc::new(PairingIdentity::generate().unwrap());
        let handle = SharingHandle::start(Config {
            local_profile: None,
            local: SocketAddr::from(([127, 0, 0, 1], 0)),
            expected_peer: IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            connect_to: None,
            interface: "test-interface".into(),
            trusted_pin: identity.pin(),
            trace: None,
            identity,
        })
        .unwrap();
        let mut callers = Vec::new();
        for index in 0..12 {
            let handle = handle.clone();
            callers.push(std::thread::spawn(move || {
                if index % 2 == 0 {
                    for _ in 0..4 {
                        assert!(handle.status().is_ok());
                    }
                } else {
                    assert!(handle.request(Role::Supplier).is_err());
                }
            }));
        }
        for caller in callers {
            caller.join().unwrap();
        }
        handle.stop().unwrap();
        assert!(matches!(handle.status(), Err(SessionError::Stopped)));
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    #[test]
    fn non_linux_non_macos_platform_reports_sharing_unsupported() {
        let identity = Arc::new(PairingIdentity::generate().unwrap());
        let config = Config {
            local_profile: None,
            local: SocketAddr::from(([127, 0, 0, 1], SHARING_PORT)),
            expected_peer: IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            connect_to: None,
            interface: "lo".into(),
            trusted_pin: identity.pin(),
            trace: None,
            identity,
        };
        assert!(matches!(
            SharingHandle::start(config),
            Err(SessionError::Unsupported(_))
        ));
    }

    #[test]
    fn explicit_connect_target_selects_dialer_and_only_listener_config_selects_listener() {
        let identity = Arc::new(PairingIdentity::generate().unwrap());
        let peer: IpAddr = "169.254.2.2".parse().unwrap();
        let mut config = Config {
            local_profile: None,
            local: SocketAddr::new("169.254.2.1".parse().unwrap(), 0),
            expected_peer: peer,
            connect_to: None,
            interface: "usb-test".into(),
            trusted_pin: identity.pin(),
            trace: None,
            identity,
        };
        assert_eq!(peer_direction(&config).unwrap(), PeerDirection::Listener);
        let target = SocketAddr::new(peer, SHARING_PORT);
        config.connect_to = Some(target);
        assert_eq!(
            peer_direction(&config).unwrap(),
            PeerDirection::Dialer(target)
        );
        config.connect_to = Some(SocketAddr::new(
            "169.254.2.3".parse().unwrap(),
            SHARING_PORT,
        ));
        assert!(matches!(
            peer_direction(&config),
            Err(SessionError::Invalid(_))
        ));
        config.connect_to = Some(SocketAddr::new(peer, SHARING_PORT - 1));
        assert!(matches!(
            peer_direction(&config),
            Err(SessionError::Invalid(_))
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn mismatched_listener_port_rejected_before_thread_start() {
        let identity = Arc::new(PairingIdentity::generate().unwrap());
        let config = Config {
            local_profile: None,
            local: SocketAddr::from(([127, 0, 0, 1], 1234)),
            expected_peer: IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            connect_to: None,
            interface: "lo".into(),
            trusted_pin: identity.pin(),
            trace: None,
            identity,
        };
        assert!(matches!(
            SharingHandle::start(config),
            Err(SessionError::Invalid(_))
        ));
    }
}
