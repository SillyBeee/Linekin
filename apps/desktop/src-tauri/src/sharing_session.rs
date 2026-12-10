pub use linekin_core::sharing_session::*;
#[cfg(target_os = "macos")]
use std::time::Instant;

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

#[cfg(target_os = "macos")]
#[path = "mac_receiver.rs"]
mod mac_receiver;

#[cfg(target_os = "macos")]
struct MacNetwork {
    interface: String,
    receiver: Option<mac_receiver::MacReceiver>,
    supplier: Option<crate::mac_supplier::SupplierBroker>,
}
#[cfg(target_os = "macos")]
impl NetworkOps for MacNetwork {
    fn platform_is_pending(&self) -> bool {
        self.supplier.is_some() || self.receiver.is_some()
    }
    fn poll_platform(&mut self, deadline: Instant) -> Result<bool, String> {
        if let Some(receiver) = self.receiver.as_mut() {
            return receiver.poll_dhcp(deadline);
        }
        self.supplier
            .as_mut()
            .ok_or("supplier broker missing")?
            .poll(deadline)
    }
    fn apply(&mut self, mode: LocalMode) -> Result<(), String> {
        match mode {
            LocalMode::Receive => self
                .receiver
                .as_mut()
                .ok_or("macOS receiver session missing")?
                .start_dhcp(),
            LocalMode::Share => {
                if self.supplier.is_none() {
                    let upstream = crate::mac_supplier::default_upstream_interface()?;
                    self.supplier = Some(crate::mac_supplier::SupplierBroker::spawn(
                        &self.interface,
                        &upstream,
                    )?);
                }
                Ok(())
            }
        }
    }
    fn rollback(&mut self) -> Result<(), String> {
        if let Some(supplier) = self.supplier.as_mut() {
            supplier.stop()?;
            self.supplier = None;
        }
        if let Some(receiver) = self.receiver.as_mut() {
            receiver.rollback()?;
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
fn mac_network(interface: &str, mode: LocalMode) -> Result<Box<dyn NetworkOps>, String> {
    if mode == LocalMode::Share {
        crate::mac_supplier::supplier_availability()
            .map_err(|reason| format!("macOS supplier unavailable: {reason}"))?;
    }
    return Ok(Box::new(MacNetwork {
        interface: interface.to_owned(),
        receiver: if mode == LocalMode::Receive {
            Some(mac_receiver::MacReceiver::begin(interface)?)
        } else {
            None
        },
        supplier: None,
    }));
}
