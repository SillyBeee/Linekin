//! UDP discovery on an explicitly selected IPv6 link-local interface.
//!
//! Announcements are untrusted hints for the pairing handshake. The pairing
//! verification step must authenticate the advertised certificate pin.

use std::{
    io,
    net::{Ipv6Addr, SocketAddr, SocketAddrV6, UdpSocket},
    time::{Duration, Instant},
};

use socket2::{Domain, Protocol, Socket, Type};

use crate::pairing::CertificatePin;

pub const DISCOVERY_PORT: u16 = 43951;
// Transient, link-local multicast group (FF12::/16).
const GROUP: Ipv6Addr = Ipv6Addr::new(0xff12, 0, 0, 0, 0, 0, 0x6c6b, 0x696e);
const QUERY: &[u8] = b"linekin-discovery/1 query\0";
const REPLY: &[u8] = b"linekin-discovery/1 reply\0";
const NONCE_LEN: usize = 16;
const QUERY_LEN: usize = QUERY.len() + NONCE_LEN;
const REPLY_LEN: usize = REPLY.len() + NONCE_LEN + 2 + 64;
const MAX_PEERS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiscoveredPeer {
    pub endpoint: SocketAddrV6,
    pub pin: CertificatePin,
}

/// Receives discovery queries on the selected interface and replies from the
/// supplied local link-local address.
pub struct DiscoveryResponder {
    receiver: UdpSocket,
    sender: UdpSocket,
    local: SocketAddrV6,
    pairing_port: u16,
    pin: CertificatePin,
}

impl DiscoveryResponder {
    /// `local` specifies the link-local address, its nonzero interface index,
    /// and the UDP discovery port. A zero port requests an ephemeral port.
    pub fn bind(local: SocketAddrV6, pairing_port: u16, pin: CertificatePin) -> io::Result<Self> {
        validate_local(local)?;
        if pairing_port == 0 {
            return Err(invalid("pairing port must be nonzero"));
        }
        let sender = scoped_socket(with_port(local, 0))?;
        // Bind to the wildcard address on every platform. Membership below
        // selects the interface; binding the multicast address itself can fail
        // for scoped IPv6 groups on Linux.
        let receiver = udp_socket()?;
        receiver.bind(&SocketAddrV6::new(Ipv6Addr::UNSPECIFIED, local.port(), 0, 0).into())?;
        receiver.join_multicast_v6(&GROUP, local.scope_id())?;
        let receiver: UdpSocket = receiver.into();
        let local = with_port(local, receiver.local_addr()?.port());
        Ok(Self {
            receiver,
            sender,
            local,
            pairing_port,
            pin,
        })
    }

    pub fn local_addr(&self) -> SocketAddrV6 {
        self.local
    }

    /// Respond to one valid query, or return `false` when the timeout expires.
    pub fn respond_once(&mut self, timeout: Duration) -> io::Result<bool> {
        let deadline = deadline(timeout)?;
        let mut packet = [0; QUERY_LEN + 1];
        while let Some((len, source)) = recv_until(&self.receiver, &mut packet, deadline)? {
            let Some(source) = on_link(source, self.local) else {
                continue;
            };
            let Some(nonce) = parse_nonce(&packet[..len], QUERY, QUERY_LEN) else {
                continue;
            };
            let mut reply = [0; REPLY_LEN];
            let offset = REPLY.len() + NONCE_LEN;
            reply[..REPLY.len()].copy_from_slice(REPLY);
            reply[REPLY.len()..offset].copy_from_slice(&nonce);
            reply[offset..offset + 2].copy_from_slice(&self.pairing_port.to_be_bytes());
            reply[offset + 2..].copy_from_slice(self.pin.to_string().as_bytes());
            send(&self.sender, &reply, source)?;
            return Ok(true);
        }
        Ok(false)
    }
}

