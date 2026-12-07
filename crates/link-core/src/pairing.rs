//! One-shot pairing with either trusted pins or first-use code comparison.
//! Retain the identity for as long as its pin should remain valid. Device
//! fields are self-reported by the authenticated peer.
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
const PROTOCOL: &[u8] = b"linekin-pairing/1";
const FIRST_USE_PROTOCOL: &[u8] = b"linekin-pairing/2";
const PEER_INFO_PROTOCOL: &[u8] = b"linekin-pairing/3";
const MAX_PEER_INFO: usize = 64 * 1024;
const CODE_LABEL: &[u8] = b"EXPORTER-Linekin-Pairing-Comparison-v1";
type Confirmation<'a> = Box<dyn FnOnce(&str) -> io::Result<bool> + 'a>;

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

    /// Restore a certificate and its matching PKCS#8 private key.
    pub fn from_der(cert: Vec<u8>, key: Vec<u8>) -> io::Result<Self> {
        let identity = Self {
            cert: cert.into(),
            key: key.into(),
        };
        pairing_tls::server_config(
            &identity,
            None,
            &[b"linekin-pairing/4", PEER_INFO_PROTOCOL, FIRST_USE_PROTOCOL],
        )?;
        Ok(identity)
    }

    pub fn certificate_der(&self) -> &[u8] {
        self.cert.as_ref()
    }

    /// The returned bytes contain private key material and must be kept secret.
    pub fn private_key_der(&self) -> &[u8] {
        self.key.secret_pkcs8_der()
    }

    pub fn pin(&self) -> CertificatePin {
        CertificatePin::from_certificate(&self.cert)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    pub name: String,
    pub platform: String,
    pub details: Option<serde_json::Value>,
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
        let socket = bind_scoped_socket(local, true)?;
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

    pub(crate) fn accept_scoped(&self, deadline: Instant) -> io::Result<(TcpStream, SocketAddr)> {
        loop {
            let left = remaining(deadline)?;
            match self.listener.accept() {
                Ok((stream, endpoint))
                    if peer_matches(self.local, self.expected_peer, endpoint) =>
                {
                    return Ok((stream, endpoint));
                }
                Ok(_) => continue,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(left.min(Duration::from_millis(5)));
                }
                Err(err) => return Err(err),
            }
        }
    }

    /// Consumes the listener. The timeout covers acceptance, TLS and device exchange.
    pub fn accept(
        self,
        timeout: Duration,
        identity: &PairingIdentity,
        pin: CertificatePin,
        info: &DeviceInfo,
    ) -> io::Result<AuthenticatedPeer> {
        self.accept_inner(timeout, identity, Some(pin), info, None)
    }

    /// Accept first-use pairing. An optional discovery pin restricts the client
    /// certificate. Approve only after comparing the displayed code on both devices.
    /// The deadline includes the confirmation callback. The caller is responsible
    /// for bounding the time spent inside that callback.
    pub fn accept_first_use(
        self,
        timeout: Duration,
        identity: &PairingIdentity,
        pin: Option<CertificatePin>,
        info: &DeviceInfo,
        confirm: impl FnOnce(&str) -> io::Result<bool>,
    ) -> io::Result<AuthenticatedPeer> {
        self.accept_inner(timeout, identity, pin, info, Some(Box::new(confirm)))
    }

    fn accept_inner(
        self,
        timeout: Duration,
        identity: &PairingIdentity,
        pin: Option<CertificatePin>,
        info: &DeviceInfo,
        confirm: Option<Confirmation<'_>>,
    ) -> io::Result<AuthenticatedPeer> {
        let deadline = deadline(timeout)?;
        validate_pairing(identity, pin, info)?;
        let protocols = pairing_protocols(&confirm);
        let config = pairing_tls::server_config(identity, pin, &protocols)?;
        let (stream, endpoint) = self.accept_scoped(deadline)?;
        drop(self.listener);
        let mut stream = DeadlineStream::new(stream, deadline)?;
        let mut tls = rustls::ServerConnection::new(config).map_err(io::Error::other)?;
        while tls.is_handshaking() {
            tls.complete_io(&mut stream)?;
        }
        let negotiated = tls
            .alpn_protocol()
            .map(Vec::from)
            .ok_or_else(|| invalid("missing pairing protocol"))?;
        if !protocols
            .iter()
            .any(|protocol| *protocol == negotiated.as_slice())
        {
            return Err(invalid("pairing protocol mismatch"));
        }
        let pin = check_pin(tls.peer_certificates(), pin, identity.pin())?;
        if let Some(confirm) = confirm {
            let context = comparison_context(
                &mut rustls::Stream::new(&mut tls, &mut stream),
                false,
                pin,
                identity.pin(),
            )?;
            let code =
                comparison_code(tls.export_keying_material([0u8; 8], CODE_LABEL, Some(&context)))?;
            exchange_confirmation(
                &mut rustls::Stream::new(&mut tls, &mut stream),
                &code,
                confirm,
                deadline,
            )?;
        }
        let mut tls = rustls::Stream::new(&mut tls, &mut stream);
        let include_details = includes_peer_info(&negotiated);
        let peer_info = read_info(&mut tls, include_details)?;
        write_info(&mut tls, info, include_details)?;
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
    pair_connect_inner(local, remote, timeout, identity, pin, info, None)
}

