#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::process::Command;

#[derive(Default)]
struct CloseToTrayPreference(std::sync::atomic::AtomicBool);

impl CloseToTrayPreference {
    fn enabled(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct UiPreferencesFile {
    #[serde(default = "default_close_to_tray")]
    close_to_tray: bool,
}

fn default_close_to_tray() -> bool { true }

fn ui_preferences_path(app: &tauri::AppHandle) -> Result<std::path::PathBuf, String> {
    use tauri::Manager;
    Ok(app.path().app_config_dir().map_err(|error| error.to_string())?.join("preferences.json"))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn load_close_to_tray(app: &tauri::AppHandle) -> bool {
    ui_preferences_path(app)
        .ok()
        .and_then(|path| std::fs::read(path).ok())
        .and_then(|data| serde_json::from_slice::<UiPreferencesFile>(&data).ok())
        .map(|preferences| preferences.close_to_tray)
        .unwrap_or(true)
}

#[tauri::command]
fn close_to_tray_enabled(state: tauri::State<'_, CloseToTrayPreference>) -> bool {
    state.enabled()
}

#[tauri::command]
fn set_close_to_tray_enabled(
    app: tauri::AppHandle,
    state: tauri::State<'_, CloseToTrayPreference>,
    enabled: bool,
) -> Result<bool, String> {
    let path = ui_preferences_path(&app)?;
    let parent = path.parent().ok_or("设置路径无父目录")?;
    std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let bytes = serde_json::to_vec(&UiPreferencesFile { close_to_tray: enabled })
        .map_err(|error| error.to_string())?;
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, bytes).map_err(|error| error.to_string())?;
    if let Err(error) = std::fs::rename(&temp, &path) {
        let _ = std::fs::remove_file(&temp);
        return Err(error.to_string());
    }
    state.0.store(enabled, std::sync::atomic::Ordering::SeqCst);
    Ok(enabled)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn show_main_window(app: &tauri::AppHandle) {
    use tauri::Manager;
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        #[cfg(target_os = "linux")]
        linux_activation::present_x11(&window);
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn setup_desktop_tray(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    use tauri::{Emitter, Manager};
    use tauri::menu::{Menu, MenuItem};
    use tauri::tray::TrayIconBuilder;
    #[cfg(target_os = "linux")]
    use tauri::tray::{MouseButton, MouseButtonState, TrayIconEvent};

    let [show_label, hide_label, connect_label, quit_label] = TRAY_ZH;
    let show = MenuItem::with_id(app, "show", show_label, true, None::<&str>)?;
    let hide = MenuItem::with_id(app, "hide", hide_label, true, None::<&str>)?;
    let connect = MenuItem::with_id(app, "connect", connect_label, true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", quit_label, true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &hide, &connect, &quit])?;
    let icon = app.default_window_icon().cloned().ok_or("缺少 Linekin 应用图标")?;
    let builder = TrayIconBuilder::new()
        .icon(icon)
        .tooltip("Linekin")
        .menu(&menu)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "show" => show_main_window(app),
            "hide" => {
                use tauri::Manager;
                if let Some(window) = app.get_webview_window("main") {
                    finish_hide(&window.as_ref().window(), true);
                }
            }
            "connect" => {
                show_main_window(app);
                let _ = app.emit("tray-open-connection", ());
            }
            // ExitRequested performs the same network rollback as closing the app.
            "quit" => app.exit(0),
            _ => {}
        });
    #[cfg(target_os = "linux")]
    let builder = builder.on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        });
    let tray = builder.build(app)?;
    app.manage(TrayLabels([show, hide, connect, quit]));
    app.manage(tray);
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn handle_desktop_window_event(window: &tauri::Window, event: &tauri::WindowEvent) {
    use tauri::Manager;
    if window.label() != "main" {
        return;
    }
    if let tauri::WindowEvent::CloseRequested { api, .. } = event {
        let session = window.try_state::<tray_runtime::TraySession>();
        if !tray_runtime::intercept_close(
            window.state::<CloseToTrayPreference>().enabled(),
            session.as_deref(),
        ) {
            return;
        }
        api.prevent_close();
        #[cfg(target_os = "macos")]
        finish_hide(window, true);
        #[cfg(target_os = "linux")]
        {
            use std::sync::atomic::Ordering;
            let session = session.expect("tray session checked above");
            if session.checking_host.swap(true, Ordering::AcqRel) {
                return;
            }
            let window = window.clone();
            gio::glib::MainContext::default().spawn_from_within(move || async move {
                let has_host = tray_runtime::linux::host_available().await;
                if window.state::<CloseToTrayPreference>().enabled() {
                    finish_hide(&window, has_host);
                }
                window.state::<tray_runtime::TraySession>().checking_host.store(false, Ordering::Release);
            });
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn finish_hide(window: &tauri::Window, has_host: bool) {
    use tauri::Emitter;
    if let Err(message) = tray_runtime::hide_if_recoverable(has_host, || window.hide()) {
        eprintln!("{message}");
        let _ = window.emit("tray-warning", message);
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod tray_runtime;

mod autostart;
mod trust { pub use linekin_core::trust::*; }

#[cfg(any(target_os = "linux", target_os = "macos"))]
struct TrayLabels([tauri::menu::MenuItem<tauri::Wry>; 4]);

const TRAY_ZH: [&str; 4] = ["显示窗口", "隐藏窗口", "打开连接页面", "退出应用"];

#[tauri::command]
fn set_tray_language(app: tauri::AppHandle, language: String) -> Result<(), String> {
    let labels = match language.as_str() {
        "zh" => TRAY_ZH,
        "en" => ["Show Window", "Hide Window", "Open Connection Page", "Quit Linekin"],
        _ => return Err("Unsupported language".into()),
    };
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use tauri::Manager;
        if let Some(menu) = app.try_state::<TrayLabels>() {
            for (item, label) in menu.0.iter().zip(labels) {
                item.set_text(label).map_err(|error| error.to_string())?;
            }
        }
    }
    Ok(())
}

use linekin_core::hardware;

#[tauri::command]
async fn system_details() -> Result<hardware::SystemDetails, String> {
    tauri::async_runtime::spawn_blocking(hardware::collect_system_details)
        .await
        .map_err(|error| error.to_string())
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct DeviceStatus {
    hostname: Option<String>,
    os: &'static str,
    distro_id: Option<String>,
    distro_like: Vec<String>,
    architecture: &'static str,
    version: &'static str,
}

#[tauri::command]
async fn device_status() -> Result<DeviceStatus, String> {
    let hostname = tauri::async_runtime::spawn_blocking(local_hostname)
        .await
        .map_err(|error| error.to_string())?;
    let release = hardware::linux_release();
    Ok(DeviceStatus {
        distro_id: release.get("ID").cloned(),
        distro_like: release.get("ID_LIKE").into_iter().flat_map(|value| value.split_whitespace().map(str::to_owned)).collect(),
        hostname,
        os: std::env::consts::OS,
        architecture: std::env::consts::ARCH,
        version: env!("CARGO_PKG_VERSION"),
    })
}

use hardware::local_hostname;

#[derive(serde::Serialize)]
struct UsbLink {
    #[serde(rename = "userspaceTap")]
    userspace_tap: bool,
    #[serde(rename = "tapIndex")]
    tap_index: Option<u32>,
    #[serde(rename = "nmManaged")]
    nm_managed: Option<bool>,
    interface: String,
    active: Option<bool>,
    addresses: Vec<String>,
}

#[cfg(target_os = "macos")]
fn parse_usb_link(interface: &str, output: &str) -> UsbLink {
    let mut link = UsbLink {
        userspace_tap: false,
        tap_index: None,
        nm_managed: None,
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
    if mac_usb_interfaces()?.iter().any(|name| name == interface) {
        Ok(())
    } else {
        Err("请选择 macOS 的 USB 虚拟以太网接口".into())
    }
}

#[cfg(target_os = "macos")]
fn mac_usb_interfaces() -> Result<Vec<String>, String> {
    let ports = Command::new("/usr/sbin/networksetup")
        .arg("-listallhardwareports")
        .output()
        .map_err(|error| error.to_string())?;
    if !ports.status.success() {
        return Err("无法读取 macOS 硬件端口".into());
    }
    let text = String::from_utf8_lossy(&ports.stdout);
    Ok(text.lines().zip(text.lines().skip(1)).filter_map(|(label, device)| {
        let name = device.strip_prefix("Device: ")?;
        let suffix = name.strip_prefix("en")?;
        (!suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit())
            && label == format!("Hardware Port: Ethernet Adapter ({name})")).then(|| name.to_owned())
    }).collect())
}

#[tauri::command]
async fn usb_interfaces() -> Result<Vec<String>, String> {
    #[cfg(target_os = "macos")]
    { tauri::async_runtime::spawn_blocking(mac_usb_interfaces).await.map_err(|e| e.to_string())? }
    #[cfg(target_os = "linux")]
    { linux_usb_interfaces().await }
    #[cfg(windows)]
    {
        tauri::async_runtime::spawn_blocking(|| {
            Ok(linekin_core::interface_list()?.into_iter().map(|link| link.name).collect())
        }).await.map_err(|error| error.to_string())?
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    { Ok(Vec::new()) }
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
                    userspace_tap: candidate.userspace_tap,
                    tap_index: candidate.tap_index,
                    nm_managed: candidate.nm_managed,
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
    #[cfg(windows)]
    {
        tauri::async_runtime::spawn_blocking(move || {
            Ok(linekin_core::interface_list()?.into_iter().find(|link| link.name == interface)
                .map(|link| UsbLink {
                    interface: link.name,
                    active: Some(link.active),
                    addresses: link.addresses,
                    userspace_tap: false,
                    tap_index: None,
                    nm_managed: None,
                }))
        }).await.map_err(|error| error.to_string())?
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        let _ = interface;
        Ok(None)
    }
}

#[tauri::command]
async fn reset_usb_dhcp(app: tauri::AppHandle, interface: String) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        tauri::async_runtime::spawn_blocking(move || {
            use tauri::Manager;
            let state = app.state::<NetworkControl>();
            let owners = state.owners()?;
            if owners.sharing.as_ref().is_some_and(|s| s.interface == interface) { return Err("USB 接口正由协同共享管理".into()); }
            validate_mac_usb_interface(&interface)?;
            let status = Command::new("/sbin/ifconfig")
                .arg("-a")
                .output()
                .map_err(|error| error.to_string())?;
            if !status.status.success() {
                return Err("无法确认 USB 接口是否正在供网".into());
            }
            if String::from_utf8_lossy(&status.stdout).lines().any(|line| {
                let mut fields = line.split_whitespace();
                fields.next() == Some("member:") && fields.next() == Some(interface.as_str())
            }) {
                return Err("USB 接口正在桥接，请先关闭互联网共享".into());
            }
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
        let _ = (app, interface);
        Err("此平台暂不支持重置 USB DHCP".into())
    }
}

#[derive(Default)]
struct NetworkControl(std::sync::Mutex<NetworkOwners>, std::sync::atomic::AtomicU8);
#[derive(Default)]
struct NetworkOwners {
    baseline: platform_net::TapBaseline,
    manual: Option<platform_net::NetworkSession>,
    sharing: Option<ManagedSharing>,
}
struct ManagedSharing {
    handle: sharing_session::SharingHandle,
    interface: String,
    local: std::net::SocketAddr,
    remote: std::net::SocketAddr,
    pin: link_core::pairing::CertificatePin,
}
impl NetworkControl {
    fn owners(&self) -> Result<std::sync::MutexGuard<'_, NetworkOwners>, String> {
        let guard = self.0.lock().map_err(|e| e.to_string())?;
        if self.1.load(std::sync::atomic::Ordering::SeqCst) != 0 {
            return Err("正在恢复网络并退出".into());
        }
        Ok(guard)
    }
}
#[cfg(target_os = "macos")]
mod mac_supplier;
mod sharing_session;
mod connection_trace;

fn supplier_capability() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    static CHECK: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();
    #[cfg(target_os = "macos")]
    {
        return CHECK
            .get_or_init(|| mac_supplier::supplier_availability().map(|_| ()))
            .clone();
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok(())
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
enum SharingModeDto {
    Direct,
    LocalShares,
    PeerShares,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct SharingRequestDto {
    id: String,
    role: &'static str,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct SharingStatusDto {
    peer_profile: Option<serde_json::Value>,
    connected: bool,
    disconnected: bool,
    reconnecting: bool,
    mode: SharingModeDto,
    request: Option<SharingRequestDto>,
    awaiting_approval: bool,
    last_error: Option<String>,
    restoring: bool,
    rollback_error: Option<String>,
    supplier_available: bool,
    supplier_unavailable_reason: Option<String>,
    peer_pin: Option<String>,
    interface: Option<String>,
    listening: bool,
    connection_attempts: u64,
    last_connected_at: Option<u64>,
    attempt_id: Option<String>,
}

fn request_id_string(id: sharing_session::SessionRequestId) -> String {
    let side = match id.wire.origin {
        link_core::sharing::Side::Dialer => "d",
        link_core::sharing::Side::Listener => "l",
    };
    format!("{}:{side}:{}", id.generation, id.wire.sequence)
}

#[tauri::command]
async fn sharing_status(app: tauri::AppHandle) -> Result<SharingStatusDto, String> {
    let capability = supplier_capability();
    tauri::async_runtime::spawn_blocking(move || {
        use tauri::Manager;
        let supplier_available = capability.is_ok();
        let supplier_unavailable_reason = capability.err();
        let state = app.state::<NetworkControl>();
        let owners = state.owners()?;
        let slot = &owners.sharing;
        let Some(managed) = slot.as_ref() else {
            return Ok(SharingStatusDto {
                peer_profile: None,
                connected: false,
                disconnected: false,
                reconnecting: false,
                mode: SharingModeDto::Direct,
                request: None,
                awaiting_approval: false,
                last_error: None,
                restoring: false,
                rollback_error: None,
                supplier_available,
                supplier_unavailable_reason,
                peer_pin: None,
                interface: None,
                listening: false,
                connection_attempts: 0,
                last_connected_at: None,
                attempt_id: None,
            });
        };
        let status = managed.handle.status().map_err(|e| e.to_string())?;
        let mode = match status.mode {
            sharing_session::SessionMode::Direct => SharingModeDto::Direct,
            sharing_session::SessionMode::LocalShares => SharingModeDto::LocalShares,
            sharing_session::SessionMode::PeerShares => SharingModeDto::PeerShares,
        };
        let request = status.request.map(|(id, role)| SharingRequestDto {
            id: request_id_string(id),
            role: match role {
                link_core::sharing::Role::Supplier => "supplier",
                link_core::sharing::Role::Receiver => "receiver",
            },
        });
        let peer_profile = status.peer_info.and_then(|profile| {
            let details: hardware::SystemDetails = serde_json::from_value(profile.details?).ok()?;
            Some(serde_json::json!({"pin": managed.pin.to_string(), "name": profile.name, "platform": profile.platform, "details": details}))
        });
        Ok(SharingStatusDto {
            peer_profile,
            connected: status.connected,
            disconnected: status.disconnected,
            reconnecting: status.reconnecting,
            mode,
            request,
            awaiting_approval: status.awaiting_approval,
            last_error: status.last_error,
            restoring: status.restoring,
            rollback_error: status.rollback_error,
            supplier_available,
            supplier_unavailable_reason,
            peer_pin: Some(managed.pin.to_string()),
            interface: Some(managed.interface.clone()),
            listening: status.listening,
            connection_attempts: status.connection_attempts,
            last_connected_at: status.last_connected_at,
            attempt_id: status.attempt_id,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn sharing_request(app: tauri::AppHandle, role: String) -> Result<String, String> {
    let role = match role.as_str() {
        "supplier" => link_core::sharing::Role::Supplier,
        "receiver" => link_core::sharing::Role::Receiver,
        _ => return Err("未知的共享角色".into()),
    };
    if role == link_core::sharing::Role::Supplier {
        if let Err(reason) = supplier_capability() {
            return Err(format!("macOS supplier 不可用：{reason}"));
        }
    }
    tauri::async_runtime::spawn_blocking(move || {
        use tauri::Manager;
        let state = app.state::<NetworkControl>();
        let owners = state.owners()?;
        let slot = &owners.sharing;
        slot.as_ref()
            .ok_or("请先配对 USB 对端")?
            .handle
            .request(role)
            .map(|id| request_id_string(id))
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn sharing_approve(
    app: tauri::AppHandle,
    id: String,
    role: String,
    approved: bool,
) -> Result<(), String> {
    let role = match role.as_str() {
        "supplier" => link_core::sharing::Role::Supplier,
        "receiver" => link_core::sharing::Role::Receiver,
        _ => return Err("未知的共享角色".into()),
    };
    tauri::async_runtime::spawn_blocking(move || {
        use tauri::Manager;
        let state = app.state::<NetworkControl>();
        let owners = state.owners()?;
        let slot = &owners.sharing;
        let managed = slot.as_ref().ok_or("请先配对 USB 对端")?;
        let status = managed.handle.status().map_err(|e| e.to_string())?;
        let (request_id, _) = status
            .request
            .filter(|(_, pending_role)| *pending_role == role)
            .ok_or("没有匹配的共享审批请求")?;
        if request_id_string(request_id) != id || !status.awaiting_approval {
            return Err("共享审批编号已过期".into());
        }
        if approved && role == link_core::sharing::Role::Supplier {
            if let Err(reason) = supplier_capability() {
                managed
                    .handle
                    .approve(request_id, role, false)
                    .map_err(|e| e.to_string())?;
                return Err(format!("supplier helper 不可用：{reason}"));
            }
        }
        managed
            .handle
            .approve(request_id, role, approved)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn sharing_cancel(app: tauri::AppHandle, id: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        use tauri::Manager;
        let state = app.state::<NetworkControl>();
        let owners = state.owners()?;
        let slot = &owners.sharing;
        let managed = slot.as_ref().ok_or("请先配对 USB 对端")?;
        let status = managed.handle.status().map_err(|e| e.to_string())?;
        let (request_id, _) = status.request.ok_or("没有活动的共享请求")?;
        if request_id_string(request_id) != id {
            return Err("共享请求编号已过期".into());
        }
        managed.handle.cancel(request_id).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn linux_tap_baseline(
    app: tauri::AppHandle,
    interface: Option<String>,
    index: Option<u32>,
) -> Result<(), String> {
    use tauri::Manager;
    tauri::async_runtime::spawn_blocking(move || {
        let control = app.state::<NetworkControl>();
        let mut owners = control.owners()?;
        if let (Some(name), Some(i)) = (&interface, index) {
            if owners.baseline.matches(name, i) {
                return Ok(());
            }
        }
        if owners.manual.is_some() {
            return Err("请先恢复手动网络配置".into());
        }
        if let Some(sharing) = &owners.sharing {
            let status = sharing.handle.status().map_err(|e| e.to_string())?;
            if status.mode != sharing_session::SessionMode::Direct
                || status.request.is_some()
                || status.restoring
                || status.rollback_error.is_some()
            {
                return Err("请先停止共享，再切换直连接口".into());
            }
        }
        let nm = platform_net::LinuxNetworkManager::new();
        match (interface, index) {
            (Some(name), Some(i)) => owners.baseline.select(&nm, &name, i),
            (None, None) => owners.baseline.clear(&nm),
            _ => return Err("无效 TAP 接口代号".into()),
        }
        .map_err(|error| error.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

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
        let mut owners = state.owners()?;
        if owners
            .sharing
            .as_ref()
            .is_some_and(|s| s.interface == interface)
        {
            return Err("此 USB 接口由配对的协同共享会话管理".into());
        }
        let session = &mut owners.manual;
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
    std::sync::Mutex<Option<serde_json::Value>>,
);

mod auto_pair;
#[cfg(target_os = "linux")]
mod linux_activation;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod headless;

fn pairing_directory(app: &tauri::AppHandle) -> Result<std::path::PathBuf, String> {
    use tauri::Manager;
    if let Some(path) = std::env::var_os("LINEKIN_DATA_DIR") {
        return Ok(path.into());
    }
    app.path().app_local_data_dir().map_err(|e| e.to_string())
}

#[tauri::command]
fn pairing_pin(
    app: tauri::AppHandle,
    state: tauri::State<'_, PairingControl>,
) -> Result<String, String> {
    let mut slot = state.0.lock().map_err(|error| error.to_string())?;
    if let Some(identity) = slot.as_ref() {
        return Ok(identity.pin().to_string());
    }
    let directory = pairing_directory(&app)?;
    let identity = production_identity(&directory)?;
    let pin = identity.pin().to_string();
    *slot = Some(std::sync::Arc::new(identity));
    Ok(pin)
}

fn production_identity(
    directory: &std::path::Path,
) -> Result<link_core::pairing::PairingIdentity, String> {
    linekin_core::production_identity(directory)
}

#[derive(serde::Serialize)]
struct PeerDetails {
    name: String,
    platform: String,
    address: String,
    pin: String,
    trusted: bool,
    details: Option<serde_json::Value>,
}

#[tauri::command]
fn cached_peer_profile(state: tauri::State<'_, PairingControl>) -> Option<serde_json::Value> {
    state.1.lock().ok().and_then(|profile| profile.clone())
}

#[tauri::command]
fn clear_cached_peer_profile(app: tauri::AppHandle) -> Result<(), String> {
    use tauri::Manager;
    {
        let control = app.state::<PairingControl>();
        let mut profile = control.1.lock().map_err(|error| error.to_string())?;
        *profile = None;
    }
    let state = app.state::<NetworkControl>();
    let mut owners = state.owners()?;
    if let Some(sharing) = owners.sharing.take() {
        sharing.handle.stop().map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn pairing_audit(event: &'static str) {
    if std::env::var_os("LINEKIN_SHARING_TRACE").as_deref() == Some(std::ffi::OsStr::new("1")) {
        use std::io::Write;
        let _ = writeln!(std::io::stderr().lock(), "linekin-pairing pid={} {event}", std::process::id());
    }
}

#[tauri::command]
fn pairing_sas_displayed() { pairing_audit("sas_displayed"); }

fn remember_first_use(approved: bool, remember: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    if !approved { return Err("首次配对尚未明确批准".into()); }
    remember()?;
    pairing_audit("trust_written");
    Ok(())
}

#[cfg(test)]
#[test]
fn unapproved_first_use_cannot_write_trust() {
    assert!(remember_first_use(false, || panic!("unapproved trust write")).is_err());
    let mut wrote = false;
    remember_first_use(true, || { wrote = true; Ok(()) }).unwrap();
    assert!(wrote);
}

#[tauri::command]
async fn pair_peer(
    app: tauri::AppHandle,
    interface: String,
    local: String,
    remote: String,
    pin: String,
    listen: bool,
    trusted_only: Option<bool>,
) -> Result<PeerDetails, String> {
    use tauri::Manager;
    let local_pin = pairing_pin(app.clone(), app.state::<PairingControl>()).ok();
    let trace = connection_trace::ConnectionTrace::new(
        Some(&interface), Some(&local), Some(&remote), local_pin.as_deref(), Some(&pin),
    ).with_app(app.clone());
    trace.event("pairing_started", "started", Some(if listen { "listener" } else { "dialer" }));
    let result = pair_peer_inner(app, interface, local, remote, pin, listen, trusted_only, trace.clone()).await;
    if let Err(error) = &result { trace.failure("failed", error, true); }
    result
}

async fn pair_peer_inner(
    app: tauri::AppHandle,
    interface: String,
    local: String,
    remote: String,
    pin: String,
    listen: bool,
    trusted_only: Option<bool>,
    trace: connection_trace::ConnectionTrace,
) -> Result<PeerDetails, String> {
    use link_core::pairing::{pair_connect, pair_connect_first_use, DeviceInfo, PairingListener};
    use std::{net::SocketAddr, time::Duration};
    use tauri::Emitter;
    use tauri::Manager;
    let link = usb_link(interface.clone())
        .await?
        .filter(|link| link.active == Some(true))
        .ok_or("USB 链路未激活")?;
    trace.event("link_ready", "succeeded", Some(&format!("addresses={}", link.addresses.join(","))));
    trace.endpoints(None, Some(remote.parse().map_err(|_| "invalid peer endpoint")?));
    tauri::async_runtime::spawn_blocking(move || {
        let parse_endpoint = |value: &str, port: u16| -> Result<SocketAddr, String> {
            if let Ok(ip) = value.parse::<std::net::Ipv6Addr>() {
                if !ip.is_unicast_link_local() {
                    return Err("请使用 USB 链路本地 IPv6 地址".into());
                }
                return Ok(std::net::SocketAddrV6::new(
                    ip,
                    port,
                    0,
                    auto_pair::interface_index(&interface)?,
                )
                .into());
            }
            value.parse().map_err(|_| "网络地址格式错误".into())
        };
        let mut local: SocketAddr = parse_endpoint(&local, 42791)?;
        let remote: SocketAddr = parse_endpoint(&remote, 42791)?;
        trace.endpoints(Some(local), Some(remote));
        let allowed = |address: SocketAddr| match address.ip() {
            std::net::IpAddr::V4(ip) => ip.is_link_local(),
            std::net::IpAddr::V6(ip) => ip.is_unicast_link_local(),
        };
        let index = auto_pair::interface_index(&interface)?;
        for address in [local, remote] {
            if let SocketAddr::V6(v6) = address {
                if v6.scope_id() != index {
                    return Err("地址不属于选中的 USB 接口".into());
                }
            }
        }
        if !allowed(local)
            || !allowed(remote)
            || remote.port() == 0
            || (listen && local.port() == 0)
        {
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
        let mut hardware = hardware::collect_system_details();
        hardware.usb_ipv4 = link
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
        let local_details = serde_json::to_value(hardware).map_err(|error| error.to_string())?;
        let info = DeviceInfo {
            name: local_hostname().unwrap_or_else(|| "Linekin".into()),
            platform: std::env::consts::OS.into(),
            details: Some(local_details),
        };
        let timeout = Duration::from_secs(30);
        let directory = pairing_directory(&app)?;
        let known = trust::contains(&directory, pin).map_err(|error| error.to_string())?;
        pairing_audit(if known { "trusted=true" } else { "trusted=false" });
        trace.event("pairing_started", "started", Some(if known { "trusted_refresh" } else { "first_use" }));
        if trusted_only == Some(true) && !known {
            return Err("自动连接需要已记住的设备".into());
        }
        let first_use = !known;
        let approval = auto_pair::PAIR_APPROVAL.get_or_init(|| std::sync::Mutex::new(None));
        let confirm = if first_use {
            let (sender, receiver) = std::sync::mpsc::sync_channel(1);
            let mut pending = approval.lock().map_err(|error| error.to_string())?;
            if pending.is_some() {
                return Err("已有配对等待确认".into());
            }
            *pending = Some(sender);
            Some(receiver)
        } else {
            None
        };
        let confirm_app = app.clone();
        let callback_trace = trace.clone();
        let mut explicitly_approved = false;
        let approved = &mut explicitly_approved;
        let accept_code = move |code: &str| -> std::io::Result<bool> {
            if let Some(receiver) = confirm {
                confirm_app
                    .emit("pairing-comparison-code", code)
                    .map_err(std::io::Error::other)?;
                callback_trace.event("approval_required", "waiting", None);
                pairing_audit("sas_emitted");
                match receiver.recv_timeout(Duration::from_secs(30)) {
                    Ok(decision) => {
                        *approved = decision;
                        callback_trace.event("approval_completed", if decision { "succeeded" } else { "cancelled" }, None);
                        pairing_audit(if decision { "approved" } else { "rejected" });
                        Ok(decision)
                    }
                    Err(e) => {
                        callback_trace.failure("approval_required", &e.to_string(), true);
                        pairing_audit(if matches!(e, std::sync::mpsc::RecvTimeoutError::Timeout) {
                            "approval_timeout"
                        } else {
                            "approval_disconnected"
                        });
                        Err(std::io::Error::other(e))
                    }
                }
            } else {
                Ok(true)
            }
        };
        let profile_timeout = if first_use {
            timeout
        } else {
            Duration::from_secs(25)
        };
        let paired = if listen {
            PairingListener::bind(local, remote.ip()).and_then(|listener| {
                if first_use {
                    listener.accept_first_use(profile_timeout, &identity, Some(pin), &info, accept_code)
                } else {
                    listener.accept(profile_timeout, &identity, pin, &info)
                }
            })
        } else {
            local.set_port(0);
            if first_use {
                pair_connect_first_use(local, remote, profile_timeout, &identity, pin, &info, accept_code)
            } else {
                pair_connect(local, remote, profile_timeout, &identity, pin, &info)
            }
        };
        if first_use {
            if let Ok(mut pending) = approval.lock() { *pending = None; }
        }
        let paired = match paired {
            Ok(peer) => {
                trace.event("pairing_authenticated", "succeeded", None);
                Some(peer)
            }
            Err(error) if first_use => return Err(error.to_string()),
            Err(error) => {
                trace.failure("pairing_authenticated", &format!("trusted_profile_refresh_unavailable: {error}"), true);
                pairing_audit("trusted_profile_refresh_unavailable");
                eprintln!("trusted profile refresh skipped: {error}");
                None
            }
        };
        let endpoint = paired.as_ref().map_or(remote, |peer| {
            pairing_audit("protocol_success");
            peer.endpoint
        });
        if first_use {
            remember_first_use(explicitly_approved, || trust::remember(&directory, pin).map_err(|e| e.to_string()))?;
            trace.event("trust_saved", "succeeded", None);
        }
        let peer_details = paired.as_ref().and_then(|peer| peer.info.details.clone())
            .and_then(|value| serde_json::from_value::<hardware::SystemDetails>(value).ok())
            .and_then(|details| serde_json::to_value(details).ok());
        if let Some(authenticated_peer) = &paired {
            let profile = serde_json::json!({
                "name": authenticated_peer.info.name,
                "platform": authenticated_peer.info.platform,
                "address": authenticated_peer.endpoint.to_string(),
                "pin": pin.to_string(),
                "trusted": true,
                "details": peer_details.clone(),
            });
            *app.state::<PairingControl>().1.lock().map_err(|error| error.to_string())? = Some(profile);
        }

        let mut sharing_local = local;
        sharing_local.set_port(0);
        let expected_peer = endpoint.ip();
        let mut endpoint = endpoint;
        endpoint.set_port(sharing_session::SHARING_PORT);
        let connect_to = (identity.pin().to_string() < pin.to_string()).then_some(endpoint);
        let network = app.state::<NetworkControl>();
        let mut owners = network.owners()?;
        if !owners.sharing.as_ref().is_some_and(|old| {
            old.interface == interface
                && old.local == sharing_local
                && old.remote == endpoint
                && old.pin == pin
                && old.handle.status().is_ok()
        }) {
            if let Some(session) = owners.manual.as_mut() {
                if session.interface() == interface {
                    session
                        .rollback()
                        .map_err(|e| format!("恢复 USB 网络配置失败：{e}"))?;
                    owners.manual = None;
                }
            }
            if let Some(old) = &owners.sharing {
                old.handle
                    .stop_for_replacement()
                    .map_err(|e| format!("旧共享会话未能恢复：{e}"))?;
                owners.sharing = None;
            }
            let handle = sharing_session::start(sharing_session::Config {
                local_profile: Some(info.clone()),
                local: sharing_local,
                expected_peer,
                connect_to,
                interface: interface.clone(),
                identity,
                trusted_pin: pin,
                trace: Some(std::sync::Arc::new(trace.clone())),
            })
            .map_err(|e| format!("启动协同供网通道失败：{e}"))?;
            owners.sharing = Some(ManagedSharing {
                handle,
                interface,
                local: sharing_local,
                remote: endpoint,
                pin,
            });
        }
        let cached_name = peer_details.as_ref().and_then(|data| data.get("hostname")).and_then(serde_json::Value::as_str);
        let cached_platform = peer_details.as_ref().and_then(|data| data.get("os")).and_then(serde_json::Value::as_str);
        Ok(PeerDetails {
            name: paired.as_ref().map(|peer| peer.info.name.as_str()).or(cached_name).unwrap_or("已信任设备").to_owned(),
            platform: paired.as_ref().map(|peer| peer.info.platform.as_str()).or(cached_platform).unwrap_or_default().to_owned(),
            address: endpoint.to_string(),
            pin: pin.to_string(),
            trusted: true,
            details: peer_details,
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
    #[cfg(target_os = "macos")]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--receiver-renew-broker")) {
        let args: Vec<_> = std::env::args().collect();
        if args.len() != 3 { std::process::exit(2); }
        if let Err(error) = mac_supplier::run_authorization_broker(&args[2], "unused", true) {
            eprintln!("receiver renewal broker: {error}");
            std::process::exit(1);
        }
        return;
    }

    #[cfg(target_os = "macos")]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--supplier-authorization-broker")) {
        let args: Vec<_> = std::env::args().collect();
        if args.len() != 4 { std::process::exit(2); }
        if let Err(error) = mac_supplier::run_authorization_broker(&args[2], &args[3], false) {
            eprintln!("supplier authorization broker: {error}");
            std::process::exit(1);
        }
        return;
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--headless-sharing")) {
        if let Err(error) = headless::run() {
            eprintln!("ERROR {error}");
            std::process::exit(1);
        }
        return;
    }
    #[cfg(target_os = "linux")]
    let activation = match linux_activation::acquire() {
        Ok(Some(listener)) => Some(listener),
        Ok(None) => return,
        Err(error) => {
            eprintln!("Linekin activation unavailable: {error}");
            None
        }
    };
    tauri::Builder::default()
        .manage(NetworkControl::default())
        .manage(PairingControl::default())
        .manage(CloseToTrayPreference(std::sync::atomic::AtomicBool::new(true)))
        .on_window_event(|window, event| {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            handle_desktop_window_event(window, event);
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            let _ = (window, event);
        })
        .setup(move |_app| {
            use tauri::Manager;
            let owner = linekin_core::OwnerLock::acquire(&pairing_directory(_app.handle())?)?;
            _app.manage(owner);
            #[cfg(target_os = "linux")]
            if let Some(listener) = activation {
                linux_activation::listen(listener, _app.handle().clone())?;
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            {
                let enabled = load_close_to_tray(&_app.handle());
                _app.state::<CloseToTrayPreference>()
                    .0
                    .store(enabled, std::sync::atomic::Ordering::SeqCst);
                match setup_desktop_tray(_app) {
                    Ok(()) => { _app.manage(tray_runtime::TraySession::new()); }
                    Err(error) => eprintln!("Linekin tray unavailable; using normal window close: {error}"),
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            device_status,
            system_details,
            usb_link,
            reset_usb_dhcp,
            linux_network_mode,
            linux_tap_baseline,
            pairing_pin,
            cached_peer_profile,
            clear_cached_peer_profile,
            pair_peer,
            sharing_status,
            sharing_request,
            sharing_approve,
            sharing_cancel,
            auto_pair::approve_pairing,
            pairing_sas_displayed,
            autostart::autostart_enabled,
            autostart::set_autostart_enabled,
            set_tray_language,
            close_to_tray_enabled,
            set_close_to_tray_enabled,
            open_mac_sharing,
            linux_usb_interfaces,
            usb_interfaces,
            auto_pair::discover_peers
        ])
        .build(tauri::generate_context!())
        .expect("failed to build Linekin")
        .run(|app, event| {
            use tauri::Manager;
            #[cfg(target_os = "macos")]
            if matches!(event, tauri::RunEvent::Reopen { .. }) {
                show_main_window(app);
            }
            if let tauri::RunEvent::ExitRequested { api, code, .. } = event {
                use std::sync::atomic::Ordering::SeqCst;
                let state = app.state::<NetworkControl>();
                if state.1.load(SeqCst) == 2 {
                    return;
                }
                api.prevent_exit();
                if state.1.compare_exchange(0, 1, SeqCst, SeqCst).is_err() {
                    return;
                }
                let app = app.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    let state = app.state::<NetworkControl>();
                    let restored = (|| -> Result<(), String> {
                        let mut owners = state.0.lock().map_err(|e| e.to_string())?;
                        if let Some(sharing) = &owners.sharing {
                            sharing.handle.stop().map_err(|e| e.to_string())?;
                            owners.sharing = None;
                        }
                        if let Some(session) = owners.manual.as_mut() {
                            session.rollback().map_err(|e| e.to_string())?;
                            owners.manual = None;
                        }
                        owners
                            .baseline
                            .clear(&platform_net::LinuxNetworkManager::new())
                            .map_err(|e| e.to_string())?;
                        Ok(())
                    })();
                    match restored {
                        Ok(()) => {
                            state.1.store(2, SeqCst);
                            app.exit(code.unwrap_or(0));
                        }
                        Err(error) => {
                            eprintln!("USB network restore failed: {error}");
                            state.1.store(0, SeqCst);
                        }
                    }
                });
            }
        });
}
