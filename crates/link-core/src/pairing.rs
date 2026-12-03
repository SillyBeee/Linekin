//! One-shot manual pairing. Exchange both full certificate pins over a trusted
//! out-of-band channel before starting. Retain the identity for as long as its
//! pin should remain valid. Device fields are self-reported by the pinned peer.
//! Socket scope is an explicit local IP bind, with an interface zone required
//! for IPv6 link-local addresses. The OS selects the route for other addresses.

use std::{
    fmt, io,
    io::{Read, Write},
    net::{IpAddr, SocketAddr, TcpListener, TcpStream},
    str::FromStr,
    thread,
    time::{Duration, Instant},
};

use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use sha2::{Digest, Sha256};
use socket2::{Domain, Protocol, Socket, Type};

use crate::pairing_tls;

#[cfg(test)]
mod tests;

const MAX_FIELD: usize = 256;
pub(crate) const PROTOCOL: &[u8] = b"linekin-pairing/1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CertificatePin([u8; 32]);

impl CertificatePin {
    pub(crate) fn from_certificate(cert: &[u8]) -> Self {
        Self(Sha256::digest(cert).into())
    }
}

impl fmt::Display for CertificatePin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl FromStr for CertificatePin {
    type Err = io::Error;

    fn from_str(value: &str) -> io::Result<Self> {
        if value.len() != 64 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(invalid(
                "expected a 64-digit hexadecimal SHA-256 certificate pin",
            ));
        }
        let mut pin = [0; 32];
        for (i, byte) in pin.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&value[i * 2..i * 2 + 2], 16)
                .map_err(|_| invalid("invalid certificate pin"))?;
        }
        Ok(Self(pin))
    }
}

/// An in-memory, self-signed TLS identity. The private key is kept inside the identity.
pub struct PairingIdentity {
    pub(crate) cert: CertificateDer<'static>,
    pub(crate) key: PrivatePkcs8KeyDer<'static>,
}

impl PairingIdentity {
    pub fn generate() -> io::Result<Self> {
        let identity = rcgen::generate_simple_self_signed(vec!["linekin.invalid".into()])
            .map_err(io::Error::other)?;
        Ok(Self {
            cert: identity.cert.der().clone(),
            key: identity.signing_key.serialize_der().into(),
        })
    }

