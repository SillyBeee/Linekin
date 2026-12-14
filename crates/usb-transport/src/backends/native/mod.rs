use crate::{Backend, Link, Role, UsbBackend};
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(windows)]
mod windows;

pub struct Native;
impl UsbBackend for Native {
    fn kind(&self) -> Backend {
        Backend::Native
    }
    fn probe(&self) -> std::io::Result<Vec<Link>> {
        #[cfg(target_os = "linux")]
        return linux::probe();
        #[cfg(target_os = "macos")]
        return macos::probe();
        #[cfg(windows)]
        return windows::adapters()
            .map_err(std::io::Error::other)
            .map(|items| {
                items
                    .into_iter()
                    .filter(|a| a.index != 0)
                    .map(|a| Link {
                        interface: a.name,
                        ifindex: a.index,
                        physical_port: String::new(),
                        role: Role::Unknown,
                        backend: Backend::Native,
                        native: Some(crate::NativeInfo {
                            adapter_id: Some(a.guid),
                            active: Some(a.active),
                            addresses: a.addresses,
                        }),
                    })
                    .collect()
            });
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        Ok(Vec::new())
    }
}
