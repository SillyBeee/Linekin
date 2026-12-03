#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::process::Command;

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct DeviceStatus {
    hostname: Option<String>,
    os: &'static str,
    architecture: &'static str,
    version: &'static str,
}

#[tauri::command]
async fn device_status() -> Result<DeviceStatus, String> {
    let hostname = tauri::async_runtime::spawn_blocking(local_hostname)
        .await
        .map_err(|error| error.to_string())?;
    Ok(DeviceStatus {
        hostname,
        os: std::env::consts::OS,
        architecture: std::env::consts::ARCH,
        version: env!("CARGO_PKG_VERSION"),
    })
}

fn local_hostname() -> Option<String> {
    let mut command = Command::new("hostname");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let output = command.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let name = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!name.is_empty()).then_some(name)
}

#[derive(serde::Serialize)]
struct UsbLink {
    interface: String,
    active: Option<bool>,
    addresses: Vec<String>,
}

#[cfg(target_os = "macos")]
fn parse_usb_link(interface: &str, output: &str) -> UsbLink {
    let mut link = UsbLink {
        interface: interface.to_owned(),
        active: None,
        addresses: Vec::new(),
    };
    for line in output.lines() {
        let mut fields = line.split_whitespace();
        match (fields.next(), fields.next()) {
            (Some("status:"), Some("active")) => link.active = Some(true),
            (Some("status:"), Some("inactive")) => link.active = Some(false),
            (Some("inet" | "inet6"), Some(address)) => link.addresses.push(address.to_owned()),
            _ => {}
        }
    }
    link
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::parse_usb_link;

    #[test]
    fn reads_usb_addresses_and_distinguishes_inactive_link() {
        let link = parse_usb_link("en3", "\tinet6 fe80::1%en3 prefixlen 64\n\tinet 169.254.1.2 netmask 0xffff0000\n\tstatus: active\n");
        assert_eq!(link.active, Some(true));
        assert_eq!(link.addresses, ["fe80::1%en3", "169.254.1.2"]);
        let inactive = parse_usb_link("en3", "\tstatus: inactive\n");
        assert_eq!(inactive.active, Some(false));
        assert!(inactive.addresses.is_empty());
    }
}

#[cfg(target_os = "macos")]
fn validate_mac_usb_interface(interface: &str) -> Result<(), String> {
    let valid_name = interface.strip_prefix("en").is_some_and(|suffix| {
        !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
    });
    if !valid_name {
        return Err("无效的 macOS 网络接口".into());
    }
    let ports = Command::new("/usr/sbin/networksetup")
        .arg("-listallhardwareports")
        .output()
        .map_err(|error| error.to_string())?;
    if !ports.status.success() {
        return Err("无法读取 macOS 硬件端口".into());
    }
    let text = String::from_utf8_lossy(&ports.stdout);
    let label = format!("Hardware Port: Ethernet Adapter ({interface})");
    let device = format!("Device: {interface}");
    if text
        .lines()
        .zip(text.lines().skip(1))
        .any(|(a, b)| a == label && b == device)
    {
        Ok(())
    } else {
        Err("请选择 macOS 的 USB 虚拟以太网接口".into())
    }
}

