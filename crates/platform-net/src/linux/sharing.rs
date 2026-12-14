use crate::{LocalMode, NetworkOps};
pub struct LinuxNetwork {
    session: super::NetworkSession,
}
impl LinuxNetwork {
    pub fn begin(interface: &str) -> Result<Self, String> {
        Ok(Self {
            session: super::LinuxNetworkManager::new()
                .begin(interface)
                .map_err(|e| e.to_string())?,
        })
    }
}
impl NetworkOps for LinuxNetwork {
    fn apply(&mut self, mode: LocalMode) -> Result<(), String> {
        let mode = match mode {
            LocalMode::Share => super::NetworkMode::Share,
            LocalMode::Receive => super::NetworkMode::Receive,
        };
        self.session.apply(mode).map_err(|e| e.to_string())
    }
    fn rollback(&mut self) -> Result<(), String> {
        self.session.rollback().map_err(|e| e.to_string())
    }
}
