# Builds the native plug-ins in this folder and copies them into AudiForm 2's
# plug-ins folder (%APPDATA%\Audiform2\plugins). Then press Reload Native
# Plug-ins in the Audio Plug-In Manager (or just wait: AudiForm 2 reloads
# changed plug-ins by itself while nothing plays).
#
#   .\install.ps1            all of them
#   .\install.ps1 af2-drive  one package
param([string]$Package = "")

$ErrorActionPreference = "Stop"
Set-Location $PSScriptRoot
# This workspace's own target folder, whatever CARGO_TARGET_DIR says.
$target = Join-Path $PSScriptRoot "target"
$env:CARGO_TARGET_DIR = $target
if ($Package) { cargo build --release -p $Package } else { cargo build --release }
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$dest = Join-Path $env:APPDATA "Audiform2\plugins"
New-Item -ItemType Directory -Force $dest | Out-Null
Get-ChildItem (Join-Path $target "release") -Filter *.dll | ForEach-Object {
    if (-not $Package -or $_.BaseName -eq $Package.Replace("-", "_")) {
        Copy-Item $_.FullName $dest -Force
        Write-Host "Copied $($_.Name) to $dest"
    }
}
