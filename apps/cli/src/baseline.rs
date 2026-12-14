//! Preserve CLI retry behaviour while sharing link ownership with the desktop.
#[derive(Default)]
pub struct Baseline(linekin_core::DirectLink);

impl Baseline {
    pub fn select(&mut self, interface: &str) -> Result<(), String> {
        self.0.select(interface, None)
    }

    pub fn clear(&mut self) {
        while let Err(error) = self.0.clear() {
            eprintln!("IPv4 baseline rollback retry: {error}");
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    }
}
