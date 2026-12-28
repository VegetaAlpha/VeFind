# Installs the newest vefind on Windows, for the current user (no admin needed).
#
#   irm https://raw.githubusercontent.com/VegetaAlpha/VeFind/main/install.ps1 | iex
#
# Downloads the zip from GitHub Releases, checks it against SHA256SUMS.txt, puts vefind.exe in
# %LOCALAPPDATA%\Programs\vefind, loads vefind in your PowerShell profile and sets it as the editor of
# Claude Code (Ctrl+G there). Run it again to update.
# Set $env:VEFIND_VERSION = 'v0.1.0' first to pick a version.
#
# Started from a copy of the code (powershell -ExecutionPolicy Bypass -File install.ps1) it builds
# that code instead. This needs Rust.

& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'   # Invoke-WebRequest is very slow with the progress bar
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    $dir = Join-Path $env:LOCALAPPDATA 'Programs\vefind'
    $exe = Join-Path $dir 'vefind.exe'
    $tmp = Join-Path ([IO.Path]::GetTempPath()) ('vefind-install-' + [Guid]::NewGuid())
    $isCode = $PSScriptRoot -and (Test-Path -LiteralPath (Join-Path $PSScriptRoot 'Cargo.toml'))

    if (-not [Environment]::Is64BitOperatingSystem) {
        Write-Host 'vefind needs 64-bit Windows.' -ForegroundColor Red
        return
    }

    New-Item -ItemType Directory -Force $tmp, $dir | Out-Null
    try {
        if ($isCode) {
            if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
                throw 'building vefind needs Rust: https://rustup.rs'
            }
            cargo build --release --manifest-path (Join-Path $PSScriptRoot 'Cargo.toml')
            if ($LASTEXITCODE -ne 0) { throw 'the build failed' }
            $new = Join-Path $PSScriptRoot 'target\release\vefind.exe'
        } else {
            $name = 'vefind-windows-x64.zip'
            $releases = 'https://github.com/VegetaAlpha/VeFind/releases'
            $base = if ($env:VEFIND_VERSION) { "$releases/download/$env:VEFIND_VERSION" } else { "$releases/latest/download" }
            Write-Host 'Downloading vefind ...'
            $zip = Join-Path $tmp $name
            $sums = Join-Path $tmp 'SHA256SUMS.txt'
            Invoke-WebRequest "$base/$name" -OutFile $zip -UseBasicParsing
            Invoke-WebRequest "$base/SHA256SUMS.txt" -OutFile $sums -UseBasicParsing
            $line = Get-Content -LiteralPath $sums | Where-Object { $_ -match "\s\*?$([regex]::Escape($name))\s*$" } | Select-Object -First 1
            if (-not $line) { throw "$name is not listed in SHA256SUMS.txt" }
            $want = ($line -split '\s+')[0]
            $got = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash
            if ($want -ne $got) { throw "checksum mismatch for $name (expected $want, got $got)" }
            Expand-Archive -LiteralPath $zip -DestinationPath $tmp -Force
            $new = Join-Path $tmp 'vefind.exe'
        }

        Remove-Item "$exe.old*" -Force -ErrorAction SilentlyContinue
        if (Test-Path -LiteralPath $exe) {
            # A running exe cannot be overwritten or removed, but it can be renamed.
            Move-Item -LiteralPath $exe -Destination "$exe.old-$([Guid]::NewGuid().ToString('N'))"
        }
        Copy-Item -LiteralPath $new -Destination $exe
    } finally {
        Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
    }

    & $exe setup
    if ($LASTEXITCODE -ne 0) { throw 'vefind setup failed' }

    $known = (Test-Path -LiteralPath $PROFILE) -and (Select-String -LiteralPath $PROFILE -SimpleMatch 'vefind.ps1' -Quiet)
    if (-not $known) {
        $load = '. "$env:APPDATA\vefind\vefind.ps1"'
        New-Item -ItemType Directory -Force (Split-Path $PROFILE) | Out-Null
        Add-Content -LiteralPath $PROFILE -Value "`r`n$load"
        Write-Host "Added this line to $PROFILE"
        Write-Host "  $load"
    }

    Write-Host "$(& $exe --version) is installed. Open a new PowerShell, then press Ctrl+T, Ctrl+G or Ctrl+R." -ForegroundColor Green
    if ((Get-ExecutionPolicy) -in 'Restricted', 'AllSigned') {
        Write-Host 'PowerShell does not run your profile yet. Allow it once with:' -ForegroundColor Yellow
        Write-Host '  Set-ExecutionPolicy -Scope CurrentUser RemoteSigned' -ForegroundColor Yellow
    }
}
