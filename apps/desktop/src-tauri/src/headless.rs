use crate::sharing_session::{Config, SharingHandle, SHARING_PORT};
use link_core::{pairing::CertificatePin, sharing::Role};
use std::{
    env,
    io::{self, BufRead, Write},
    net::{Ipv6Addr, SocketAddrV6},
    path::PathBuf,
    sync::Arc,
};

const HELP: &str = "--headless-sharing pin\n--headless-sharing INTERFACE LOCAL_V6%ZONE PEER_V6%ZONE LOCAL_PIN PEER_PIN\nstdin: status | request supplier|receiver | approve ID supplier|receiver yes|no | cancel ID | stop\nZONE names or numeric indices refer to this computer. LINEKIN_DATA_DIR overrides the production identity directory.";

fn directory() -> Result<PathBuf, String> {
    if let Some(dir) = env::var_os("LINEKIN_DATA_DIR") {
        return Ok(dir.into());
    }
    let home = PathBuf::from(env::var_os("HOME").ok_or("HOME is unset")?);
    #[cfg(target_os = "macos")]
    let base = home.join("Library/Application Support");
    #[cfg(target_os = "linux")]
    let base = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".local/share"));
    Ok(base.join("app.linekin.desktop"))
}

fn endpoint(value: &str, interface: &str, index: u32) -> Result<SocketAddrV6, String> {
    let (ip, zone) = value
        .rsplit_once('%')
        .ok_or("expected fe80::address%interface")?;
    if zone != interface && zone.parse::<u32>() != Ok(index) {
        return Err("scope does not match local USB interface".into());
    }
    let ip: Ipv6Addr = ip.parse().map_err(|_| "invalid IPv6 address")?;
    if !ip.is_unicast_link_local() {
        return Err("expected link-local IPv6".into());
    }
    Ok(SocketAddrV6::new(ip, SHARING_PORT, 0, index))
}

fn role(text: &str) -> Result<Role, String> {
    match text {
        "supplier" => Ok(Role::Supplier),
        "receiver" => Ok(Role::Receiver),
        _ => Err("expected supplier or receiver".into()),
    }
}
fn dispatch(h: &SharingHandle, line: &str) -> Result<String, String> {
    let fields: Vec<_> = line.split_whitespace().collect();
    match fields.as_slice() {
        ["status"] => {
            let status = h.status().map_err(|e| e.to_string())?;
            let request = status
                .request
                .map(|(id, role)| format!("{}:{role:?}", crate::request_id_string(id)))
                .unwrap_or_else(|| "none".into());
            Ok(format!(
                "connected={} mode={:?} request={request} awaitingApproval={} lastError={:?} rollbackError={:?} restoring={}",
                status.connected, status.mode, status.awaiting_approval, status.last_error, status.rollback_error, status.restoring,
            ))
        }
        ["request", requested] => h
            .request(role(requested)?)
            .map(crate::request_id_string)
            .map_err(|e| e.to_string()),
        ["approve", id, requested, decision] => {
            let approved = match *decision {
                "yes" => true,
                "no" => false,
                _ => return Err("expected yes or no".into()),
            };
            let requested = role(requested)?;
            let status = h.status().map_err(|e| e.to_string())?;
            let (current, _) = status
                .request
                .filter(|(current, role)| {
                    crate::request_id_string(*current) == *id && *role == requested
                })
                .ok_or("stale ID or role")?;
            h.approve(current, requested, approved)
                .map_err(|e| e.to_string())?;
            Ok("approved decision recorded".into())
        }
        ["cancel", id] => {
            let status = h.status().map_err(|e| e.to_string())?;
            let (current, _) = status
                .request
                .filter(|(current, _)| crate::request_id_string(*current) == *id)
                .ok_or("stale ID")?;
            h.cancel(current).map_err(|e| e.to_string())?;
            Ok("cancel requested".into())
        }
        _ => Err("unknown command or invalid arguments".into()),
    }
}

pub fn run() -> Result<(), String> {
    let args: Vec<_> = env::args().skip(2).collect();
    if args.is_empty() || args == ["--help"] {
        println!("{HELP}");
        return Ok(());
    }
    let directory = directory()?;
    if args == ["pin"] {
        println!("{}", crate::production_identity(&directory)?.pin());
        return Ok(());
    }
    let [interface, local, peer, own, other] = args.as_slice() else {
        return Err(HELP.into());
    };
    let own: CertificatePin = own.parse().map_err(|e: io::Error| e.to_string())?;
    let other: CertificatePin = other.parse().map_err(|e: io::Error| e.to_string())?;
    let identity = Arc::new(crate::production_identity(&directory)?);
    if identity.pin() != own || own == other {
        return Err("local pin mismatch or peer pin equals local pin".into());
    }
    if !crate::trust::contains(&directory, other).map_err(|e| e.to_string())? {
        return Err("unknown peer pin: pair this device in Linekin first".into());
    }
    let index = crate::auto_pair::interface_index(interface)?;
    let local = endpoint(local, interface, index)?;
    let peer = endpoint(peer, interface, index)?;
    let link = tauri::async_runtime::block_on(crate::usb_link(interface.to_owned()))?
        .ok_or("USB link missing")?;
    if local.ip() == peer.ip()
        || !link.addresses.iter().any(|s| {
            s.split(['%', '/'])
                .next()
                .and_then(|a| a.parse::<Ipv6Addr>().ok())
                == Some(*local.ip())
        })
    {
        return Err("local USB address mismatch".into());
    }
    let h = SharingHandle::start(Config {
        local_profile: None,
        local: local.into(),
        expected_peer: (*peer.ip()).into(),
        connect_to: (own.to_string() < other.to_string()).then_some(peer.into()),
        interface: interface.to_owned(),
        identity,
        trusted_pin: other,
        trace: None,
    })
    .map_err(|e| e.to_string())?;
    let result = std::thread::scope(|scope| -> io::Result<()> {
        let mut approval: Option<std::thread::ScopedJoinHandle<'_, io::Result<()>>> = None;
        emit("READY")?;
        for line in io::stdin().lock().lines() {
            let line = line?;
            if line.trim() == "status" {
                let pending = approval.as_ref().is_some_and(|task| !task.is_finished());
                reply(dispatch(&h, &line).map(|s| format!("{s} approvalPending={pending}")))?;
                continue;
            }
            if let Some(task) = approval.take() {
                task.join()
                    .map_err(|_| io::Error::other("approval task panicked"))??;
            }
            if line.split_whitespace().next() == Some("approve") {
                let handle = &h;
                approval = Some(scope.spawn(move || reply(dispatch(handle, &line))));
            } else if line.trim() == "stop" {
                match h.stop() {
                    Ok(()) => return emit("OK stopped"),
                    Err(e) => emit(&format!("ERR {e}"))?,
                }
            } else {
                reply(dispatch(&h, &line))?;
            }
        }
        Ok(())
    });
    // EOF or a broken stdout still owns rollback. Retain the handle until it restores.
    while h.status().is_ok() {
        if let Err(e) = h.stop() {
            eprintln!("rollback retry: {e}");
            std::thread::sleep(std::time::Duration::from_secs(1));
        } else {
            break;
        }
    }
    result.map_err(|e| e.to_string())
}

fn emit(line: &str) -> io::Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "{line}")?;
    out.flush()
}

fn reply(result: Result<String, String>) -> io::Result<()> {
    match result {
        Ok(value) => emit(&format!("OK {value}")),
        Err(error) => emit(&format!("ERR {error}")),
    }
}