/// Dial using a candidate pin learned via discovery. Approve only after
/// comparing the displayed code on both devices. The deadline includes the
/// confirmation callback. The caller is responsible for bounding the time
/// spent inside that callback.
pub fn pair_connect_first_use(
    local: SocketAddr,
    remote: SocketAddr,
    timeout: Duration,
    identity: &PairingIdentity,
    pin: CertificatePin,
    info: &DeviceInfo,
    confirm: impl FnOnce(&str) -> io::Result<bool>,
) -> io::Result<AuthenticatedPeer> {
    pair_connect_inner(
        local,
        remote,
        timeout,
        identity,
        pin,
        info,
        Some(Box::new(confirm)),
    )
}

fn pair_connect_inner(
    local: SocketAddr,
    remote: SocketAddr,
    timeout: Duration,
    identity: &PairingIdentity,
    pin: CertificatePin,
    info: &DeviceInfo,
    confirm: Option<Confirmation<'_>>,
) -> io::Result<AuthenticatedPeer> {
    let deadline = deadline(timeout)?;
    validate_pairing(identity, Some(pin), info)?;
    let protocols = pairing_protocols(&confirm);
    validate_endpoints(local, remote)?;
    let config = pairing_tls::client_config(identity, Some(pin), &protocols)?;
    let socket = loop {
        let socket = scoped_socket(local)?;
        match socket.connect_timeout(&remote.into(), remaining(deadline)?) {
            Ok(()) => break socket,
            Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                drop(socket);
                thread::sleep(remaining(deadline)?.min(Duration::from_millis(250)));
            }
            Err(error) => return Err(error),
        }
    };
    let mut stream = DeadlineStream::new(socket.into(), deadline)?;
    let name = rustls::pki_types::ServerName::IpAddress(remote.ip().into());
    let mut tls = rustls::ClientConnection::new(config, name).map_err(io::Error::other)?;
    while tls.is_handshaking() {
        tls.complete_io(&mut stream)?;
    }
    let negotiated = tls
        .alpn_protocol()
        .map(Vec::from)
        .ok_or_else(|| invalid("missing pairing protocol"))?;
    if !protocols
        .iter()
        .any(|protocol| *protocol == negotiated.as_slice())
    {
        return Err(invalid("pairing protocol mismatch"));
    }
    let pin = check_pin(tls.peer_certificates(), Some(pin), identity.pin())?;
    if let Some(confirm) = confirm {
        let context = comparison_context(
            &mut rustls::Stream::new(&mut tls, &mut stream),
            true,
            identity.pin(),
            pin,
        )?;
        let code =
            comparison_code(tls.export_keying_material([0u8; 8], CODE_LABEL, Some(&context)))?;
        exchange_confirmation(
            &mut rustls::Stream::new(&mut tls, &mut stream),
            &code,
            confirm,
            deadline,
        )?;
    }
    let mut tls = rustls::Stream::new(&mut tls, &mut stream);
    let include_details = includes_peer_info(&negotiated);
    write_info(&mut tls, info, include_details)?;
    let peer_info = read_info(&mut tls, include_details)?;
    Ok(AuthenticatedPeer {
        pin,
        info: peer_info,
        endpoint: remote,
    })
}

