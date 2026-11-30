# Bridge tray app (0.12.0): Windows tray utility showing status, logs, and key logs for all six
# games' bridge plugins.
#
# Launched from the desktop shortcut `FFPR 桥插件` (see new-gui-shortcut.ps1). Why not an .exe:
# unsigned executables may be blocked on managed machines, whereas Add-Type is already proven on
# the game host (pilot-agent.ps1 uses it) and requires no extra .NET runtime.
#
# This script only prepares startup:
#   1. Locate each of the six game directories (blank if not installed) and Port (or default port).
#   2. Compile BridgeGui.cs with Add-Type; UI code must stay C# 5 (Windows PowerShell 5.1 compiler).
#   3. Pass game list, directories, ports, and this directory to [FfprBridgeGui.App]::Run.
#
# Single instance: App uses a named Mutex; launching again brings the existing window to front.
$ErrorActionPreference = 'Stop'
$here = $PSScriptRoot
Import-Module (Join-Path $here 'FfprCommon.psm1') -Force

Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
# 10-29 review: Windows PowerShell 5.1 does not load System.Web.Extensions by default, and the
# [JavaScriptSerializer] type literal below would fail without it.
Add-Type -AssemblyName System.Web.Extensions

$games = @('ff1', 'ff2', 'ff3', 'ff4', 'ff5', 'ff6')
$titles = @{
    ff1 = 'FF1 · 最终幻想'
    ff2 = 'FF2 · 最终幻想II'
    ff3 = 'FF3 · 最终幻想III'
    ff4 = 'FF4 · 最终幻想IV'
    ff5 = 'FF5 · 最终幻想V'
    ff6 = 'FF6 · 最终幻想VI'
}
# The executable names the bridge loader recognises; used when the install has no exe to read.
$processNames = @{
    ff1 = 'FINAL FANTASY'
    ff2 = 'FINAL FANTASY II'
    ff3 = 'FINAL FANTASY III'
    ff4 = 'FINAL FANTASY IV'
    ff5 = 'FINAL FANTASY V'
    ff6 = 'FINAL FANTASY VI'
}

$gameKeys = New-Object System.Collections.Generic.List[string]
$gameTitles = New-Object System.Collections.Generic.List[string]
$gameDirs = New-Object System.Collections.Generic.List[string]
$gamePorts = New-Object System.Collections.Generic.List[int]
$gameProcesses = New-Object System.Collections.Generic.List[string]

# Pass all six games, installed or not: the no-game view lists six rows and needs to show which
# ones are missing. An empty directory means "not installed".
foreach ($game in $games) {
    $dir = $null
    try { $dir = Find-GameDir $game } catch { $dir = $null }

    # FF5 keeps 47800; FFN uses 4780N. BepInEx's config file wins when it exists.
    $port = if ($game -eq 'ff5') { 47800 } else { 47800 + [int]$game.Substring(2) }
    if ($dir) {
        try {
            $config = Join-Path $dir 'BepInEx\config\ffpr.agent.bridge.cfg'
            if (Test-Path $config) {
                $text = Get-Content $config -Raw -Encoding UTF8
                $match = [regex]::Match($text, '(?im)^\s*Port\s*=\s*(\d+)')
                if ($match.Success) { $port = [int]$match.Groups[1].Value }
            }
        } catch {
            # A broken or locked config must not keep the window from opening; use the default port.
        }
    }

    $process = $processNames[$game]
    if ($dir) {
        try {
            $exe = Get-GameExe $dir
            if ($exe) { $process = $exe.BaseName }
        } catch {
            # Keep the known name from the table above.
        }
    }

    $gameKeys.Add($game)
    $gameTitles.Add($titles[$game])
    if ($dir) { $gameDirs.Add($dir) } else { $gameDirs.Add('') }
    $gamePorts.Add($port)
    $gameProcesses.Add($process)
}

# Add-Type compiles BridgeGui.cs with the .NET Framework compiler (C# 5), the same way
# pilot-agent.ps1 compiles its input helper. Check first so a second run in one session is quiet.
if (-not ('FfprBridgeGui.App' -as [type])) {
    # Full paths, not bare names: the in-box compiler then needs no probing of its own.
    $references = @(
        [System.Uri].Assembly.Location
        [System.Linq.Enumerable].Assembly.Location
        [System.Windows.Forms.Form].Assembly.Location
        [System.Drawing.Bitmap].Assembly.Location
        [System.Web.Script.Serialization.JavaScriptSerializer].Assembly.Location
    )
    Add-Type -Path (Join-Path $here 'BridgeGui.cs') -ReferencedAssemblies $references
}

[FfprBridgeGui.App]::Run(
    $gameKeys.ToArray(),
    $gameTitles.ToArray(),
    $gameDirs.ToArray(),
    $gamePorts.ToArray(),
    $gameProcesses.ToArray(),
    $here
)
