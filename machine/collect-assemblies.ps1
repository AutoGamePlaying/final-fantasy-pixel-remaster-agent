<#
.SYNOPSIS
    Stage files needed for reverse engineering into C:\ffpr\staging\<game> so the dev box can scp them.

.DESCRIPTION
    Collects BepInEx-generated interop assemblies, BepInEx core libraries (references for plugin
    builds), GameAssembly.dll, global-metadata.dat, BepInEx logs, and a manifest.
    If no interop assemblies exist yet, the game has not been launched once after installing BepInEx.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('ff1', 'ff2', 'ff3', 'ff4', 'ff5', 'ff6')][string]$Game
)
$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot 'FfprCommon.psm1') -Force

$gameDir = Find-GameDir $Game
$exe = Get-GameExe $gameDir
if (-not $exe) { throw "在 $gameDir 里找不到游戏程序" }
$dataDir = Join-Path $gameDir "$($exe.BaseName)_Data"

$stage = Join-Path (Get-FfprRoot) "staging\$Game"
if (Test-Path $stage) { Remove-Item -Path $stage -Recurse -Force }
New-Item -ItemType Directory -Force -Path $stage | Out-Null

$items = @(
    @{ From = 'BepInEx\interop'; To = 'interop'; Required = $true },
    @{ From = 'BepInEx\core'; To = 'core'; Required = $true },
    @{ From = 'GameAssembly.dll'; To = 'GameAssembly.dll'; Required = $true },
    @{ From = "$($exe.BaseName)_Data\il2cpp_data\Metadata\global-metadata.dat"; To = 'global-metadata.dat'; Required = $true },
    @{ From = 'BepInEx\LogOutput.log'; To = 'LogOutput.log'; Required = $false }
)
$missing = @()
foreach ($item in $items) {
    $source = Join-Path $gameDir $item.From
    if (Test-Path $source) {
        Copy-Item -Path $source -Destination (Join-Path $stage $item.To) -Recurse
    } elseif ($item.Required) {
        $missing += $item.From
    }
}

$manifest = [ordered]@{
    game     = $Game
    build    = Get-GameBuildId $Game
    exe      = $exe.Name
    dataDir  = $dataDir
    missing  = $missing
    time     = (Get-Date).ToString('o')
}
Write-Utf8NoBom (Join-Path $stage 'manifest.json') ($manifest | ConvertTo-Json)

if ($missing) {
    Write-Warning "缺少:$($missing -join ', ')。如果缺的是 interop,请先启动一次游戏。"
    exit 2
}
Write-Host $stage
