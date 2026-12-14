pub use linekin_core::sharing_session::*;
#[cfg(target_os = "macos")]
use platform_net::macos::mac_network;

pub fn start(config: Config) -> Result<SharingHandle, SessionError> {
    #[cfg(target_os = "macos")]
    return SharingHandle::start_with_platform(config, mac_network, || {
        crate::mac_supplier::supplier_availability().map(|_| ())
    });
    #[cfg(not(target_os = "macos"))]
    SharingHandle::start(config)
}

impl SessionTrace for crate::connection_trace::ConnectionTrace {
    fn attempt_id(&self) -> &str {
        self.attempt_id()
    }
    fn event(&self, stage: &str, outcome: &str, message: Option<&str>) {
        self.event(stage, outcome, message);
    }
    fn failure(&self, stage: &str, message: &str, retryable: bool) {
        self.failure(stage, message, retryable);
    }
}