/// Repeat the multicast query while collecting up to 64 distinct peers by the deadline.
/// `local` must specify a link-local address and nonzero interface index. Use
/// local port zero to let the OS assign a source port.
pub fn discover(
    local: SocketAddrV6,
    discovery_port: u16,
    timeout: Duration,
) -> io::Result<Vec<DiscoveredPeer>> {
    validate_local(local)?;
    if discovery_port == 0 {
        return Err(invalid("discovery port must be nonzero"));
    }
    let deadline = deadline(timeout)?;
    let socket = scoped_socket(local)?;
    let mut nonce = [0; NONCE_LEN];
    rustls::crypto::ring::default_provider()
        .secure_random
        .fill(&mut nonce)
        .map_err(|_| io::Error::other("could not generate discovery nonce"))?;
    let mut query = [0; QUERY_LEN];
    query[..QUERY.len()].copy_from_slice(QUERY);
    query[QUERY.len()..].copy_from_slice(&nonce);
    let destination = SocketAddrV6::new(GROUP, discovery_port, 0, local.scope_id());
    let retry_interval = Duration::from_millis(750);
    let mut peers = Vec::new();
    let mut packet = [0; REPLY_LEN + 1];
    loop {
        send(&socket, &query, destination)?;
        let retry_at = (Instant::now() + retry_interval).min(deadline);
        while let Some((len, source)) = recv_until(&socket, &mut packet, retry_at)? {
            if let Some(peer) = parse_reply(&packet[..len], source, local, nonce) {
                if !peers.contains(&peer) {
                    peers.push(peer);
                    if peers.len() == MAX_PEERS {
                        return Ok(peers);
                    }
                }
            }
        }
        if Instant::now() >= deadline {
            break;
        }
    }
    Ok(peers)
}

fn parse_reply(
    packet: &[u8],
    source: SocketAddr,
    local: SocketAddrV6,
    expected_nonce: [u8; NONCE_LEN],
) -> Option<DiscoveredPeer> {
    let source = on_link(source, local)?;
    if parse_nonce(packet, REPLY, REPLY_LEN)? != expected_nonce {
        return None;
    }
    let offset = REPLY.len() + NONCE_LEN;
    let port = u16::from_be_bytes(packet[offset..offset + 2].try_into().ok()?);
    if port == 0 {
        return None;
    }
    let pin = std::str::from_utf8(&packet[offset + 2..])
        .ok()?
        .parse()
        .ok()?;
    Some(DiscoveredPeer {
        endpoint: with_port(source, port),
        pin,
    })
}

fn parse_nonce(packet: &[u8], prefix: &[u8], exact_len: usize) -> Option<[u8; NONCE_LEN]> {
    if packet.len() != exact_len || !packet.starts_with(prefix) {
        return None;
    }
    packet[prefix.len()..prefix.len() + NONCE_LEN]
        .try_into()
        .ok()
}

fn validate_local(local: SocketAddrV6) -> io::Result<()> {
    if !local.ip().is_unicast_link_local() || local.scope_id() == 0 || local.flowinfo() != 0 {
        return Err(invalid(
            "expected a link-local IPv6 address and interface index",
        ));
    }
    Ok(())
}

fn on_link(source: SocketAddr, local: SocketAddrV6) -> Option<SocketAddrV6> {
    let SocketAddr::V6(source) = source else {
        return None;
    };
    if !source.ip().is_unicast_link_local()
        || source.scope_id() != local.scope_id()
        || source.ip() == local.ip()
        || source.port() == 0
    {
        return None;
    }
    Some(source)
}

