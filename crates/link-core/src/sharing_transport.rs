//! Authenticated sharing channel. Supply concrete USB-interface socket addresses
//! and the peer pin from the trusted pairing record. For IPv6 link-local peers,
//! include the local USB interface scope on both addresses.

use std::{
    io::{self, Read, Write},
    net::{IpAddr, SocketAddr},
    time::{Duration, Instant},
};

use crate::{
    pairing::{self, CertificatePin, DeadlineStream, DeviceInfo, PairingIdentity, PairingListener},
    pairing_tls,
    sharing::{Message, RequestId, Role, Side},
};

const PROTOCOL: &[u8] = b"linekin-sharing/2";
const PROFILE_PROTOCOL: &[u8] = b"linekin-sharing/3";
fn protocols(profile: Option<&DeviceInfo>) -> &'static [&'static [u8]] {
    if profile.is_some() {
        &[PROFILE_PROTOCOL, PROTOCOL]
    } else {
        &[PROTOCOL]
    }
}
const FRAME_SIZE: usize = 10;
const HEARTBEAT: [u8; FRAME_SIZE] = [0xfe; FRAME_SIZE];
const GOODBYE: [u8; FRAME_SIZE] = [0xfd; FRAME_SIZE];

#[derive(Debug)]
struct PeerEnded;
impl std::fmt::Display for PeerEnded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("peer ended the session")
    }
}
impl std::error::Error for PeerEnded {}

pub fn peer_ended(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|cause| cause.is::<PeerEnded>())
}

const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(5);
// The peer's worker may be occupied applying network configuration or waiting for authorization.
const PEER_SILENCE_LIMIT: Duration = Duration::from_secs(150);
const AUTHENTICATED: u8 = 0xa5;

pub struct SharingListener(PairingListener);

impl SharingListener {
    pub fn bind(local: SocketAddr, expected_peer: IpAddr) -> io::Result<Self> {
        PairingListener::bind(local, expected_peer).map(Self)
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.0.local_addr()
    }

    pub fn accept(
        self,
        timeout: Duration,
        identity: &PairingIdentity,
        trusted_pin: CertificatePin,
    ) -> io::Result<SharingTransport> {
        self.accept_with_profile(timeout, identity, trusted_pin, None)
    }

    pub fn accept_with_profile(
        self,
        timeout: Duration,
        identity: &PairingIdentity,
        trusted_pin: CertificatePin,
        profile: Option<&DeviceInfo>,
    ) -> io::Result<SharingTransport> {
        let deadline = pairing::deadline(timeout)?;
        let config = pairing_tls::server_config(identity, Some(trusted_pin), protocols(profile))?;
        let (socket, peer) = self.0.accept_scoped(deadline)?;
        let mut socket = DeadlineStream::new(socket, deadline)?;
        let mut tls = rustls::Connection::Server(
            rustls::ServerConnection::new(config).map_err(io::Error::other)?,
        );
        handshake(&mut tls, &mut socket, identity, trusted_pin)?;
        with_stream(&mut tls, &mut socket, |stream| {
            stream.write_all(&[AUTHENTICATED])?;
            stream.flush()
        })?;
        let peer_info = exchange_profile(&mut tls, &mut socket, profile)?;
        Ok(SharingTransport {
            peer_info,
            tls,
            socket,
            peer,
            side: Side::Listener,
            closed: false,
            last_sent: Instant::now(),
            last_received: Instant::now(),
        })
    }
}

pub struct SharingTransport {
    pub peer_info: Option<DeviceInfo>,
    tls: rustls::Connection,
    socket: DeadlineStream,
    peer: SocketAddr,
    side: Side,
    closed: bool,
    last_sent: Instant,
    last_received: Instant,
}

impl SharingTransport {
    pub fn connect(
        local: SocketAddr,
        remote: SocketAddr,
        timeout: Duration,
        identity: &PairingIdentity,
        trusted_pin: CertificatePin,
    ) -> io::Result<Self> {
        Self::connect_with_profile(local, remote, timeout, identity, trusted_pin, None)
    }

