# Service registration alone does not imply a compatible controller.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$pattern = '^(Ucm|Ufx|Urs|UsbFn|GenericUsbFn|UsbXhci|Usb4|UsbNcm)'
$devices = @(Get-PnpDevice -PresentOnly | Where-Object { $_.Service -match $pattern })
$drivers = @(Get-CimInstance Win32_SystemDriver | Where-Object { $_.Name -match $pattern })
[pscustomobject]@{
    model = (Get-CimInstance Win32_ComputerSystem).Model
    build = [Environment]::OSVersion.Version.Build
    devices = @(foreach ($d in $devices) {
        [pscustomobject]@{service=$d.Service; status=$d.Status; hardware=($d.InstanceId -split '\\')[1]}
    })
    drivers = @($drivers | Select-Object Name,State)
} | ConvertTo-Json -Depth 4 -Compress
