//! GUI and CLI use the same transport lease and temporary IPv4 baseline.
//! Only the application decides when to retry failed rollback.
use usb_transport::{Manager, Session, Start};

#[derive(Default)]
pub struct DirectLink {
    selected: Option<Box<dyn Session>>,
    #[cfg(target_os = "linux")]
    baseline: platform_net::TapBaseline,
}
impl DirectLink {
    pub fn matches(&mut self, name: &str, index: u32) -> bool {
        self.selected
            .as_mut()
            .and_then(|s| s.status().ok().flatten())
            .is_some_and(|l| l.interface == name && l.ifindex == index)
    }

    /// The desktop passes the TAP generation from the last UI snapshot.
    pub fn select(&mut self, name: &str, tap_index: Option<u32>) -> Result<(), String> {
        let manager = Manager::default();
        let link = manager
            .resolve(name)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("USB interface {name} is unavailable"))?;
        if tap_index.is_some_and(|i| !link.userspace_tap() || i != link.ifindex) {
            return Err(format!("USB interface {name} changed"));
        }
        if self.matches(name, link.ifindex) {
            return Ok(());
        }
        self.clear()?;
        let session = manager
            .start(Start::Existing(&link))
            .map_err(|e| e.to_string())?;
        #[cfg(target_os = "linux")]
        if link.userspace_tap() {
            self.baseline
                .select(
                    &platform_net::LinuxNetworkManager::new(),
                    name,
                    link.ifindex,
                )
                .map_err(|e| e.to_string())?;
        }
        self.selected = Some(session);
        Ok(())
    }
    pub fn clear(&mut self) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        self.baseline
            .clear(&platform_net::LinuxNetworkManager::new())
            .map_err(|e| e.to_string())?;
        if let Some(lease) = self.selected.as_mut() {
            lease.stop().map_err(|e| e.to_string())?;
        }
        self.selected = None;
        Ok(())
    }
}