    pub fn connect_with_profile(
        local: SocketAddr,
        remote: SocketAddr,
        timeout: Duration,
        identity: &PairingIdentity,
        trusted_pin: CertificatePin,
        profile: Option<&DeviceInfo>,
    ) -> io::Result<Self> {
        let deadline = pairing::deadline(timeout)?;
        pairing::validate_endpoints(local, remote)?;
        let config = pairing_tls::client_config(identity, Some(trusted_pin), protocols(profile))?;
        let socket = pairing::scoped_socket(local)?;
        socket.connect_timeout(&remote.into(), pairing::remaining(deadline)?)?;
        let mut socket = DeadlineStream::new(socket.into(), deadline)?;
        let name = rustls::pki_types::ServerName::IpAddress(remote.ip().into());
        let mut tls = rustls::Connection::Client(
            rustls::ClientConnection::new(config, name).map_err(io::Error::other)?,
        );
        handshake(&mut tls, &mut socket, identity, trusted_pin)?;
        // TLS clients can finish locally before the server checks the client
        // certificate. Wait for its authenticated application acknowledgement.
        let mut acknowledgement = [0];
        with_stream(&mut tls, &mut socket, |stream| {
            stream.read_exact(&mut acknowledgement)
        })?;
        if acknowledgement != [AUTHENTICATED] {
            return Err(invalid_frame());
        }
        let peer_info = exchange_profile(&mut tls, &mut socket, profile)?;
        Ok(Self {
            peer_info,
            tls,
            socket,
            peer: remote,
            side: Side::Dialer,
            closed: false,
            last_sent: Instant::now(),
            last_received: Instant::now(),
        })
    }

    pub fn peer_addr(&self) -> SocketAddr {
        self.peer
    }

    pub fn side(&self) -> Side {
        self.side
    }

    /// A transport I/O error terminates the channel.
    pub fn send(&mut self, message: Message, timeout: Duration) -> io::Result<()> {
        self.write_frame(&encode(message)?, timeout)
    }

    /// Tell a compatible peer that the user deliberately ended the session.
    pub fn goodbye(&mut self, timeout: Duration) -> io::Result<()> {
        self.write_frame(&GOODBYE, timeout)
    }

    fn write_frame(&mut self, frame: &[u8; FRAME_SIZE], timeout: Duration) -> io::Result<()> {
        self.set_timeout(timeout)?;
        let result = with_stream(&mut self.tls, &mut self.socket, |stream| {
            stream.write_all(frame)?;
            stream.flush()
        });
        if result.is_err() {
            self.close();
        }
        if result.is_ok() {
            self.last_sent = Instant::now();
        }
        result
    }

    /// Returns `Ok(None)` if no frame bytes were available before the deadline.
    /// EOF, a partial frame that times out, and malformed input close the channel.
    pub fn receive(&mut self, timeout: Duration) -> io::Result<Option<Message>> {
        self.receive_with_limit(timeout, PEER_SILENCE_LIMIT)
    }

    /// Idle direct sessions have no pending platform authorization to wait for.
    pub fn receive_direct(&mut self, timeout: Duration) -> io::Result<Option<Message>> {
        self.receive_with_limit(timeout, HEARTBEAT_INTERVAL * 3)
    }

    fn receive_with_limit(
        &mut self,
        timeout: Duration,
        limit: Duration,
    ) -> io::Result<Option<Message>> {
        self.set_timeout(timeout)?;
        if self.last_sent.elapsed() >= HEARTBEAT_INTERVAL {
            self.write_frame(&HEARTBEAT, timeout)?;
        }
        let result = match with_stream(&mut self.tls, &mut self.socket, read_frame) {
            Ok(Some(frame)) => {
                self.last_received = Instant::now();
                if frame == HEARTBEAT {
                    Ok(None)
                } else if frame == GOODBYE {
                    Err(io::Error::new(io::ErrorKind::ConnectionAborted, PeerEnded))
                } else {
                    decode(frame).map(Some)
                }
            }
            Ok(None) if self.last_received.elapsed() >= limit => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "sharing peer heartbeat expired",
            )),
            Ok(None) => Ok(None),
            Err(error) => Err(error),
        };
        if result.is_err() {
            self.close();
        }
        result
    }

    fn set_timeout(&mut self, timeout: Duration) -> io::Result<()> {
        if self.closed {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "sharing channel closed",
            ));
        }
        self.socket.set_deadline(pairing::deadline(timeout)?);
        Ok(())
    }

    fn close(&mut self) {
        self.closed = true;
        self.socket.shutdown();
    }
}

trait ReadWrite: Read + Write {}
impl<T: Read + Write> ReadWrite for T {}

fn with_stream<T>(
    tls: &mut rustls::Connection,
    socket: &mut DeadlineStream,
    operation: impl FnOnce(&mut dyn ReadWrite) -> io::Result<T>,
) -> io::Result<T> {
    match tls {
        rustls::Connection::Client(conn) => operation(&mut rustls::Stream::new(conn, socket)),
        rustls::Connection::Server(conn) => operation(&mut rustls::Stream::new(conn, socket)),
    }
}

fn read_frame(stream: &mut dyn ReadWrite) -> io::Result<Option<[u8; FRAME_SIZE]>> {
    let mut frame = [0; FRAME_SIZE];
    loop {
        match stream.read(&mut frame[..1]) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "sharing peer disconnected",
                ))
            }
            Ok(_) => break,
            Err(err) if err.kind() == io::ErrorKind::TimedOut => return Ok(None),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    stream.read_exact(&mut frame[1..])?;
    Ok(Some(frame))
}

