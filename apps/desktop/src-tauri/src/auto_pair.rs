use crate::connection_trace::ConnectionTrace;
use serde::Serialize;
use std::{
    io,
    net::{Ipv6Addr, SocketAddrV6},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::Duration,
};
use tauri::Manager;

pub(crate) static PAIR_APPROVAL: OnceLock<Mutex<Option<std::sync::mpsc::SyncSender<bool>>>> =
    OnceLock::new();
struct ActiveResponder {
    endpoint: SocketAddrV6,
    stop: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<()>,
}
static RESPONDER: OnceLock<Mutex<Option<ActiveResponder>>> = OnceLock::new();

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    address: String,
    pin: String,
    trusted: bool,
}

#[tauri::command]
pub async fn discover_peers(
    app: tauri::AppHandle,
    interface: String,
    local: String,
) -> Result<Vec<Candidate>, String> {
    let trace = ConnectionTrace::discovery(&interface, &local, app.clone());
    trace.event("discovery_started", "started", None);
    let first = scan_once(app.clone(), interface.clone(), local.clone()).await;
    let result = match first {
        Err(first) if first.retry => {
            trace.event("retrying", "retrying", Some(&first.message));
            eprintln!("USB discovery retry: {}", first.message);
            tauri::async_runtime::spawn_blocking(|| std::thread::sleep(Duration::from_millis(350)))
                .await
                .map_err(|e| e.to_string())?;
            scan_once(app, interface.clone(), local.clone())
                .await
                .map_err(|second| {
                    format!("{}；刷新接口后重试失败：{}", first.message, second.message)
                })
        }
        other => other.map_err(|e| e.message),
    };
    match result {
        Ok(candidates) => {
            for candidate in &candidates {
                trace.candidate(
                    &interface,
                    &local,
                    &candidate.address,
                    &candidate.pin,
                    candidate.trusted,
                );
            }
            trace.event(
                "discovery_started",
                "succeeded",
                Some(&format!("candidate_count={}", candidates.len())),
            );
            Ok(candidates)
        }
        Err(error) => {
            trace.failure("failed", &error, true);
            Err(error)
        }
    }
}

struct ScanError {
    message: String,
    retry: bool,
}
impl From<String> for ScanError {
    fn from(message: String) -> Self {
        Self {
            message,
            retry: false,
        }
    }
}

fn socket_error(context: &str, error: io::Error) -> ScanError {
    use io::ErrorKind::*;
    let occupied = error.kind() == AddrInUse;
    let retry = matches!(
        error.kind(),
        AddrInUse
            | AddrNotAvailable
            | NetworkDown
            | NetworkUnreachable
            | HostUnreachable
            | Interrupted
    );
    let hint = if occupied {
        "（请检查该 UDP 端口的占用进程）"
    } else {
        ""
    };
    ScanError {
        message: format!("{context}：{error}{hint}"),
        retry,
    }
}

fn current_source(addresses: &[String], preferred: Ipv6Addr) -> Option<Ipv6Addr> {
    let mut available = addresses
        .iter()
        .filter_map(|s| s.split(['%', '/']).next()?.parse::<Ipv6Addr>().ok())
        .filter(Ipv6Addr::is_unicast_link_local);
    available
        .clone()
        .find(|ip| *ip == preferred)
        .or_else(|| available.next())
}

async fn scan_once(
    app: tauri::AppHandle,
    interface: String,
    local: String,
) -> Result<Vec<Candidate>, ScanError> {
    let preferred = local
        .parse::<Ipv6Addr>()
        .map_err(|_| "本地 IPv6 地址格式错误".to_owned())?;
    if !preferred.is_unicast_link_local() {
        return Err("需要链路本地 IPv6 地址".to_owned().into());
    }
    let link = crate::usb_link(interface.clone()).await?;
    let ip = link
        .filter(|l| l.active == Some(true) && l.interface == interface)
        .and_then(|l| current_source(&l.addresses, preferred))
        .ok_or_else(|| ScanError {
            message: format!("USB 链路未就绪 interface={interface} requested={preferred}"),
            retry: true,
        })?;
    tauri::async_runtime::spawn_blocking(move || -> Result<Vec<Candidate>, ScanError> {
        let index = interface_index(&interface)?;
        let endpoint = SocketAddrV6::new(ip, 0, 0, index);
        ensure_responder(&app, &interface, ip, index)?;
        let peers = link_core::discovery::discover(endpoint, link_core::discovery::DISCOVERY_PORT, Duration::from_secs(2))
            .map_err(|e| socket_error(&format!("扫描 USB IPv6 组播失败 interface={interface} requested={preferred} source={endpoint}"), e))?;
        let directory = crate::pairing_directory(&app)?;
        peers
            .into_iter()
            .map(|peer| {
                Ok(Candidate {
                    address: peer.endpoint.to_string(),
                    pin: peer.pin.to_string(),
                    trusted: crate::trust::contains(&directory, peer.pin)
                        .map_err(|e| e.to_string())?,
                })
            })
            .collect()
    })
    .await
    .map_err(|e| e.to_string())?
}