pub(crate) fn validate_endpoints(local: SocketAddr, remote: SocketAddr) -> io::Result<()> {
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
    Ok(())
}

fn pairing_protocols(confirm: &Option<Confirmation<'_>>) -> Vec<&'static [u8]> {
    if confirm.is_some() {
        vec![PEER_INFO_PROTOCOL, FIRST_USE_PROTOCOL]
    } else {
        vec![b"linekin-pairing/4", PROTOCOL]
    }
}
fn includes_peer_info(protocol: &[u8]) -> bool {
    protocol == PEER_INFO_PROTOCOL || protocol == b"linekin-pairing/4"
}

// Both endpoints commit before revealing either nonce. This prevents a peer
// from choosing its contribution after it knows the other endpoint's nonce.
fn comparison_context(
    tls: &mut (impl Read + Write),
    is_client: bool,
    client_pin: CertificatePin,
    server_pin: CertificatePin,
) -> io::Result<Vec<u8>> {
    fn commit(is_client: bool, nonce: &[u8; 32]) -> [u8; 32] {
        let mut digest = Sha256::new();
        digest.update(b"Linekin Pairing Nonce Commitment v1");
        digest.update([u8::from(is_client)]);
        digest.update(nonce);
        digest.finalize().into()
    }

    let mut local_nonce = [0; 32];
    rustls::crypto::ring::default_provider()
        .secure_random
        .fill(&mut local_nonce)
        .map_err(|_| io::Error::other("could not generate pairing nonce"))?;
    tls.write_all(&commit(is_client, &local_nonce))?;
    tls.flush()?;
    let mut remote_commitment = [0; 32];
    tls.read_exact(&mut remote_commitment)?;

    tls.write_all(&local_nonce)?;
    tls.flush()?;
    let mut remote_nonce = [0; 32];
    tls.read_exact(&mut remote_nonce)?;
    if commit(!is_client, &remote_nonce) != remote_commitment {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid pairing nonce commitment",
        ));
    }

    let (client_nonce, server_nonce) = if is_client {
        (local_nonce, remote_nonce)
    } else {
        (remote_nonce, local_nonce)
    };
    Ok([client_pin.0, server_pin.0, client_nonce, server_nonce].concat())
}

fn comparison_code(exported: Result<[u8; 8], rustls::Error>) -> io::Result<String> {
    let value = u64::from_be_bytes(exported.map_err(io::Error::other)?);
    Ok(format!("{:06}", value % 1_000_000))
}

fn exchange_confirmation(
    tls: &mut (impl Read + Write),
    code: &str,
    confirm: Confirmation<'_>,
    deadline: Instant,
) -> io::Result<()> {
    remaining(deadline)?;
    let approved = confirm(code)?;
    remaining(deadline)?;
    // Only send the local decision. The short code is compared out of band.
    tls.write_all(&[u8::from(approved)])?;
    tls.flush()?;
    if !approved {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "pairing declined locally",
        ));
    }
    let mut remote = [0];
    tls.read_exact(&mut remote)?;
    match remote[0] {
        1 => Ok(()),
        0 => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "pairing declined by peer",
        )),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid pairing confirmation",
        )),
    }
}

pub(crate) fn check_protocol(protocol: Option<&[u8]>, expected: &[u8]) -> io::Result<()> {
    if protocol == Some(expected) {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "pairing protocol mismatch",
        ))
    }
}

