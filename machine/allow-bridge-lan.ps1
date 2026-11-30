# Allow direct LAN connections from the dev box to the bridge (layered control plan §5.3).
# Requires Administrator privileges. Without -Game, adds one rule per installed title:
#
#   powershell -ExecutionPolicy Bypass -File C:\ffpr\deploy\laptop\allow-bridge-lan.ps1 -RemoteAddress <dev-box-host-ip>
#   powershell -ExecutionPolicy Bypass -File C:\ffpr\deploy\laptop\allow-bridge-lan.ps1 -RemoteAddress <ip> -Game ff6
#
# Do not hardcode the address in this script (public repo keeps no LAN IPs, 11-04); pass it on
# every run. The local value is DEVBOX_ADDRESS in machine/machine.env.
#
# Each rule binds to the game executable and only allows the dev-box host address. Binding the
# program prevents Windows from showing the "Allow access?" prompt when the game first listens on
# LAN; dismissing that dialog creates a higher-priority block rule. Re-running removes old rules
# with the same name, so re-run whenever ports change.
param(
    [ValidateSet('all', 'ff1', 'ff2', 'ff3', 'ff4', 'ff5', 'ff6')][string]$Game = 'all',
    [Parameter(Mandatory = $true)][string]$RemoteAddress,
    # 0 means the game's own bridge port (bridge 0.10.0): 47800 for FF5, 4780N for FFN.
    [int]$Port = 0
)
$ErrorActionPreference = 'Stop'
$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole('Administrators')
if (-not $admin) { throw '请在「以管理员身份运行」的 PowerShell 里执行' }
if ($Game -eq 'all' -and $Port -ne 0) { throw '-Port 只能和单独一作(-Game ffN)一起用' }

Import-Module (Join-Path $PSScriptRoot 'FfprCommon.psm1') -Force

function Add-BridgeRule([string]$Key, [int]$RulePort) {
    if ($RulePort -eq 0) { $RulePort = if ($Key -eq 'ff5') { 47800 } else { 47800 + [int]$Key.Substring(2) } }
    $exe = Get-GameExe (Find-GameDir $Key)
    $name = "FFPR-Agent-Bridge-LAN-$Key"
    Get-NetFirewallRule -DisplayName $name -ErrorAction SilentlyContinue | Remove-NetFirewallRule
    New-NetFirewallRule -DisplayName $name -Direction Inbound -Action Allow -Protocol TCP -LocalPort $RulePort `
        -RemoteAddress $RemoteAddress -Program $exe.FullName -Profile Any | Out-Null
    "已添加防火墙规则 ${name}:只允许 $RemoteAddress 访问 $($exe.Name) 的 TCP $RulePort"
}

if ($Game -ne 'all') {
    Add-BridgeRule $Game $Port
    return
}
foreach ($key in 'ff1', 'ff2', 'ff3', 'ff4', 'ff5', 'ff6') {
    try {
        Add-BridgeRule $key 0
    } catch {
        # A game that is not installed has no program to bind; the others still get their rule.
        "跳过 ${key}:$($_.Exception.Message)"
    }
}