fn handshake(
    tls: &mut rustls::Connection,
    socket: &mut DeadlineStream,
    identity: &PairingIdentity,
    trusted_pin: CertificatePin,
) -> io::Result<()> {
    while tls.is_handshaking() {
        tls.complete_io(socket)?;
    }
    if !matches!(tls.alpn_protocol(), Some(PROTOCOL) | Some(PROFILE_PROTOCOL)) {
        return Err(invalid_frame());
    }
    pairing::check_pin(tls.peer_certificates(), Some(trusted_pin), identity.pin())?;
    Ok(())
}

fn exchange_profile(
    tls: &mut rustls::Connection,
    socket: &mut DeadlineStream,
    local: Option<&DeviceInfo>,
) -> io::Result<Option<DeviceInfo>> {
    if tls.alpn_protocol() != Some(PROFILE_PROTOCOL) {
        return Ok(None);
    }
    let local = local.ok_or_else(invalid_frame)?;
    let dialer = matches!(tls, rustls::Connection::Client(_));
    with_stream(tls, socket, |mut stream| {
        if dialer {
            pairing::write_info(&mut stream, local, true)?;
            stream.flush()?;
        }
        let peer = pairing::read_info(&mut stream, true)?;
        if !dialer {
            pairing::write_info(&mut stream, local, true)?;
            stream.flush()?;
        }
        Ok(Some(peer))
    })
}

fn encode(message: Message) -> io::Result<[u8; FRAME_SIZE]> {
    let (tag, id) = match message {
        Message::Request(id, Role::Supplier) => (1, id),
        Message::Request(id, Role::Receiver) => (2, id),
        Message::Accept(id) => (3, id),
        Message::SupplierReady(id) => (4, id),
        Message::ReceiverReady(id) => (5, id),
        Message::Abort(id) => (6, id),
    };
    if id.sequence == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid sharing request sequence",
        ));
    }
    let mut frame = [0; FRAME_SIZE];
    frame[0] = tag;
    frame[1] = match id.origin {
        Side::Dialer => 0,
        Side::Listener => 1,
    };
    frame[2..].copy_from_slice(&id.sequence.to_be_bytes());
    Ok(frame)
}

fn decode([tag, origin, sequence @ ..]: [u8; FRAME_SIZE]) -> io::Result<Message> {
    let origin = match origin {
        0 => Side::Dialer,
        1 => Side::Listener,
        _ => return Err(invalid_frame()),
    };
    let sequence = u64::from_be_bytes(sequence);
    if sequence == 0 {
        return Err(invalid_frame());
    }
    let id = RequestId { origin, sequence };
    match tag {
        1 => Ok(Message::Request(id, Role::Supplier)),
        2 => Ok(Message::Request(id, Role::Receiver)),
        3 => Ok(Message::Accept(id)),
        4 => Ok(Message::SupplierReady(id)),
        5 => Ok(Message::ReceiverReady(id)),
        6 => Ok(Message::Abort(id)),
        _ => Err(invalid_frame()),
    }
}

