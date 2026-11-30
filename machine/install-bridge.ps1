# Install the bridge package into every installed title on the game host (since 0.11.0 all six share
# the exact same package). Uploaded from the dev box via bridge/deploy.sh to
# C:\ffpr\staging\bridge\FfprBridge.
#
#   install-bridge.ps1                  try all six titles
#   install-bridge.ps1 -Games ff1,ff5   install only these two
#
# Prints one line per title. Running games (locked files) or copy failures count as failed (exit 1);
# titles that are not installed are skipped without failing.
param(
    [string[]]$Games = @('ff1', 'ff2', 'ff3', 'ff4', 'ff5', 'ff6')
)
$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot 'FfprCommon.psm1') -Force

$package = Join-Path (Get-FfprRoot) 'staging\bridge\FfprBridge'
if (-not (Test-Path $package)) {
    throw "找不到桥插件包:$package(先运行 bridge/deploy.sh)"
}
$loader = Join-Path $package 'FfprBridge.dll'
if (-not (Test-Path $loader)) {
    throw "桥插件包里没有 FfprBridge.dll:$package"
}
$versionFile = Join-Path $package 'version.txt'
$version = if (Test-Path $versionFile) { (Get-Content $versionFile -Raw -Encoding UTF8).Trim() } else { '未知版本' }

$failed = $false
foreach ($name in $Games) {
    # Also accept -Games 'ff1,ff2' arriving as one string.
    foreach ($game in ($name -split ',')) {
        $game = $game.Trim().ToLower()
        if (-not $game) { continue }
        try {
            $null = Get-FfprAppId $game
        } catch {
            "$game 不是已知的作品"
            $failed = $true
            continue
        }

        try {
            $dir = Find-GameDir $game
        } catch {
            "$game 没装这一作"
            continue
        }
        if (Test-GameRunning $dir) {
            "$game 正在运行，没装"
            $failed = $true
            continue
        }

        $dll = Join-Path $package "games\FfprBridge.$game.dll"
        if (-not (Test-Path $dll)) {
            "$game 包里没有这一作的 DLL，没装"
            $failed = $true
            continue
        }

        $dest = Join-Path $dir 'BepInEx\plugins\FfprBridge'
        try {
            # Replace the whole folder: 0.11.0's loader takes the place of the old single
            # FfprBridge.dll.
            if (Test-Path $dest) { Remove-Item $dest -Recurse -Force }
            New-Item -ItemType Directory -Force $dest | Out-Null
            Copy-Item (Join-Path $package '*') $dest -Recurse -Force
            "$game 已装 $version"
        } catch {
            "$game 复制失败:$($_.Exception.Message)"
            $failed = $true
        }
    }
}

if ($failed) { exit 1 }
