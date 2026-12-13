//! Shared identity, trust, interface inspection and process ownership for GUI and CLI.

pub mod discovery;
pub mod hardware;
pub mod pairing;
pub mod sharing_session;
pub mod trust;
#[cfg(windows)]
mod windows_net;
#[cfg(windows)]
mod windows_sharing;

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

/// Enumerate available USB network interfaces without creating a Tauri runtime.
pub fn interface_list() -> Result<Vec<InterfaceInfo>, String> {
    #[cfg(target_os = "linux")]
    {
        return platform_net::LinuxNetworkManager::new()
            .interfaces()
            .map(|items| {
                items
                    .into_iter()
                    .map(|i| InterfaceInfo {
                        name: i.name,
                        active: match i.operstate.as_str() {
                            "up" => true,
                            "down" | "lowerlayerdown" => false,
                            _ => !i.addresses.is_empty(),
                        },
                        addresses: i.addresses,
                        userspace_tap: i.userspace_tap,
                        nm_managed: i.nm_managed,
                    })
                    .collect()
            })
            .map_err(|e| e.to_string());
    }
    #[cfg(target_os = "macos")]
    {
        let output = std::process::Command::new("/usr/sbin/networksetup")
            .arg("-listallhardwareports")
            .output()
            .map_err(|e| e.to_string())?;
        if !output.status.success() {
            return Err("无法读取 macOS 硬件端口".into());
        }
        let mut items = Vec::new();
        let mut label: Option<String> = None;
        let mut device: Option<String> = None;
        let flush =
            |label: &Option<String>, device: &Option<String>, items: &mut Vec<InterfaceInfo>| {
                if let (Some(label), Some(name)) = (label, device) {
                    if label == &format!("Ethernet Adapter ({name})") {
                        let output = std::process::Command::new("/sbin/ifconfig")
                            .arg(name)
                            .output()
                            .ok();
                        let body = output
                            .as_ref()
                            .filter(|o| o.status.success())
                            .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
                            .unwrap_or_default();
                        let active = body.lines().any(|l| l.trim() == "status: active");
                        let addresses = body
                            .lines()
                            .filter_map(|l| {
                                let x = l.trim();
                                x.strip_prefix("inet ")
                                    .or_else(|| x.strip_prefix("inet6 "))
                                    .map(|v| v.split_whitespace().next().unwrap_or("").to_owned())
                            })
                            .filter(|a| !a.is_empty())
                            .collect();
                        items.push(InterfaceInfo {
                            name: name.clone(),
                            active,
                            addresses,
                            userspace_tap: false,
                            nm_managed: None,
                        });
                    }
                }
            };
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            if line.is_empty() {
                flush(&label, &device, &mut items);
                label = None;
                device = None;
            } else if let Some(v) = line.strip_prefix("Hardware Port: ") {
                label = Some(v.to_owned())
            } else if let Some(v) = line.strip_prefix("Device: ") {
                device = Some(v.to_owned())
            }
        }
        flush(&label, &device, &mut items);
        return Ok(items);
    }
    #[cfg(target_os = "windows")]
    {
        Ok(windows_net::adapters()?
            .into_iter()
            .map(Into::into)
            .collect())
    }
}
#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InterfaceInfo {
    pub name: String,
    pub active: bool,
    pub addresses: Vec<String>,
    pub userspace_tap: bool,
    pub nm_managed: Option<bool>,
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
        windows_net::adapters()?
            .into_iter()
            .find(|adapter| adapter.name == interface && adapter.index != 0)
            .map(|adapter| adapter.index)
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