pub(crate) fn check_pin(
    certs: Option<&[CertificateDer<'_>]>,
    expected: Option<CertificatePin>,
    local: CertificatePin,
) -> io::Result<CertificatePin> {
    if let Some([cert]) = certs {
        let pin = CertificatePin::from_certificate(cert);
        if pin != local && expected.is_none_or(|expected| pin == expected) {
            return Ok(pin);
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

pub(crate) fn scoped_socket(local: SocketAddr) -> io::Result<Socket> {
    bind_scoped_socket(local, false)
}

fn bind_scoped_socket(local: SocketAddr, listener: bool) -> io::Result<Socket> {
    let socket = Socket::new(
        Domain::for_address(local),
        Type::STREAM,
        Some(Protocol::TCP),
    )?;
    if local.is_ipv6() {
        socket.set_only_v6(true)?;
    }
    #[cfg(unix)]
    if listener {
        socket.set_reuse_address(true)?;
    }
    #[cfg(not(unix))]
    let _ = listener;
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
    pin: Option<CertificatePin>,
    info: &DeviceInfo,
) -> io::Result<()> {
    if Some(identity.pin()) == pin {
        return Err(invalid("peer pin must differ from local identity pin"));
    }
    if !valid_field(&info.name) || !valid_field(&info.platform) {
        return Err(invalid("invalid device name or platform"));
    }
    if let Some(details) = &info.details {
        if !details.is_object()
            || serde_json::to_vec(details).map_or(true, |bytes| bytes.len() > MAX_PEER_INFO)
        {
            return Err(invalid(
                "peer details must be a JSON object no larger than 64 KiB",
            ));
        }
    }
    Ok(())
}

fn valid_field(value: &str) -> bool {
    (1..=MAX_FIELD).contains(&value.len()) && !value.chars().any(char::is_control)
}

pub(crate) fn write_info(writer: &mut impl Write, info: &DeviceInfo, include_details: bool) -> io::Result<()> {
    for field in [&info.name, &info.platform] {
        writer.write_all(&(field.len() as u16).to_be_bytes())?;
        writer.write_all(field.as_bytes())?;
    }
    if include_details {
        let details = serde_json::to_vec(&info.details).map_err(io::Error::other)?;
        if details.len() > MAX_PEER_INFO {
            return Err(invalid("peer details exceed 64 KiB"));
        }
        writer.write_all(&(details.len() as u32).to_be_bytes())?;
        writer.write_all(&details)?;
    }
    writer.flush()
}

pub(crate) fn read_info(reader: &mut impl Read, include_details: bool) -> io::Result<DeviceInfo> {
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
    let name = read_field(reader)?;
    let platform = read_field(reader)?;
    let details = if include_details {
        let mut size = [0; 4];
        reader.read_exact(&mut size)?;
        let size = u32::from_be_bytes(size) as usize;
        if size == 0 || size > MAX_PEER_INFO {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid peer details length",
            ));
        }
        let mut bytes = vec![0; size];
        reader.read_exact(&mut bytes)?;
        let details: serde_json::Value = serde_json::from_slice(&bytes)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        if !details.is_object() && !details.is_null() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "peer details must be an object",
            ));
        }
        (!details.is_null()).then_some(details)
    } else {
        None
    };
    Ok(DeviceInfo {
        name,
        platform,
        details,
    })
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

pub(crate) fn deadline(timeout: Duration) -> io::Result<Instant> {
    if timeout.is_zero() {
        return Err(invalid("timeout must be positive"));
    }
    Instant::now()
        .checked_add(timeout)
        .ok_or_else(|| invalid("timeout is too large"))
}

pub(crate) fn remaining(deadline: Instant) -> io::Result<Duration> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "pairing deadline expired",
        ));
    }
    Ok(left)
}

pub(crate) struct DeadlineStream {
    stream: TcpStream,
    deadline: Instant,
}

impl DeadlineStream {
    pub(crate) fn new(stream: TcpStream, deadline: Instant) -> io::Result<Self> {
        stream.set_nonblocking(false)?;
        Ok(Self { stream, deadline })
    }

    pub(crate) fn set_deadline(&mut self, deadline: Instant) {
        self.deadline = deadline;
    }

    pub(crate) fn shutdown(&self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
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
