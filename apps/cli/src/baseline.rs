//! Own the temporary NetworkManager baseline for the selected userspace TAP.

#[derive(Default)]
pub struct Baseline {
    #[cfg(target_os = "linux")]
    lease: platform_net::TapBaseline,
}

impl Baseline {
    pub fn select(&mut self, interface: &str) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        {
            let manager = platform_net::LinuxNetworkManager::new();
            let link = manager
                .interfaces()
                .map_err(|error| error.to_string())?
                .into_iter()
                .find(|link| link.name == interface)
                .ok_or_else(|| format!("USB interface {interface} is unavailable"))?;
            if let Some(index) = link.tap_index {
                self.lease
                    .select(&manager, interface, index)
                    .map_err(|error| error.to_string())?;
            }
        }
        #[cfg(not(target_os = "linux"))]
        let _ = interface;
        Ok(())
    }

    pub fn clear(&mut self) {
        #[cfg(target_os = "linux")]
        loop {
            match self.lease.clear(&platform_net::LinuxNetworkManager::new()) {
                Ok(()) => break,
                Err(error) => {
                    eprintln!("IPv4 baseline rollback retry: {error}");
                    std::thread::sleep(std::time::Duration::from_secs(1));
                }
            }
        }
    }
}
