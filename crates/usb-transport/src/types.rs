use serde::Serialize;
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Ord, PartialOrd)]
pub enum Backend {
    Native,
    AppleNcm,
    NcmGadget,
    UsbBulk,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum Role {
    Host,
    Device,
    Unknown,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Link {
    pub interface: String,
    pub ifindex: u32,
    pub physical_port: String,
    pub role: Role,
    pub backend: Backend,
    /// Native inventory already includes these details on macOS and Windows.
    #[serde(skip)]
    pub native: Option<NativeInfo>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeInfo {
    pub adapter_id: Option<String>,
    pub active: Option<bool>,
    pub addresses: Vec<String>,
}
impl Link {
    pub fn userspace_tap(&self) -> bool {
        matches!(self.backend, Backend::AppleNcm | Backend::UsbBulk)
    }
    pub fn same_device(&self, other: &Link) -> bool {
        self.interface == other.interface
            && self.ifindex == other.ifindex
            && self.physical_port == other.physical_port
            && self.role == other.role
            && self.backend == other.backend
            && self.native.as_ref().and_then(|i| i.adapter_id.as_ref())
                == other.native.as_ref().and_then(|i| i.adapter_id.as_ref())
    }
}
