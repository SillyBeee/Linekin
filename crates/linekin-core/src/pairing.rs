use link_core::pairing::{self, CertificatePin, DeviceInfo, PairingListener};
use std::{
    net::{Ipv6Addr, SocketAddr, SocketAddrV6},
    path::Path,
    time::Duration,
};

pub const PAIRING_PORT: u16 = 42791;

#[derive(Clone, Debug)]
pub struct PeerCandidate {
    pub address: SocketAddrV6,
    pub pin: CertificatePin,
    pub trusted: bool,
}

pub fn discover_peers(
    directory: &Path,
    interface: &str,
    local: Ipv6Addr,
    timeout: Duration,
) -> Result<Vec<PeerCandidate>, String> {
    if !local.is_unicast_link_local() {
        return Err("expected local USB IPv6 link-local address".into());
    }
    let identity = crate::production_identity(directory)?;
    crate::discovery::ensure_responder(interface, local, identity.pin())
        .map_err(|error| error.to_string())?;
    crate::discovery::discover(interface, local, timeout)?
        .into_iter()
        .map(|peer| {
            Ok(PeerCandidate {
                address: peer.endpoint,
                pin: peer.pin,
                trusted: crate::trust::contains(directory, peer.pin).map_err(|e| e.to_string())?,
            })
        })
        .collect()
}

pub fn pair_trusted(
    directory: &Path,
    interface: &str,
    local: Ipv6Addr,
    peer: SocketAddrV6,
    pin: CertificatePin,
) -> Result<pairing::AuthenticatedPeer, String> {
    pair(
        directory,
        interface,
        local,
        peer,
        pin,
        Duration::from_secs(25),
        None,
    )
}
pub fn pair_first_use<F>(
    directory: &Path,
    interface: &str,
    local: Ipv6Addr,
    peer: SocketAddrV6,
    pin: CertificatePin,
    timeout: Duration,
    confirm: F,
) -> Result<pairing::AuthenticatedPeer, String>
where
    F: FnOnce(&str) -> std::io::Result<bool> + Send + 'static,
{
    pair(
        directory,
        interface,
        local,
        peer,
        pin,
        timeout,
        Some(Box::new(confirm)),
    )
}
fn pair(
    directory: &Path,
    interface: &str,
    local: Ipv6Addr,
    peer: SocketAddrV6,
    pin: CertificatePin,
    timeout: Duration,
    confirm: Option<Box<dyn FnOnce(&str) -> std::io::Result<bool> + Send>>,
) -> Result<pairing::AuthenticatedPeer, String> {
    if !local.is_unicast_link_local() || !peer.ip().is_unicast_link_local() {
        return Err("pairing requires USB link-local IPv6 addresses".into());
    }
    let first_use = confirm.is_some();
    let trusted = crate::trust::contains(directory, pin).map_err(|error| error.to_string())?;
    if first_use && trusted {
        return Err("peer is already trusted; use connect".into());
    }
    if !first_use && !trusted {
        return Err("peer is not trusted; compare safety codes with pair first".into());
    }
    crate::interface_address(interface, Some(local), Duration::ZERO)?;
    let index = crate::interface_index(interface)?;
    let local_ip = local;
    let local = SocketAddr::V6(SocketAddrV6::new(local, PAIRING_PORT, 0, index));
    let peer = SocketAddr::V6(SocketAddrV6::new(*peer.ip(), PAIRING_PORT, 0, index));
    let identity = crate::production_identity(directory)?;
    if identity.pin() == pin {
        return Err("peer pin matches local identity".into());
    }
    crate::discovery::ensure_responder(interface, local_ip, identity.pin())
        .map_err(|error| error.to_string())?;
    let info = device_profile(interface)?;
    let authenticated = if let Some(confirm) = confirm {
        if identity.pin().to_string() < pin.to_string() {
            let mut local = local;
            if let SocketAddr::V6(ref mut v6) = local {
                v6.set_port(0);
            }
            pairing::pair_connect_first_use(local, peer, timeout, &identity, pin, &info, confirm)
        } else {
            PairingListener::bind(local, peer.ip()).and_then(|listener| {
                listener.accept_first_use(timeout, &identity, Some(pin), &info, confirm)
            })
        }
    } else if identity.pin().to_string() < pin.to_string() {
        let mut local = local;
        if let SocketAddr::V6(ref mut v6) = local {
            v6.set_port(0);
        }
        pairing::pair_connect(local, peer, timeout, &identity, pin, &info)
    } else {
        PairingListener::bind(local, peer.ip())
            .and_then(|listener| listener.accept(timeout, &identity, pin, &info))
    }
    .map_err(|e| e.to_string())?;
    if first_use {
        crate::trust::remember(directory, pin)
            .map_err(|e| format!("paired but failed to persist trust: {e}"))?;
    }
    Ok(authenticated)
}
/// Collect the same device details advertised by the desktop application.
pub fn device_profile(interface: &str) -> Result<DeviceInfo, String> {
    let mut details = crate::hardware::collect_system_details();
    details.usb_ipv4 = crate::interface_list()?
        .into_iter()
        .find(|link| link.name == interface)
        .ok_or_else(|| format!("USB interface {interface} is unavailable"))?
        .addresses
        .iter()
        .filter_map(|address| {
            address
                .split('/')
                .next()?
                .parse::<std::net::Ipv4Addr>()
                .ok()
        })
        .find(|ip| !ip.is_unspecified() && !ip.is_loopback());
    let name = details.hostname.clone().unwrap_or_else(|| "Linekin".into());
    Ok(DeviceInfo {
        name,
        platform: std::env::consts::OS.into(),
        details: Some(serde_json::to_value(details).map_err(|error| error.to_string())?),
    })
}