#[tauri::command]
async fn linux_usb_interfaces() -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        platform_net::LinuxNetworkManager::new()
            .interfaces()
            .map(|interfaces| {
                interfaces
                    .into_iter()
                    .map(|interface| interface.name)
                    .collect()
            })
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn usb_link(interface: String) -> Result<Option<UsbLink>, String> {
    #[cfg(target_os = "macos")]
    {
        tauri::async_runtime::spawn_blocking(move || {
            let interface = interface.as_str();
            validate_mac_usb_interface(interface)?;
            let output = Command::new("/sbin/ifconfig")
                .arg(interface)
                .output()
                .map_err(|error| error.to_string())?;
            if !output.status.success() {
                return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
            }
            Ok(Some(parse_usb_link(
                interface,
                &String::from_utf8_lossy(&output.stdout),
            )))
        })
        .await
        .map_err(|error| error.to_string())?
    }
    #[cfg(target_os = "linux")]
    {
        tauri::async_runtime::spawn_blocking(move || {
            let interfaces = platform_net::LinuxNetworkManager::new()
                .interfaces()
                .map_err(|error| error.to_string())?;
            Ok(interfaces
                .into_iter()
                .find(|candidate| candidate.name == interface)
                .map(|candidate| UsbLink {
                    interface: candidate.name,
                    active: match candidate.operstate.as_str() {
                        "up" => Some(true),
                        "down" | "lowerlayerdown" => Some(false),
                        _ if !candidate.addresses.is_empty() => Some(true),
                        _ => None,
                    },
                    addresses: candidate.addresses,
                }))
        })
        .await
        .map_err(|error| error.to_string())?
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = interface;
        Ok(None)
    }
}

#[tauri::command]
async fn reset_usb_dhcp(interface: String) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        static OPERATION: std::sync::Mutex<()> = std::sync::Mutex::new(());
        tauri::async_runtime::spawn_blocking(move || {
            let _guard = OPERATION.try_lock().map_err(|_| "已有 DHCP 操作正在运行")?;
            validate_mac_usb_interface(&interface)?;
            let result = Command::new("/usr/bin/osascript")
                .args([
                    "-e",
                    &format!(r#"do shell script "/usr/sbin/ipconfig set {interface} NONE && /usr/sbin/ipconfig set {interface} DHCP" with administrator privileges"#),
                ])
                .output()
                .map_err(|error| error.to_string())?;
            if result.status.success() {
                Ok(())
            } else {
                Err(String::from_utf8_lossy(&result.stderr).trim().to_owned())
            }
        })
        .await
        .map_err(|error| error.to_string())?
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = interface;
        Err("此平台暂不支持重置 USB DHCP".into())
    }
}

#[derive(Default)]
struct NetworkControl(std::sync::Mutex<Option<platform_net::NetworkSession>>);