    pub fn pin(&self) -> CertificatePin {
        CertificatePin::from_certificate(&self.cert)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    pub name: String,
    pub platform: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct AuthenticatedPeer {
    pub pin: CertificatePin,
    pub info: DeviceInfo,
    pub endpoint: SocketAddr,
}

/// A one-shot listener scoped to an exact local address and expected peer IP.
pub struct PairingListener {
    listener: TcpListener,
    local: SocketAddr,
    expected_peer: IpAddr,
}

impl PairingListener {
    /// A zero local port asks the OS to assign a port. Read it with `local_addr`.
    pub fn bind(local: SocketAddr, expected_peer: IpAddr) -> io::Result<Self> {
        validate_ip(local.ip())?;
        validate_ip(expected_peer)?;
        validate_scope(local)?;
        if local.is_ipv4() != expected_peer.is_ipv4() {
            return Err(invalid("local and peer IP families must match"));
        }
        let socket = scoped_socket(local)?;
        socket.listen(8)?;
        let listener: TcpListener = socket.into();
        listener.set_nonblocking(true)?;
        Ok(Self {
            local: listener.local_addr()?,
            listener,
            expected_peer,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local
    }

    /// Consumes the listener. The timeout covers acceptance, TLS and device exchange.
    pub fn accept(
        self,
        timeout: Duration,
        identity: &PairingIdentity,
        pin: CertificatePin,
        info: &DeviceInfo,
    ) -> io::Result<AuthenticatedPeer> {
        let deadline = deadline(timeout)?;
        validate_pairing(identity, pin, info)?;
        let config = pairing_tls::server_config(identity, pin)?;
        let (stream, endpoint) = loop {
            let left = remaining(deadline)?;
            match self.listener.accept() {
                Ok((stream, endpoint))
                    if peer_matches(self.local, self.expected_peer, endpoint) =>
                {
                    break (stream, endpoint);
                }
                Ok(_) => continue,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(left.min(Duration::from_millis(5)));
                }
                Err(err) => return Err(err),
            }
        };
        drop(self.listener);
        let mut stream = DeadlineStream::new(stream, deadline)?;
        let mut tls = rustls::ServerConnection::new(config).map_err(io::Error::other)?;
        while tls.is_handshaking() {
            tls.complete_io(&mut stream)?;
        }
        check_protocol(tls.alpn_protocol())?;
        check_pin(tls.peer_certificates(), pin)?;
        let mut tls = rustls::Stream::new(&mut tls, &mut stream);
        let peer_info = read_info(&mut tls)?;
        write_info(&mut tls, info)?;
        Ok(AuthenticatedPeer {
            pin,
            info: peer_info,
            endpoint,
        })
    }
}

/// Dial the exact peer using a socket bound to the selected local IP and port.
/// The timeout covers connecting, TLS and device exchange.
pub fn pair_connect(
    local: SocketAddr,
    remote: SocketAddr,
    timeout: Duration,
    identity: &PairingIdentity,
    pin: CertificatePin,
    info: &DeviceInfo,
) -> io::Result<AuthenticatedPeer> {
    let deadline = deadline(timeout)?;
    validate_pairing(identity, pin, info)?;
    validate_ip(local.ip())?;
    validate_ip(remote.ip())?;
    validate_scope(local)?;
    validate_scope(remote)?;
    if local.is_ipv4() != remote.is_ipv4() || remote.port() == 0 {
        return Err(invalid(
            "peer must have a port and match the local IP family",
        ));
    }
    if let (SocketAddr::V6(local), SocketAddr::V6(remote)) = (local, remote) {
        if remote.ip().is_unicast_link_local() && local.scope_id() != remote.scope_id() {
            return Err(invalid("link-local peer must use the selected local scope"));
        }
    }
    let config = pairing_tls::client_config(identity, pin)?;
    let socket = scoped_socket(local)?;
    socket.connect_timeout(&remote.into(), remaining(deadline)?)?;
    let mut stream = DeadlineStream::new(socket.into(), deadline)?;
    let name = rustls::pki_types::ServerName::IpAddress(remote.ip().into());
    let mut tls = rustls::ClientConnection::new(config, name).map_err(io::Error::other)?;
    while tls.is_handshaking() {
        tls.complete_io(&mut stream)?;
    }
    check_protocol(tls.alpn_protocol())?;
    check_pin(tls.peer_certificates(), pin)?;
    let mut tls = rustls::Stream::new(&mut tls, &mut stream);
    write_info(&mut tls, info)?;
    let peer_info = read_info(&mut tls)?;
    Ok(AuthenticatedPeer {
        pin,
        info: peer_info,
        endpoint: remote,
    })
}

fn check_protocol(protocol: Option<&[u8]>) -> io::Result<()> {
    if protocol == Some(PROTOCOL) {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "pairing protocol mismatch",
        ))
    }
}

fn check_pin(certs: Option<&[CertificateDer<'_>]>, pin: CertificatePin) -> io::Result<()> {
    if let Some([cert]) = certs {
        if CertificatePin::from_certificate(cert) == pin {
            return Ok(());
        }
    }
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        "peer certificate does not match pin",
    ))
}

fn peer_matches(local: SocketAddr, expected_peer: IpAddr, endpoint: SocketAddr) -> bool {
    if endpoint.ip() != expected_peer {
        return false;
    }
    match (local, endpoint) {
        (SocketAddr::V6(local), SocketAddr::V6(peer)) if peer.ip().is_unicast_link_local() => {
            local.scope_id() != 0 && local.scope_id() == peer.scope_id()
        }
        _ => true,
    }
}

