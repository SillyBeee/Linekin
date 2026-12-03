#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use link_core::Connection;
use std::process::Command;

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct DeviceStatus {
    hostname: Option<String>,
    os: &'static str,
    architecture: &'static str,
    version: &'static str,
    connection: &'static str,
}

#[tauri::command]
async fn device_status(state: tauri::State<'_, Connection>) -> Result<DeviceStatus, String> {
    let connection = match state.inner() {
        Connection::Disconnected => "disconnected",
        Connection::Pairing => "pairing",
        Connection::Paired(_) => "paired",
    };
    let hostname = tauri::async_runtime::spawn_blocking(local_hostname)
        .await
        .map_err(|error| error.to_string())?;
    Ok(DeviceStatus {
        hostname,
        os: std::env::consts::OS,
        architecture: std::env::consts::ARCH,
        version: env!("CARGO_PKG_VERSION"),
        connection,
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
    interface: &'static str,
    active: Option<bool>,
    addresses: Vec<String>,
}

#[cfg(target_os = "macos")]
fn parse_usb_link(interface: &'static str, output: &str) -> UsbLink {
    let mut link = UsbLink {
        interface,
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

#[tauri::command]
async fn usb_link() -> Result<Option<UsbLink>, String> {
    #[cfg(target_os = "macos")]
    {
        tauri::async_runtime::spawn_blocking(|| {
            let interface = "en3";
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
    #[cfg(not(target_os = "macos"))]
    Ok(None)
}

#[tauri::command]
async fn reset_usb_dhcp() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        static OPERATION: std::sync::Mutex<()> = std::sync::Mutex::new(());
        tauri::async_runtime::spawn_blocking(|| {
            let _guard = OPERATION.try_lock().map_err(|_| "已有 DHCP 操作正在运行")?;
            let result = Command::new("/usr/bin/osascript")
                .args([
                    "-e",
                    r#"do shell script "/usr/sbin/ipconfig set en3 NONE && /usr/sbin/ipconfig set en3 DHCP" with administrator privileges"#,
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
    Err("此平台暂不支持重置 USB DHCP".into())
}

fn main() {
    tauri::Builder::default()
        .manage(Connection::default())
        .invoke_handler(tauri::generate_handler![
            device_status,
            usb_link,
            reset_usb_dhcp
        ])
        .run(tauri::generate_context!())
        .expect("failed to run Linekin");
}
