# Portable tests. Load function definitions only, never run the elevated worker.
$ErrorActionPreference = 'Stop'
$worker = Join-Path $PSScriptRoot '../../platform-net/src/windows/sharing.ps1'
$errors = $null
$tree = [Management.Automation.Language.Parser]::ParseFile($worker,[ref]$null,[ref]$errors)
if ($errors) { throw "$worker $errors" }
foreach ($stmt in $tree.EndBlock.Statements) {
    if ($stmt -is [Management.Automation.Language.FunctionDefinitionAst]) {
        . ([scriptblock]::Create($stmt.Extent.Text))
    }
}
& {
    $key = 'mock'
    $state = @{Token='one'; Role='Receive'; Usb='mock'; AutoMetric='Disabled'; Metric=35; HadLease=$true}
    $calls = [Collections.Generic.List[string]]::new()
    function Test-Path { $true }
    function Get-ItemPropertyValue { $state | ConvertTo-Json }
    function AdapterByGuid { @{ifIndex=7} }
    function DhcpClient { @{DHCPEnabled=$true; DHCPServer='192.0.2.1'} }
    function Invoke-CimMethod($MethodName) { $calls.Add($MethodName); @{ReturnValue=0} }
    function Set-NetIPInterface($InterfaceIndex,$InterfaceMetric) { $calls.Add("$InterfaceIndex/$InterfaceMetric") }
    function Remove-Item { $calls.Add('clear') }
    $recoverToken = 'other'
    Restore
    if ($calls.Count) { throw 'Touched another session' }
    $recoverToken = 'one'
    Restore
    if (($calls -join ',') -ne '7/35,clear') { throw "Existing lease: $calls" }
    $calls.Clear()
    $state.HadLease = $false
    Restore
    if (($calls -join ',') -ne 'ReleaseDHCPLease,7/35,clear') { throw "New lease: $calls" }
}
'Windows sharing restore tests passed'