#[tauri::command]
async fn linux_network_mode(
    app: tauri::AppHandle,
    interface: String,
    mode: String,
) -> Result<(), String> {
    use platform_net::{LinuxNetworkManager, NetworkMode};
    use tauri::Manager;
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<NetworkControl>();
        let mut session = state.0.try_lock().map_err(|_| "已有网络操作正在运行")?;
        if mode == "restore" {
            if let Some(current) = session.as_mut() {
                if current.interface() != interface {
                    return Err("请选择正在管理的 USB 接口".into());
                }
                current.rollback().map_err(|error| error.to_string())?;
                *session = None;
            }
            return Ok(());
        }
        let mode = match mode.as_str() {
            "direct" => NetworkMode::Direct,
            "share" => NetworkMode::Share,
            "receive" => NetworkMode::Receive,
            _ => return Err("未知的网络模式".into()),
        };
        if session
            .as_ref()
            .is_some_and(|current| current.interface() != interface)
        {
            return Err("请先恢复原配置，再切换接口".into());
        }
        if session.is_none() {
            *session = Some(
                LinuxNetworkManager::new()
                    .begin(&interface)
                    .map_err(|error| error.to_string())?,
            );
        }
        session
            .as_mut()
            .expect("session initialized")
            .apply(mode)
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[derive(Default)]
struct PairingControl(
    std::sync::Mutex<Option<std::sync::Arc<link_core::pairing::PairingIdentity>>>,
);

#[tauri::command]
fn pairing_pin(state: tauri::State<'_, PairingControl>) -> Result<String, String> {
    let mut slot = state.0.lock().map_err(|error| error.to_string())?;
    if slot.is_none() {
        *slot = Some(std::sync::Arc::new(
            link_core::pairing::PairingIdentity::generate().map_err(|error| error.to_string())?,
        ));
    }
    Ok(slot.as_ref().unwrap().pin().to_string())
}

#[derive(serde::Serialize)]
struct PeerDetails {
    name: String,
    platform: String,
    address: String,
}

#[tauri::command]
async fn pair_peer(
    app: tauri::AppHandle,
    interface: String,
    local: String,
    remote: String,
    pin: String,
    listen: bool,
) -> Result<PeerDetails, String> {
    use link_core::pairing::{pair_connect, DeviceInfo, PairingListener};
    use std::{net::SocketAddr, time::Duration};
    use tauri::Manager;
    let link = usb_link(interface)
        .await?
        .filter(|link| link.active == Some(true))
        .ok_or("USB 链路未激活")?;
    tauri::async_runtime::spawn_blocking(move || {
        let local: SocketAddr = local.parse().map_err(|_| "本地地址格式错误")?;
        let remote: SocketAddr = remote.parse().map_err(|_| "对端地址格式错误")?;
        let allowed = |address: SocketAddr| match address.ip() {
            std::net::IpAddr::V4(ip) => ip.is_link_local(),
            std::net::IpAddr::V6(ip) => ip.is_unicast_link_local(),
        };
        if !allowed(local) || !allowed(remote) || local.port() == 0 || remote.port() == 0 {
            return Err("请使用直连接口的链路本地 IP 和端口".into());
        }
        if !link.addresses.iter().any(|address| {
            address
                .split(['/', '%'])
                .next()
                .and_then(|ip| ip.parse::<std::net::IpAddr>().ok())
                == Some(local.ip())
        }) {
            return Err("本机地址不属于选中的 USB 接口".into());
        }
        let pin = pin.trim().parse().map_err(|_| "对端指纹格式错误")?;
        let state = app.state::<PairingControl>();
        let identity = state
            .0
            .lock()
            .map_err(|error| error.to_string())?
            .clone()
            .ok_or("请先生成本机指纹")?;
        let info = DeviceInfo {
            name: local_hostname().unwrap_or_else(|| "Linekin".into()),
            platform: std::env::consts::OS.into(),
        };
        let timeout = Duration::from_secs(30);
        let peer = if listen {
            PairingListener::bind(local, remote.ip())
                .and_then(|listener| listener.accept(timeout, &identity, pin, &info))
        } else {
            pair_connect(
                {
                    let mut source = local;
                    source.set_port(0);
                    source
                },
                remote,
                timeout,
                &identity,
                pin,
                &info,
            )
        }
        .map_err(|error| error.to_string())?;
        Ok(PeerDetails {
            name: peer.info.name,
            platform: peer.info.platform,
            address: peer.endpoint.ip().to_string(),
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
fn open_mac_sharing() -> Result<(), String> {
    if !cfg!(target_os = "macos") {
        return Err("此操作仅适用于 macOS".into());
    }
    let status = Command::new("/usr/bin/open")
        .arg("x-apple.systempreferences:com.apple.Sharing-Settings.extension")
        .status()
        .map_err(|error| error.to_string())?;
    status
        .success()
        .then_some(())
        .ok_or_else(|| "无法打开共享设置".into())
}

fn main() {
    tauri::Builder::default()
        .manage(NetworkControl::default())
        .manage(PairingControl::default())
        .invoke_handler(tauri::generate_handler![
            device_status,
            usb_link,
            reset_usb_dhcp,
            linux_network_mode,
            pairing_pin,
            pair_peer,
            open_mac_sharing,
            linux_usb_interfaces
        ])
        .build(tauri::generate_context!())
        .expect("failed to build Linekin")
        .run(|app, event| {
            use tauri::Manager;
            if let tauri::RunEvent::ExitRequested { api, .. } = event {
                let state = app.state::<NetworkControl>();
                if let Ok(mut session) = state.0.try_lock() {
                    if let Some(current) = session.as_mut() {
                        if let Err(error) = current.rollback() {
                            eprintln!("USB network restore failed: {error}");
                            api.prevent_exit();
                            return;
                        }
                        *session = None;
                    }
                } else {
                    api.prevent_exit();
                };
            }
        });
}
