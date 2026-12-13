use crate::InterfaceInfo;
use serde::Deserialize;
use std::{os::windows::process::CommandExt, process::Command};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Adapter {
    pub name: String,
    pub index: u32,
    pub guid: String,
    active: bool,
    addresses: Vec<String>,
}

pub(crate) fn adapters() -> Result<Vec<Adapter>, String> {
    let script = r#"
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
$adapters = @(Get-NetAdapter | Where-Object {
    # USB4NET is a virtual NIC created by the Windows USB4 connection manager.
    $_.PnPDeviceID -like 'USB4\*' -or
        $_.InterfaceDescription -match 'Thunderbolt|USB4' -or
        ($_.HardwareInterface -and $_.PnPDeviceID -like 'USB\*')
})
$addresses = if ($adapters.Count) {
    @(Get-NetIPAddress -InterfaceIndex $adapters.ifIndex -ErrorAction SilentlyContinue |
        Where-Object { $_.AddressState -in 'Preferred','Deprecated' })
}
$rows = @(foreach ($adapter in $adapters) {
    @{
        name = $adapter.Name
        guid = ([guid]$adapter.InterfaceGuid).ToString("D")
        index = [uint32]$adapter.ifIndex
        active = ($adapter.Status -eq 'Up')
        addresses = @($addresses | Where-Object InterfaceIndex -eq $adapter.ifIndex |
            ForEach-Object { $_.IPAddress })
    }
})
ConvertTo-Json -InputObject $rows -Compress
"#;
    let output = Command::new("powershell.exe")
        .creation_flags(0x0800_0000)
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .output()
        .map_err(|error| format!("cannot query Windows adapters: {error}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("invalid Windows adapter inventory: {error}"))
}

impl From<Adapter> for InterfaceInfo {
    fn from(adapter: Adapter) -> Self {
        Self {
            name: adapter.name,
            active: adapter.active,
            addresses: adapter.addresses,
            userspace_tap: false,
            nm_managed: None,
        }
    }
}