fn udp_socket() -> io::Result<Socket> {
    let socket = Socket::new(Domain::IPV6, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_only_v6(true)?;
    Ok(socket)
}

fn scoped_socket(local: SocketAddrV6) -> io::Result<UdpSocket> {
    let socket = udp_socket()?;
    socket.set_multicast_if_v6(local.scope_id())?;
    socket.set_multicast_hops_v6(1)?;
    socket.set_multicast_loop_v6(false)?;
    socket.bind(&local.into())?;
    Ok(socket.into())
}

fn with_port(mut address: SocketAddrV6, port: u16) -> SocketAddrV6 {
    address.set_port(port);
    address
}

fn deadline(timeout: Duration) -> io::Result<Instant> {
    Instant::now()
        .checked_add(timeout)
        .ok_or_else(|| invalid("discovery timeout is too large"))
}

fn recv_until(
    socket: &UdpSocket,
    buffer: &mut [u8],
    deadline: Instant,
) -> io::Result<Option<(usize, SocketAddr)>> {
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(None);
        }
        socket.set_read_timeout(Some(remaining))?;
        match socket.recv_from(buffer) {
            Ok(packet) => return Ok(Some(packet)),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                return Ok(None);
            }
            // Winsock reports WSAEMSGSIZE for a truncated UDP datagram.
            Err(error) if cfg!(windows) && error.raw_os_error() == Some(10040) => continue,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
}

fn send(socket: &UdpSocket, packet: &[u8], destination: SocketAddrV6) -> io::Result<()> {
    if socket.send_to(packet, destination)? != packet.len() {
        return Err(io::Error::new(
            io::ErrorKind::WriteZero,
            "incomplete discovery datagram",
        ));
    }
    Ok(())
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONCE: [u8; NONCE_LEN] = [0x42; NONCE_LEN];
    const PIN: &str = "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef";

    fn addr(value: &str) -> SocketAddrV6 {
        value.parse().unwrap()
    }

    fn reply() -> Vec<u8> {
        [REPLY, &NONCE, &8080_u16.to_be_bytes(), PIN.as_bytes()].concat()
    }

    #[test]
    fn announcement_derives_scoped_endpoint_from_datagram_source() {
        let local = addr("[fe80::1%7]:1234");
        let source = addr("[fe80::2%7]:5678");
        assert_eq!(
            parse_reply(&reply(), source.into(), local, NONCE),
            Some(DiscoveredPeer {
                endpoint: addr("[fe80::2%7]:8080"),
                pin: PIN.parse().unwrap(),
            }),
        );
    }

    #[test]
    fn rejects_off_link_and_own_announcements() {
        let local = addr("[fe80::1%7]:1234");
        for source in [
            "[fe80::2%8]:5678",
            "[fe80::2]:5678",
            "[fe80::1%7]:5678",
            "[2001:db8::2%7]:5678",
            "192.0.2.1:5678",
        ] {
            assert!(
                parse_reply(&reply(), source.parse().unwrap(), local, NONCE).is_none(),
                "{source}"
            );
        }
    }

    #[test]
    fn rejects_malformed_and_unmatched_announcements() {
        let local = addr("[fe80::1%7]:1234");
        let source = addr("[fe80::2%7]:5678").into();
        assert!(parse_reply(&reply(), source, local, [0; NONCE_LEN]).is_none());
        let mut bytes = reply();
        bytes.push(0);
        assert!(parse_reply(&bytes, source, local, NONCE).is_none());
        bytes.truncate(REPLY_LEN - 1);
        assert!(parse_reply(&bytes, source, local, NONCE).is_none());
        bytes = reply();
        bytes[REPLY.len() + NONCE_LEN..][..2].fill(0);
        assert!(parse_reply(&bytes, source, local, NONCE).is_none());
        bytes = reply();
        bytes[REPLY_LEN - 1] = b'z';
        assert!(parse_reply(&bytes, source, local, NONCE).is_none());
    }

    #[test]
    fn validates_discovery_bind_scope_before_opening_socket() {
        for local in ["[::]:0", "[::1%7]:0", "[fe80::1]:0", "[2001:db8::1%7]:0"] {
            let error = discover(addr(local), DISCOVERY_PORT, Duration::ZERO).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        }
        assert!(validate_local(addr("[fe80::1%7]:0")).is_ok());
    }
}
