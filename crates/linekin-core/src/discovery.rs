use link_core::{
    discovery::{DiscoveredPeer, DiscoveryResponder, DISCOVERY_PORT},
    pairing::CertificatePin,
};
use std::{
    net::{Ipv6Addr, SocketAddrV6},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex, OnceLock,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

struct Active {
    endpoint: SocketAddrV6,
    stop: std::sync::Arc<AtomicBool>,
    thread: JoinHandle<()>,
}
static RESPONDER: OnceLock<Mutex<Option<Active>>> = OnceLock::new();
pub fn ensure_responder(
    interface: &str,
    local: Ipv6Addr,
    pin: CertificatePin,
) -> std::io::Result<()> {
    let idx = crate::interface_index(interface).map_err(std::io::Error::other)?;
    let endpoint = SocketAddrV6::new(local, DISCOVERY_PORT, 0, idx);
    let slot = RESPONDER.get_or_init(|| Mutex::new(None));
    let mut guard = slot
        .lock()
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    if guard
        .as_ref()
        .is_some_and(|r| r.endpoint == endpoint && !r.thread.is_finished())
    {
        return Ok(());
    }
    if let Some(old) = guard.take() {
        old.stop.store(true, Ordering::Release);
        let _ = old.thread.join();
    }
    let mut responder = DiscoveryResponder::bind(endpoint, crate::pairing::PAIRING_PORT, pin)?;
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let thread = thread::spawn(move || {
        while !flag.load(Ordering::Acquire) {
            if let Err(e) = responder.respond_once(Duration::from_millis(250)) {
                eprintln!("Linekin discovery responder: {e}");
                break;
            }
        }
    });
    *guard = Some(Active {
        endpoint,
        stop,
        thread,
    });
    Ok(())
}
pub fn discover(
    interface: &str,
    local: Ipv6Addr,
    timeout: Duration,
) -> Result<Vec<DiscoveredPeer>, String> {
    if !local.is_unicast_link_local() {
        return Err("expected a local IPv6 link-local address".into());
    }
    let idx = crate::interface_index(interface)?;
    link_core::discovery::discover(SocketAddrV6::new(local, 0, 0, idx), DISCOVERY_PORT, timeout)
        .map_err(|e| e.to_string())
}
