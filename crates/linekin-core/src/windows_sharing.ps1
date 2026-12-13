# Embedded by the Windows backend. To retry a failed rollback an administrator
# may run this file directly with LINEKIN_RECOVER_ONLY=1.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$env:PSModulePath = "$PSHOME\Modules"
$key = 'HKLM:\SOFTWARE\Linekin\NetworkSession'
$client = $null
$writer = $null
$locked = $false
$needsRestore = $false
$result = 0

function AdapterByGuid($guid) {
    $items = @(Get-NetAdapter | Where-Object { [guid]$_.InterfaceGuid -eq [guid]$guid })
    if ($items.Count -ne 1) { throw "Reconnect network adapter $guid to restore sharing." }
    $items[0]
}
function SharingConfig($manager, $guid) {
    foreach ($item in $manager.EnumEveryConnection) {
        if ([guid]$manager.NetConnectionProps.Invoke($item).Guid -eq [guid]$guid) {
            return $manager.INetSharingConfigurationForINetConnection.Invoke($item)
        }
    }
    throw "ICS cannot access adapter $guid."
}
function BestDefault {
    $all = @(Get-NetRoute -AddressFamily IPv4 -DestinationPrefix '0.0.0.0/0' -PolicyStore ActiveStore |
        Where-Object { $_.State -ne 'Dead' } |
        Sort-Object { [long]$_.RouteMetric + [long]$_.InterfaceMetric })
    if (!$all.Count) { throw 'No active IPv4 default route.' }
    $best = $all[0]
    foreach ($r in $all) {
        if (($r.RouteMetric + $r.InterfaceMetric) -eq ($best.RouteMetric + $best.InterfaceMetric) -and
            $r.ifIndex -ne $best.ifIndex) { throw 'Multiple equally preferred upstreams. Select one in Windows.' }
    }
    $best
}
function DhcpClient($idx) {
    Get-CimInstance Win32_NetworkAdapterConfiguration -Filter "InterfaceIndex=$idx" |
        Where-Object IPEnabled | Select-Object -First 1
}
function Restore {
    if (!(Test-Path $key)) { return }
    $s = (Get-ItemPropertyValue $key State) | ConvertFrom-Json
    if ($recoverToken -and $recoverToken -ne $s.Token) { return }
    if ($s.Role -eq 'Share') {
        $manager = New-Object -ComObject HNetCfg.HNetShare
        foreach ($side in @(@($s.Upstream,0), @($s.Usb,1))) {
            $config = SharingConfig $manager $side[0]
            if ($config.SharingEnabled -and $config.SharingConnectionType -eq $side[1]) { $config.DisableSharing() }
        }
    }
    $nic = AdapterByGuid $s.Usb
    $idx = $nic.ifIndex
    if ($s.Role -eq 'Share') {
        # ICS assigns a static private IPv4. Our required baseline is DHCP
        # with no manual addresses, DNS overrides, lease or default gateway.
        $manual = @(Get-NetIPAddress -InterfaceIndex $idx -AddressFamily IPv4 -ErrorAction SilentlyContinue |
            Where-Object PrefixOrigin -eq Manual)
        foreach ($addr in $manual) {
            if ($s.IcsAddress -and $addr.IPAddress -eq $s.IcsAddress) {
                $addr | Remove-NetIPAddress -Confirm:$false
            } else { throw 'USB address changed; verify USB IPv4 configuration before recovery.' }
        }
        Set-NetIPInterface -InterfaceIndex $idx -AddressFamily IPv4 -Dhcp Enabled
    } elseif ($s.HadLease -eq $false) {
        $lease = DhcpClient $idx
        if ($lease -and $lease.DHCPEnabled -and $lease.DHCPServer -and $lease.DHCPServer -ne '255.255.255.255') {
            $rc = (Invoke-CimMethod -InputObject $lease -MethodName ReleaseDHCPLease).ReturnValue
            if ($rc -ne 0) { throw "DHCP release failed ($rc)." }
        }
    }
    if ($s.AutoMetric -eq 'Enabled') {
        Set-NetIPInterface -InterfaceIndex $idx -AddressFamily IPv4 -AutomaticMetric Enabled
    } else {
        Set-NetIPInterface -InterfaceIndex $idx -AddressFamily IPv4 -InterfaceMetric $s.Metric
    }
    Remove-Item -LiteralPath $key -Recurse
}
function SaveState {
    if (!(Test-Path $key)) { New-Item -Path $key -Force | Out-Null }
    New-ItemProperty -Path $key -Name State -Value ($state | ConvertTo-Json -Compress) -PropertyType String -Force | Out-Null
}
try {
    if ($role) {
        $client = New-Object Net.Sockets.TcpClient
        $client.Connect('127.0.0.1', $port)
        $stream = $client.GetStream()
        $proof = [Text.Encoding]::ASCII.GetBytes($token)
        $stream.Write($proof,0,$proof.Length)
        $stream.ReadTimeout = 3000
        if ($stream.ReadByte() -ne 71) { throw 'Session was cancelled.' }
        $writer = New-Object IO.StreamWriter($stream,(New-Object Text.UTF8Encoding($false)))
        $writer.AutoFlush = $true
    } elseif (!$recoverToken -and $env:LINEKIN_RECOVER_ONLY -ne '1') { throw 'Use the Linekin application to share.' }

    $mutex = New-Object Threading.Mutex($false,'Global\LinekinIcsTransaction')
    try { $locked = $mutex.WaitOne(0) } catch [Threading.AbandonedMutexException] { $locked = $true }
    if (!$locked) { throw 'Another Linekin session owns Windows networking.' }
    Restore
    if ($role) {
        $usb = AdapterByGuid $expectedGuid
        $index = $usb.ifIndex
        if ($usb.Status -ne 'Up' -or ($usb.PnPDeviceID -notlike 'USB\*' -and $usb.PnPDeviceID -notlike 'USB4\*' -and
            $usb.InterfaceDescription -notmatch 'Thunderbolt|USB4')) { throw 'Selected USB adapter is no longer connected.' }
        $guid = ([guid]$usb.InterfaceGuid).ToString('B')
        $ip = Get-NetIPInterface -InterfaceIndex $index -AddressFamily IPv4
        $dns = (Get-ItemProperty "HKLM:\SYSTEM\CurrentControlSet\Services\Tcpip\Parameters\Interfaces\$guid").NameServer
        $addresses = @(Get-NetIPAddress -InterfaceIndex $index -AddressFamily IPv4 -ErrorAction SilentlyContinue)
        $existing = @($addresses |
            Where-Object { $_.PrefixOrigin -eq 'Manual' -or ($role -eq 'Share' -and $_.IPAddress -notlike '169.254.*') })
        if ($dns -or $existing.Count -or $ip.Dhcp -ne 'Enabled') {
            throw 'Select an idle USB adapter with automatic IPv4/DNS. A supplier adapter must also have no existing lease.'
        }
        $hadLease = @($addresses |
            Where-Object PrefixOrigin -eq Dhcp).Count -gt 0
        $state = @{ HadLease=$hadLease; Token=$token; Role=$role; Usb=$guid; Upstream=$null; Metric=$ip.InterfaceMetric; AutoMetric=[string]$ip.AutomaticMetric; IcsAddress=$null }
        if ($role -eq 'Share') {
            $up = Get-NetAdapter -InterfaceIndex (BestDefault).ifIndex
            if ($up.ifIndex -eq $index) { throw 'USB cannot also be the upstream.' }
            $manager = New-Object -ComObject HNetCfg.HNetShare
            foreach ($item in $manager.EnumEveryConnection) {
                if ($manager.INetSharingConfigurationForINetConnection.Invoke($item).SharingEnabled) {
                    throw 'An existing Windows sharing configuration is in use.'
                }
            }
            $state.Upstream = ([guid]$up.InterfaceGuid).ToString('B')
            $public = SharingConfig $manager $state.Upstream
            $private = SharingConfig $manager $guid
        }
        SaveState
        $needsRestore = $true
        if ($role -eq 'Share') {
            $public.EnableSharing(0)
            $private.EnableSharing(1)
            for ($i=0; $i -lt 25; $i++) {
                $addr = Get-NetIPAddress -InterfaceIndex $index -AddressFamily IPv4 -ErrorAction SilentlyContinue |
                    Where-Object PrefixOrigin -eq Manual | Select-Object -First 1
                if ($addr) { break }
                Start-Sleep -Milliseconds 200
            }
            if (!$addr) { throw 'ICS did not assign an IPv4 address to the USB adapter.' }
            $state.IcsAddress = $addr.IPAddress
            SaveState
        } else {
            Set-NetIPInterface -InterfaceIndex $index -AddressFamily IPv4 -InterfaceMetric 1
            $lease = DhcpClient $index
            if (!$lease) { throw 'USB DHCP client unavailable.' }
            $rc = (Invoke-CimMethod -InputObject $lease -MethodName RenewDHCPLease).ReturnValue
            if ($rc -ne 0 -or (BestDefault).ifIndex -ne $index) { throw "USB DHCP/default gateway not ready ($rc)." }
        }
        $writer.WriteLine('READY')
        $stream.ReadTimeout = -1
        [void]$stream.ReadByte()
    }
} catch {
    if ($writer) { try { $writer.WriteLine(($_.Exception.Message -replace '[\r\n]',' ')) } catch {} }
    elseif (!$role) { [Console]::Error.WriteLine($_.Exception.Message) }
    if (!$role) { $result = 1 }
} finally {
    if ($needsRestore) {
        try { Restore } catch { $result = 2; [Console]::Error.WriteLine($_.Exception.Message) }
    }
    if ($locked) { $mutex.ReleaseMutex() }
    if ($mutex) { $mutex.Dispose() }
    if ($client) { $client.Close() }
}
exit $result
