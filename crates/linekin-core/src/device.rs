//! CLI and desktop share one interface inventory. USB ownership stays in usb-transport.
use usb_transport::{Backend, Manager};

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InterfaceInfo {
    pub name: String,
    pub active: bool,
    pub addresses: Vec<String>,
    pub userspace_tap: bool,
    pub nm_managed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend: Option<Backend>,
    // Preserve the desktop's distinction between unknown and inactive.
    #[serde(skip)]
    pub link_state: Option<bool>,
    #[serde(skip)]
    pub tap_index: Option<u32>,
}

pub fn interface_list() -> Result<Vec<InterfaceInfo>, String> {
    #[cfg(target_os = "linux")]
    {
        let items = platform_net::LinuxNetworkManager::new()
            .interfaces()
            .map_err(|e| e.to_string())?;
        Ok(items
            .into_iter()
            .map(|i| {
                let link_state = match i.operstate.as_str() {
                    "up" => Some(true),
                    "down" | "lowerlayerdown" => Some(false),
                    _ if !i.addresses.is_empty() => Some(true),
                    _ => None,
                };
                InterfaceInfo {
                    name: i.name,
                    active: link_state.unwrap_or(false),
                    link_state,
                    addresses: i.addresses,
                    userspace_tap: i.userspace_tap,
                    tap_index: i.tap_index,
                    nm_managed: i.nm_managed,
                    backend: Some(i.transport.backend),
                }
            })
            .collect())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let links = Manager::default().probe().map_err(|e| e.to_string())?;
        Ok(links
            .into_iter()
            .filter_map(|link| {
                let info = link.native?;
                Some(InterfaceInfo {
                    name: link.interface,
                    active: info.active.unwrap_or(false),
                    link_state: info.active,
                    addresses: info.addresses,
                    userspace_tap: false,
                    tap_index: None,
                    nm_managed: None,
                    backend: Some(link.backend),
                })
            })
            .collect())
    }
}

pub fn usb_inspect() -> Result<serde_json::Value, String> {
    let links = Manager::default().probe().map_err(|e| e.to_string())?;
    Ok(serde_json::json!({"links":links,"controllers":usb_transport::controllers()}))
}
