use crate::{LocalMode, NetworkOps, ROLLBACK_VERIFICATION_TIMED_OUT};
use std::{process::Command, time::Instant};
mod receiver;
pub mod supplier;
use usb_transport::backends::native::macos::mac_usb_interfaces;
fn validate_mac_usb_interface(interface: &str) -> Result<(), String> {
    let valid_name = interface.strip_prefix("en").is_some_and(|suffix| {
        !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
    });
    if !valid_name {
        return Err("无效的 macOS 网络接口".into());
    }
    if mac_usb_interfaces()?.iter().any(|name| name == interface) {
        Ok(())
    } else {
        Err("请选择 macOS 的 USB 虚拟以太网接口".into())
    }
}

pub fn reset_usb_dhcp(interface: &str) -> Result<(), String> {
    validate_mac_usb_interface(interface)?;
    let status = Command::new("/sbin/ifconfig")
        .arg("-a")
        .output()
        .map_err(|error| error.to_string())?;
    if !status.status.success() {
        return Err("无法确认 USB 接口是否正在供网".into());
    }
    if String::from_utf8_lossy(&status.stdout).lines().any(|line| {
        let mut fields = line.split_whitespace();
        fields.next() == Some("member:") && fields.next() == Some(interface)
    }) {
        return Err("USB 接口正在桥接，请先关闭互联网共享".into());
    }
    let result = Command::new("/usr/bin/osascript")
                .args([
                    "-e",
                    &format!(r#"do shell script "/usr/sbin/ipconfig set {interface} NONE && /usr/sbin/ipconfig set {interface} DHCP" with administrator privileges"#),
                ])
                .output()
                .map_err(|error| error.to_string())?;
    if result.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&result.stderr).trim().to_owned())
    }
}
struct MacNetwork {
    interface: String,
    receiver: Option<receiver::MacReceiver>,
    supplier: Option<supplier::SupplierBroker>,
}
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
                    let upstream = supplier::default_upstream_interface()?;
                    self.supplier =
                        Some(supplier::SupplierBroker::spawn(&self.interface, &upstream)?);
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

pub fn mac_network(interface: &str, mode: LocalMode) -> Result<Box<dyn NetworkOps>, String> {
    if mode == LocalMode::Share {
        supplier::supplier_availability()
            .map_err(|reason| format!("macOS supplier unavailable: {reason}"))?;
    }
    return Ok(Box::new(MacNetwork {
        interface: interface.to_owned(),
        receiver: if mode == LocalMode::Receive {
            Some(receiver::MacReceiver::begin(interface)?)
        } else {
            None
        },
        supplier: None,
    }));
}