fn scoped_socket(local: SocketAddr) -> io::Result<Socket> {
    let socket = Socket::new(
        Domain::for_address(local),
        Type::STREAM,
        Some(Protocol::TCP),
    )?;
    if local.is_ipv6() {
        socket.set_only_v6(true)?;
    }
    socket.bind(&local.into())?;
    Ok(socket)
}

fn validate_ip(ip: IpAddr) -> io::Result<()> {
    if ip.is_unspecified()
        || ip.is_multicast()
        || matches!(ip, IpAddr::V4(ip) if ip.is_broadcast())
        || matches!(ip, IpAddr::V6(ip) if ip.to_ipv4_mapped().is_some())
    {
        return Err(invalid("pairing requires a concrete unicast IP address"));
    }
    Ok(())
}

fn validate_scope(addr: SocketAddr) -> io::Result<()> {
    if let SocketAddr::V6(addr) = addr {
        if addr.ip().is_unicast_link_local() && addr.scope_id() == 0 {
            return Err(invalid(
                "IPv6 link-local addresses require an interface scope ID",
            ));
        }
    }
    Ok(())
}

fn validate_pairing(
    identity: &PairingIdentity,
    pin: CertificatePin,
    info: &DeviceInfo,
) -> io::Result<()> {
    if identity.pin() == pin {
        return Err(invalid("peer pin must differ from local identity pin"));
    }
    if !valid_field(&info.name) || !valid_field(&info.platform) {
        return Err(invalid(
            "device fields must contain 1–256 UTF-8 bytes and no control characters",
        ));
    }
    Ok(())
}

fn valid_field(value: &str) -> bool {
    (1..=MAX_FIELD).contains(&value.len()) && !value.chars().any(char::is_control)
}

fn write_info(writer: &mut impl Write, info: &DeviceInfo) -> io::Result<()> {
    for field in [&info.name, &info.platform] {
        writer.write_all(&(field.len() as u16).to_be_bytes())?;
        writer.write_all(field.as_bytes())?;
    }
    writer.flush()
}

fn read_info(reader: &mut impl Read) -> io::Result<DeviceInfo> {
    fn read_field(reader: &mut impl Read) -> io::Result<String> {
        let mut size = [0; 2];
        reader.read_exact(&mut size)?;
        let size = usize::from(u16::from_be_bytes(size));
        if !(1..=MAX_FIELD).contains(&size) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid device field length",
            ));
        }
        let mut bytes = vec![0; size];
        reader.read_exact(&mut bytes)?;
        let field = String::from_utf8(bytes)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
        if !valid_field(&field) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid device field",
            ));
        }
        Ok(field)
    }
    Ok(DeviceInfo {
        name: read_field(reader)?,
        platform: read_field(reader)?,
    })
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn deadline(timeout: Duration) -> io::Result<Instant> {
    if timeout.is_zero() {
        return Err(invalid("timeout must be positive"));
    }
    Instant::now()
        .checked_add(timeout)
        .ok_or_else(|| invalid("timeout is too large"))
}

fn remaining(deadline: Instant) -> io::Result<Duration> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "pairing deadline expired",
        ));
    }
    Ok(left)
}

struct DeadlineStream {
    stream: TcpStream,
    deadline: Instant,
}

impl DeadlineStream {
    fn new(stream: TcpStream, deadline: Instant) -> io::Result<Self> {
        stream.set_nonblocking(false)?;
        Ok(Self { stream, deadline })
    }
}

impl Read for DeadlineStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stream
            .set_read_timeout(Some(remaining(self.deadline)?))?;
        self.stream.read(buf).map_err(normalize_timeout)
    }
}

impl Write for DeadlineStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.stream
            .set_write_timeout(Some(remaining(self.deadline)?))?;
        self.stream.write(buf).map_err(normalize_timeout)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

fn normalize_timeout(err: io::Error) -> io::Error {
    if err.kind() == io::ErrorKind::WouldBlock {
        io::Error::new(io::ErrorKind::TimedOut, err)
    } else {
        err
    }
}
