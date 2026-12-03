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

fn main() {
    tauri::Builder::default()
        .manage(Connection::default())
        .invoke_handler(tauri::generate_handler![device_status])
        .run(tauri::generate_context!())
        .expect("failed to run Linekin");
}