fn invalid_frame() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid sharing frame")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{net::TcpStream, thread};

    const LOCAL: SocketAddr = SocketAddr::new(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 0);
    const TIMEOUT: Duration = Duration::from_secs(2);
    const SHORT: Duration = Duration::from_millis(50);
    const ID: RequestId = RequestId {
        origin: Side::Dialer,
        sequence: 1,
    };

    fn identity() -> PairingIdentity {
        let generated = PairingIdentity::generate().unwrap();
        PairingIdentity::from_der(
            generated.certificate_der().into(),
            generated.private_key_der().into(),
        )
        .unwrap()
    }

    fn channels() -> (SharingTransport, SharingTransport) {
        let (client, server) = (identity(), identity());
        let (client_pin, server_pin) = (client.pin(), server.pin());
        let listener = SharingListener::bind(LOCAL, LOCAL.ip()).unwrap();
        let address = listener.local_addr();
        let accept = thread::spawn(move || listener.accept(TIMEOUT, &server, client_pin).unwrap());
        let dialer =
            SharingTransport::connect(LOCAL, address, TIMEOUT, &client, server_pin).unwrap();
        (dialer, accept.join().unwrap())
    }

    #[test]
    fn trusted_persisted_identities_exchange_all_messages() {
        let (mut dialer, mut listener) = channels();
        assert_eq!(dialer.side(), Side::Dialer);
        assert_eq!(listener.side(), Side::Listener);
        assert_eq!(listener.peer_addr().ip(), LOCAL.ip());
        assert_eq!(listener.receive(SHORT).unwrap(), None);
        for message in [
            Message::Request(ID, Role::Supplier),
            Message::Request(ID, Role::Receiver),
            Message::Accept(ID),
            Message::SupplierReady(ID),
            Message::ReceiverReady(ID),
            Message::Abort(ID),
        ] {
            dialer.send(message, TIMEOUT).unwrap();
            assert_eq!(listener.receive(TIMEOUT).unwrap(), Some(message));
            listener.send(message, TIMEOUT).unwrap();
            assert_eq!(dialer.receive(TIMEOUT).unwrap(), Some(message));
        }
        drop(dialer);
        assert!(listener.receive(TIMEOUT).is_err());
    }

    #[test]
    fn heartbeats_refresh_authenticated_peers_and_silence_closes_half_open_channel() {
        let (mut dialer, mut listener) = channels();
        dialer.last_sent = Instant::now() - HEARTBEAT_INTERVAL;
        assert!(dialer.receive(SHORT).unwrap().is_none());
        listener.last_received = Instant::now() - PEER_SILENCE_LIMIT;
        assert!(listener.receive(TIMEOUT).unwrap().is_none());
        assert!(listener.last_received.elapsed() < TIMEOUT);
        // The socket stays open, but the peer never polls or writes again.
        listener.last_received = Instant::now() - PEER_SILENCE_LIMIT;
        assert_eq!(
            listener.receive(SHORT).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        assert_eq!(
            listener.receive(SHORT).unwrap_err().kind(),
            io::ErrorKind::NotConnected
        );
    }

    #[test]
    fn only_idle_direct_sessions_expire_after_three_missed_heartbeats() {
        let (_dialer, mut listener) = channels();
        listener.last_received = Instant::now() - HEARTBEAT_INTERVAL * 3;
        assert!(listener.receive(SHORT).unwrap().is_none());
        assert_eq!(
            listener.receive_direct(SHORT).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
    }

    #[test]
    fn rejects_unknown_certificate_on_either_side() {
        for wrong_client in [true, false] {
            let (client, server) = (identity(), identity());
            let wrong = identity().pin();
            let client_pin = if wrong_client { wrong } else { client.pin() };
            let server_pin = if wrong_client { server.pin() } else { wrong };
            let listener = SharingListener::bind(LOCAL, LOCAL.ip()).unwrap();
            let address = listener.local_addr();
            let accept = thread::spawn(move || listener.accept(TIMEOUT, &server, client_pin));
            assert!(
                SharingTransport::connect(LOCAL, address, TIMEOUT, &client, server_pin).is_err()
            );
            assert!(accept.join().unwrap().is_err());
        }
    }

    #[test]
    fn rejects_pairing_protocol_on_sharing_listener() {
        let (client, server) = (identity(), identity());
        let (client_pin, server_pin) = (client.pin(), server.pin());
        let listener = SharingListener::bind(LOCAL, LOCAL.ip()).unwrap();
        let address = listener.local_addr();
        let accept = thread::spawn(move || listener.accept(TIMEOUT, &server, client_pin));
        let info = pairing::DeviceInfo {
            name: "client".into(),
            platform: "test".into(),
            details: None,
        };
        assert!(
            pairing::pair_connect(LOCAL, address, TIMEOUT, &client, server_pin, &info).is_err()
        );
        assert!(accept.join().unwrap().is_err());
    }

    #[test]
    fn filters_wrong_source_and_times_out_on_silent_handshake() {
        for expected in ["127.0.0.2".parse().unwrap(), LOCAL.ip()] {
            let listener = SharingListener::bind(LOCAL, expected).unwrap();
            let _socket = TcpStream::connect(listener.local_addr()).unwrap();
            let error = listener
                .accept(SHORT, &identity(), identity().pin())
                .err()
                .unwrap();
            assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        }
        // Wrong link-local IPv6 scope is rejected before opening a socket.
        let local = "[fe80::1%2]:0".parse().unwrap();
        let remote = "[fe80::2%3]:8000".parse().unwrap();
        assert_eq!(
            SharingTransport::connect(local, remote, TIMEOUT, &identity(), identity().pin())
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn malformed_and_partial_frames_close_the_channel() {
        for bytes in [&[0; FRAME_SIZE][..], &[1, 0][..]] {
            let (mut dialer, mut listener) = channels();
            dialer.set_timeout(TIMEOUT).unwrap();
            with_stream(&mut dialer.tls, &mut dialer.socket, |stream| {
                stream.write_all(bytes)?;
                stream.flush()
            })
            .unwrap();
            let expected = if bytes.len() == FRAME_SIZE {
                io::ErrorKind::InvalidData
            } else {
                io::ErrorKind::TimedOut
            };
            assert_eq!(listener.receive(SHORT).unwrap_err().kind(), expected);
            assert_eq!(
                listener.receive(TIMEOUT).unwrap_err().kind(),
                io::ErrorKind::NotConnected
            );
        }
    }
}
