# Install the FFPR Rust module pack into the AGP home (%AGP_HOME%, default %USERPROFILE%\.agp).
# Run it from the unzipped Windows package, as the user who runs agp.exe:
#   powershell -ExecutionPolicy Bypass -File .\install.ps1
# Files that change are kept next to the originals as <name>.bak-<time>. The first pack.toml this
# script replaces is also kept as pack.toml.before-rust, so going back to the previous module is
# one copy. Files that only exist locally (extra agent presets, deps\, logs\, runs\) stay untouched.
$ErrorActionPreference = 'Stop'

$source = Join-Path $PSScriptRoot 'final-fantasy-pixel-remaster-agent'
if (-not (Test-Path -LiteralPath $source -PathType Container)) {
  throw "Package folder not found: $source"
}
$agpHome = $env:AGP_HOME
if (-not $agpHome) { $agpHome = Join-Path $env:USERPROFILE '.agp' }
$target = Join-Path $agpHome 'final-fantasy-pixel-remaster-agent'
New-Item -ItemType Directory -Force -Path $target | Out-Null
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'

$packToml = Join-Path $target 'pack.toml'
$beforeRust = Join-Path $target 'pack.toml.before-rust'
if ((Test-Path -LiteralPath $packToml) -and -not (Test-Path -LiteralPath $beforeRust)) {
  Copy-Item -LiteralPath $packToml -Destination $beforeRust
  Write-Output "kept      pack.toml.before-rust"
}

foreach ($file in Get-ChildItem -LiteralPath $source -Recurse -File) {
  $relative = $file.FullName.Substring($source.Length).TrimStart('\', '/')
  $destination = Join-Path $target $relative
  if (Test-Path -LiteralPath $destination -PathType Leaf) {
    $same = (Get-FileHash -LiteralPath $destination).Hash -eq (Get-FileHash -LiteralPath $file.FullName).Hash
    if ($same) {
      Write-Output "unchanged $relative"
      continue
    }
    Copy-Item -LiteralPath $destination -Destination "$destination.bak-$stamp"
    $action = 'updated  '
  } else {
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $destination) | Out-Null
    $action = 'added    '
  }
  Copy-Item -LiteralPath $file.FullName -Destination $destination -Force
  # Files from a downloaded zip carry the internet zone mark; the copies are trusted from now on.
  Unblock-File -LiteralPath $destination
  Write-Output "$action $relative"
}

Write-Output ''
Write-Output "Installed into $target"
Get-Content -LiteralPath (Join-Path $target 'BUILD.txt')
$agpExe = Join-Path $agpHome 'agp\bin\agp.exe'
if (-not (Test-Path -LiteralPath $agpExe -PathType Leaf)) {
  Write-Warning "agp.exe not found at $agpExe"
}
foreach ($name in 'FFPR_DEPS', 'DEEPSEEK_API_KEY') {
  $value = [Environment]::GetEnvironmentVariable($name, 'User')
  if (-not $value) { $value = [Environment]::GetEnvironmentVariable($name, 'Process') }
  if ($value) { Write-Output "$name is set" } else { Write-Warning "$name is not set (setx $name ...)" }
}
