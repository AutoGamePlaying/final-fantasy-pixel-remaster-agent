<#
.SYNOPSIS
    Launch one title and wait for its window without minimizing (used by the bridge tray app).

.DESCRIPTION
    Shares Start-Game in FfprCommon.psm1 with run-in-session.ps1's Steam URL handler so launch
    rules live in one place.

    At most one title runs at a time: if another title is running, do not launch or close it
    (unsaved progress would be lost), print which title is running, and exit 1. If the requested
    title is already running, do not relaunch, print that it is already running, and exit 0.

    Otherwise confirm Steam is logged in (start Steam if needed and wait up to $SteamLoginTimeout
    seconds for a new Logged On entry in connection_log.txt), launch via steam://rungameid/<AppId>,
    and wait up to 120 seconds for the game window (retrying the launch once before timeout). Leave
    the window in the foreground without minimizing. Stop immediately with a note if the screen
    locks or Steam shows a dialog.

    After the window appears, read its client size and warn in the output if width < 800 (without
    resizing the window).

    Prints one Chinese status line for the bridge tray app's status bar. Exit 0 means the game is
    already running or the launch was handed to Steam (even if the window timed out); exit 1 on
    launch error or refusal.

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File C:\ffpr\deploy\laptop\launch-game.ps1 -Game ff5
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [ValidateSet('ff1', 'ff2', 'ff3', 'ff4', 'ff5', 'ff6')]
    [string]$Game,
    # Max seconds to wait for Steam login on a cold start.
    [ValidateRange(1, 600)]
    [int]$SteamLoginTimeout = 90
)
$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot 'FfprCommon.psm1') -Force
# The tray app reads this output as UTF-8 (BridgeGui.cs).
[Console]::OutputEncoding = [Text.Encoding]::UTF8

$label = $Game.ToUpper()
try {
    $result = Start-Game $Game -SteamLoginTimeout $SteamLoginTimeout
} catch {
    "$label 启动失败：$($_.Exception.Message)"
    exit 1
}
if ($result['state'] -eq 'refused') {
    $result['note']
    exit 1
}
if ($result['state'] -eq 'error') {
    if ($result.ContainsKey('note')) { $result['note'] } else { "$label 启动失败" }
    exit 1
}
if ($result.ContainsKey('already') -and $result['already']) {
    $result['note']
    exit 0
}
$message = "$label 已启动"
if ($result.ContainsKey('note')) {
    $message = "$message，$($result['note'])"
}
$message
exit 0
