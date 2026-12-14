//! Platform-specific network configuration and rollback.
use std::time::Instant;
pub mod linux;
pub use linux::*;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(windows)]
pub mod windows;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LocalMode {
    Share,
    Receive,
}
/// Explicit rollback contract: dropping is not restoration; caller releases only after `rollback` succeeds.
pub trait NetworkOps: Send {
    fn platform_is_pending(&self) -> bool {
        false
    }
    fn poll_platform(&mut self, _deadline: Instant) -> Result<bool, String> {
        Ok(true)
    }
    fn apply(&mut self, mode: LocalMode) -> Result<(), String>;
    fn rollback(&mut self) -> Result<(), String>;
}

pub const ROLLBACK_VERIFICATION_TIMED_OUT: &str =
    "USB DHCP rollback is unverified; retry cancel or stop";