fn ensure_responder(
    app: &tauri::AppHandle,
    interface: &str,
    local: Ipv6Addr,
    index: u32,
) -> Result<(), ScanError> {
    let state = app.state::<crate::PairingControl>();
    if state.0.lock().map_err(|e| e.to_string())?.is_none() {
        crate::pairing_pin(app.clone(), app.state::<crate::PairingControl>())?;
    }
    let identity = state
        .0
        .lock()
        .map_err(|e| e.to_string())?
        .clone()
        .ok_or_else(|| "本机配对身份尚未就绪".to_owned())?;
    let endpoint = SocketAddrV6::new(local, link_core::discovery::DISCOVERY_PORT, 0, index);
    let mut slot = RESPONDER
        .get_or_init(|| Mutex::new(None))
        .lock()
        .map_err(|e| e.to_string())?;
    if slot
        .as_ref()
        .is_some_and(|r| r.endpoint == endpoint && !r.thread.is_finished())
    {
        return Ok(());
    }
    if let Some(old) = slot.take() {
        old.stop.store(true, Ordering::Release);
        let _ = old.thread.join();
    }
    let mut responder =
        link_core::discovery::DiscoveryResponder::bind(endpoint, 42791, identity.pin()).map_err(
            |e| {
                socket_error(
                    &format!("启动 USB 发现应答器失败 interface={interface} endpoint={endpoint}"),
                    e,
                )
            },
        )?;
    let stop = Arc::new(AtomicBool::new(false));
    let signal = Arc::clone(&stop);
    let thread = std::thread::spawn(move || {
        while !signal.load(Ordering::Acquire) {
            if let Err(e) = responder.respond_once(Duration::from_millis(250)) {
                eprintln!("USB discovery responder {endpoint}: {e}");
                break;
            }
        }
    });
    *slot = Some(ActiveResponder {
        endpoint,
        stop,
        thread,
    });
    Ok(())
}

#[cfg(unix)]
pub(crate) fn interface_index(interface: &str) -> Result<u32, String> {
    use std::ffi::CString;
    extern "C" {
        fn if_nametoindex(name: *const std::ffi::c_char) -> u32;
    }
    let name = CString::new(interface).map_err(|_| "无效网络接口")?;
    let index = unsafe { if_nametoindex(name.as_ptr()) };
    (index != 0)
        .then_some(index)
        .ok_or_else(|| "无法获取 USB 接口索引".into())
}
#[cfg(windows)]
pub(crate) fn interface_index(_interface: &str) -> Result<u32, String> {
    Err("Windows IPv6 自动发现暂不可用".into())
}
#[cfg(not(any(unix, windows)))]
pub(crate) fn interface_index(_interface: &str) -> Result<u32, String> {
    Err("此平台暂不支持自动发现".into())
}

#[tauri::command]
pub fn approve_pairing(approved: bool) -> Result<(), String> {
    let sender = PAIR_APPROVAL
        .get_or_init(|| Mutex::new(None))
        .lock()
        .map_err(|e| e.to_string())?
        .take()
        .ok_or("当前没有等待确认的配对")?;
    sender.send(approved).map_err(|_| "配对确认已超时".into())
}

#[cfg(test)]
mod scan_tests {
    use super::*;
    #[test]
    fn classifies_responder_bind_errors_and_preserves_diagnostics() {
        let socket = std::net::UdpSocket::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let occupied = std::net::UdpSocket::bind(socket.local_addr().unwrap()).unwrap_err();
        let os_detail = occupied.to_string();
        let err = socket_error("UDP 43951", occupied);
        assert!(err.retry && err.message.contains(&os_detail) && err.message.contains("43951"));
        assert!(socket_error("bind", io::ErrorKind::AddrNotAvailable.into()).retry);
        assert!(!socket_error("bind", io::ErrorKind::PermissionDenied.into()).retry);
    }
    #[test]
    fn refreshes_stale_source_on_selected_interface() {
        let old = "fe80::1".parse().unwrap();
        let new = "fe80::2".parse().unwrap();
        let addresses = vec!["2001:db8::1".into(), "fe80::2%en4/64".into()];
        assert_eq!(current_source(&addresses, old), Some(new));
        let mut multiple = addresses;
        multiple.push("fe80::1/64".into());
        assert_eq!(current_source(&multiple, old), Some(old));
        assert_eq!(current_source(&["192.0.2.1/24".into()], old), None);
    }
}
