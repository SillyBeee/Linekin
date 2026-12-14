//! USB inventory and ownership. Network configuration lives in platform-net.
mod backend;
pub mod backends;
mod manager;
mod types;
pub use backend::{Session, Start, UsbBackend};
pub use manager::Manager;
pub use types::{Backend, Link, NativeInfo, Role};

#[derive(serde::Serialize)]
pub struct Controller {
    pub port: String,
    pub state: Option<String>,
    pub function: Option<String>,
}
pub fn controllers() -> Vec<Controller> {
    #[cfg(target_os = "linux")]
    {
        let mut entries = Vec::new();
        if let Ok(dir) = std::fs::read_dir("/sys/class/udc") {
            for entry in dir.flatten() {
                let read = |k: &str| {
                    std::fs::read_to_string(entry.path().join(k))
                        .ok()
                        .map(|s| s.trim().to_owned())
                };
                entries.push(Controller {
                    port: entry.file_name().to_string_lossy().into_owned(),
                    state: read("state"),
                    function: read("function"),
                });
            }
        }
        entries.sort_by(|a, b| a.port.cmp(&b.port));
        entries
    }
    #[cfg(not(target_os = "linux"))]
    Vec::new()
}
