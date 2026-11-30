<#
.SYNOPSIS
    Remove BepInEx from a Pixel Remaster title and restore the vanilla installation.

.DESCRIPTION
    Deletes top-level files and folders unpacked from the archives recorded by install-bepinex.ps1,
    then removes the entire runtime-generated BepInEx folder.
    If any patch replaced original game files (e.g. a UnityPlayer patch), run Steam's
    "Verify integrity of game files" afterwards to restore the originals.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('ff1', 'ff2', 'ff3', 'ff4', 'ff5', 'ff6')][string]$Game
)
$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot 'FfprCommon.psm1') -Force
Add-Type -AssemblyName System.IO.Compression.FileSystem

$gameDir = Find-GameDir $Game
if (Test-GameRunning $gameDir) { throw '游戏正在运行,请先退出游戏' }
$recordPath = Join-Path (Get-FfprRoot) "work\$Game\install.json"
if (-not (Test-Path $recordPath)) { throw "没有找到安装记录:$recordPath" }
$record = Get-Content $recordPath -Raw -Encoding UTF8 | ConvertFrom-Json

$topLevel = New-Object System.Collections.Generic.HashSet[string]
foreach ($zip in $record.packages) {
    $archive = [IO.Compression.ZipFile]::OpenRead($zip)
    try {
        foreach ($entry in $archive.Entries) {
            [void]$topLevel.Add(($entry.FullName -split '[\\/]')[0])
        }
    } finally {
        $archive.Dispose()
    }
}
[void]$topLevel.Add('BepInEx')

foreach ($name in $topLevel) {
    if (-not $name) { continue }
    $path = Join-Path $gameDir $name
    if (Test-Path $path) {
        Write-Host "删除 $path"
        Remove-Item -Path $path -Recurse -Force
    }
}
Remove-Item -Path $recordPath
Write-Host '已移除。如果装过替换原文件的补丁,请在 Steam 里验证这一作的游戏文件完整性。'
