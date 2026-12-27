# Builds vefind and installs it for the current user (no admin needed). Run it again to update.
#
#   powershell -ExecutionPolicy Bypass -File install.ps1

$ErrorActionPreference = 'Stop'
$dir = Join-Path $env:LOCALAPPDATA 'Programs\vefind'
$exe = Join-Path $dir 'vefind.exe'
$manifest = Join-Path $PSScriptRoot 'Cargo.toml'

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw 'vefind needs Rust to build: https://rustup.rs'
}
cargo build --release --manifest-path $manifest
if ($LASTEXITCODE -ne 0) { throw 'the build failed' }

New-Item -ItemType Directory -Force $dir | Out-Null
Remove-Item "$exe.old" -Force -ErrorAction SilentlyContinue
if (Test-Path -LiteralPath $exe) {
    # A running exe cannot be overwritten, but it can be renamed.
    Move-Item -LiteralPath $exe -Destination "$exe.old" -Force
}
Copy-Item (Join-Path $PSScriptRoot 'target\release\vefind.exe') $exe

& $exe setup
if ($LASTEXITCODE -ne 0) { throw 'vefind setup failed' }

$load = '. "$env:APPDATA\vefind\vefind.ps1"'
$known = (Test-Path -LiteralPath $PROFILE) -and (Select-String -LiteralPath $PROFILE -SimpleMatch 'vefind.ps1' -Quiet)
if (-not $known) {
    Write-Host "`nAdd this line to your PowerShell profile ($PROFILE):" -ForegroundColor Yellow
    Write-Host "  $load"
}
