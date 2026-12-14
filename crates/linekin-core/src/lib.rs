//! Shared identity, trust, interface inspection and process ownership for GUI and CLI.

mod device;
mod direct_link;
pub use direct_link::DirectLink;
pub mod discovery;
mod discovery_selection;
pub use discovery_selection::trusted_apple_link;
pub mod hardware;
pub mod pairing;
pub mod sharing_session;
pub mod trust;
pub use device::{interface_list, usb_inspect, InterfaceInfo};

use link_core::pairing::{CertificatePin, PairingIdentity};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

/// Resolve the per-user identity directory shared by all Linekin entry points.
pub fn data_directory(override_path: Option<PathBuf>) -> Result<PathBuf, String> {
    if let Some(path) =
        override_path.or_else(|| std::env::var_os("LINEKIN_DATA_DIR").map(PathBuf::from))
    {
        return Ok(path);
    }
    let base = dirs::data_local_dir().ok_or("cannot resolve the user's local data directory")?;
    Ok(base.join("app.linekin.desktop"))
}

/// Load the existing production DER identity or create it once with private permissions.
pub fn production_identity(directory: &Path) -> Result<PairingIdentity, String> {
    let identity =
        if let Some(bytes) = trust::read_identity(directory).map_err(|error| error.to_string())? {
            let prefix: [u8; 4] = bytes
                .get(..4)
                .and_then(|prefix| prefix.try_into().ok())
                .ok_or("本机配对身份文件损坏")?;
            let payload = &bytes[4..];
            let length = u32::from_be_bytes(prefix) as usize;
            if length == 0 || length >= payload.len() {
                return Err("本机配对身份文件损坏".into());
            }
            PairingIdentity::from_der(payload[..length].to_vec(), payload[length..].to_vec())
                .map_err(|error| error.to_string())?
        } else {
            let identity = PairingIdentity::generate().map_err(|error| error.to_string())?;
            let certificate = identity.certificate_der();
            let mut bytes = (certificate.len() as u32).to_be_bytes().to_vec();
            bytes.extend_from_slice(certificate);
            bytes.extend_from_slice(identity.private_key_der());
            trust::write_identity(directory, &bytes).map_err(|error| error.to_string())?;
            identity
        };
    Ok(identity)
}
pub fn local_pin(directory: &Path) -> Result<CertificatePin, String> {
    Ok(production_identity(directory)?.pin())
}

pub fn trusted_peer_pin(directory: &Path, value: &str) -> Result<CertificatePin, String> {
    let pin = value.parse().map_err(|e: std::io::Error| e.to_string())?;
    if !trust::contains(directory, pin).map_err(|e| e.to_string())? {
        return Err("peer pin is not trusted".into());
    }
    Ok(pin)
}

/// Exclusive cross-process lock preventing GUI and CLI from controlling one identity/session.
pub struct OwnerLock {
    _file: std::fs::File,
}

impl OwnerLock {
    pub fn acquire(directory: &Path) -> Result<Self, String> {
        std::fs::create_dir_all(directory).map_err(|error| error.to_string())?;
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        // Keep the file in place so all contenders lock the same inode.
        let file = options
            .open(directory.join("session.lock"))
            .map_err(|error| error.to_string())?;
        match file.try_lock() {
            Ok(()) => Ok(Self { _file: file }),
            Err(std::fs::TryLockError::WouldBlock) => {
                Err("Linekin GUI or CLI already owns this identity/session".into())
            }
            Err(error) => Err(error.to_string()),
        }
    }
}

pub fn interface_index(interface: &str) -> Result<u32, String> {
    #[cfg(unix)]
    {
        use std::ffi::CString;
        extern "C" {
            fn if_nametoindex(name: *const std::ffi::c_char) -> u32;
        }
        let name = CString::new(interface).map_err(|_| "invalid interface")?;
        let index = unsafe { if_nametoindex(name.as_ptr()) };
        return (index != 0)
            .then_some(index)
            .ok_or_else(|| format!("cannot read interface index for {interface}"));
    }
    #[cfg(windows)]
    {
        usb_transport::Manager::default()
            .resolve(interface)
            .map_err(|e| e.to_string())?
            .map(|link| link.ifindex)
            .ok_or_else(|| format!("cannot read interface index for {interface}"))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn owner_lock_excludes_a_second_owner_and_recovers_after_release() {
        let dir = std::env::temp_dir().join(format!("linekin-owner-test-{}", std::process::id()));
        let owner = super::OwnerLock::acquire(&dir).unwrap();
        assert!(super::OwnerLock::acquire(&dir).is_err());
        drop(owner);
        drop(super::OwnerLock::acquire(&dir).unwrap());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn trust_list_is_empty_when_user_has_no_trusted_peers() {
        let dir = std::env::temp_dir().join(format!(
            "linekin-cli-list-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(super::trust::list(&dir).unwrap().is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// Find an active USB link-local address, optionally waiting for a specific address.
pub fn interface_address(
    interface: &str,
    required: Option<std::net::Ipv6Addr>,
    timeout: Duration,
) -> Result<std::net::Ipv6Addr, String> {
    let until = std::time::Instant::now()
        .checked_add(timeout)
        .ok_or("invalid link timeout")?;
    loop {
        if let Some(address) = interface_list()?
            .into_iter()
            .find(|item| item.name == interface && item.active)
            .into_iter()
            .flat_map(|link| link.addresses)
            .filter_map(|address| {
                address
                    .split(['%', '/'])
                    .next()?
                    .parse::<std::net::Ipv6Addr>()
                    .ok()
            })
            .find(|address| {
                address.is_unicast_link_local() && required.is_none_or(|ip| ip == *address)
            })
        {
            return Ok(address);
        }
        let remaining = until.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return Err(format!(
                "USB interface {interface} has no matching active IPv6 link-local address"
            ));
        }
        std::thread::sleep(remaining.min(Duration::from_millis(500)));
    }
}

pub use usb_transport;
