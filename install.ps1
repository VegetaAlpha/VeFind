# Installs the newest vefind on Windows, for the current user (no admin needed).
#
#   irm https://raw.githubusercontent.com/VegetaAlpha/VeFind/main/install.ps1 | iex
#
# Downloads the zip from GitHub Releases, checks it against SHA256SUMS.txt, puts vefind.exe in
# %LOCALAPPDATA%\Programs\vefind, loads vefind in your PowerShell profile and sets it as the editor of
# Claude Code (Ctrl+G there). Run it again to update.
# Set $env:VEFIND_VERSION = 'v0.1.0' first to pick a version.
#
# When Claude Code and Windows Terminal are there it asks whether to add AutoHotkey, for a pane with vefind
# below the conversation. Set $env:VEFIND_PANE = 'yes' or 'no' first to answer that already.
#
# Started from a copy of the code (powershell -ExecutionPolicy Bypass -File install.ps1) it builds
# that code instead. This needs Rust.

& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'   # Invoke-WebRequest is very slow with the progress bar
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    function Test-Checksum([string] $File, [string] $Want) {
        $got = (Get-FileHash -LiteralPath $File -Algorithm SHA256).Hash
        if ($Want -ne $got) { throw "checksum mismatch for $(Split-Path $File -Leaf) (expected $Want, got $got)" }
    }

    # Only the program and its license, from the official release.
    function Get-AutoHotkey([string] $Folder) {
        $version = '2.0.35'
        $work = Join-Path ([IO.Path]::GetTempPath()) ('vefind-install-' + [Guid]::NewGuid())
        New-Item -ItemType Directory -Force $work, $Folder | Out-Null
        try {
            Write-Host "Downloading AutoHotkey $version ..."
            $zip = Join-Path $work "AutoHotkey_$version.zip"
            Invoke-WebRequest "https://github.com/AutoHotkey/AutoHotkey/releases/download/v$version/AutoHotkey_$version.zip" -OutFile $zip -UseBasicParsing
            Test-Checksum $zip 'd7f5b40cfadcdab20cf3f1534d0a27bc7cc1a269731e4c4dad8525ca018f1e45'
            Expand-Archive -LiteralPath $zip -DestinationPath "$work\out" -Force
            Copy-Item -LiteralPath "$work\out\AutoHotkey64.exe", "$work\out\license.txt" -Destination $Folder
        } finally {
            Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
        }
    }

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
            Test-Checksum $zip ($line -split '\s+')[0]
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

    # The pane below Claude: AutoHotkey catches the keys, Windows Terminal opens vefind.
    # A script of your own that loads vefind.ahk stays in use; only what is missing is added.
    $pane = @()
    $ahk = $script = $link = $null
    $startup = "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\Startup"
    $terminal = Resolve-Path "$env:LOCALAPPDATA\Packages\Microsoft.WindowsTerminal*\LocalState\settings.json",
        "$env:LOCALAPPDATA\Microsoft\Windows Terminal\settings.json" -ErrorAction SilentlyContinue
    if ($terminal -and ((Test-Path "$env:USERPROFILE\.claude") -or $env:CLAUDE_CONFIG_DIR)) {
        $shell = New-Object -ComObject WScript.Shell
        $links = Get-ChildItem -LiteralPath $startup -Filter *.lnk -ErrorAction SilentlyContinue | ForEach-Object { $shell.CreateShortcut($_.FullName) }
        foreach ($l in $links) {
            $path = if ($l.TargetPath -like '*.ahk') { $l.TargetPath } elseif ($l.Arguments -match '([^"]+\.ahk)') { $Matches[1] }
            if ($path -and (Test-Path -LiteralPath $path) -and (Select-String -LiteralPath $path -SimpleMatch 'vefind.ahk' -Quiet)) {
                $link = $l
                $script = $path
                if ($l.TargetPath -like '*.exe' -and (Test-Path -LiteralPath $l.TargetPath)) { $ahk = $l.TargetPath }
            }
        }
        if (-not $script) {
            $script = Get-ChildItem (Split-Path $PROFILE) -Filter *.ahk -ErrorAction SilentlyContinue |
                Where-Object { Select-String -LiteralPath $_.FullName -SimpleMatch 'vefind.ahk' -Quiet } |
                Select-Object -First 1 -ExpandProperty FullName
        }

        $answer = if ($script) { 'yes' } else { $env:VEFIND_PANE }   # with a script it was added before
        if (-not $answer) {
            Write-Host ''
            Write-Host 'Ctrl+G in Claude Code opens vefind in the whole window. With AutoHotkey it opens in a pane'
            Write-Host 'below the conversation, and Ctrl+T works there too. AutoHotkey is a small program that'
            Write-Host 'watches the keyboard; it is downloaded from its own GitHub page and starts with Windows.'
            $answer = try { Read-Host 'Add it? [Y/n]' } catch { 'no' }
        }
        if ($answer -notmatch '^\s*n') {
            if (-not $ahk) {
                $ahk = Join-Path $dir 'AutoHotkey\AutoHotkey64.exe'
                if (-not (Test-Path -LiteralPath $ahk)) { Get-AutoHotkey (Split-Path $ahk) }
            }
            $pane = @('--pane', $ahk)
            if ($script -and (Split-Path $script -Leaf) -ne 'vefind-keys.ahk') { $pane += $script }
        }
    }

    & $exe setup @pane
    if ($LASTEXITCODE -ne 0) { throw 'vefind setup failed' }

    if ($pane) {
        $script = Get-Content -LiteralPath "$env:APPDATA\vefind\autohotkey.txt" -Encoding UTF8 | Select-Object -Last 1
        if (-not $link) {
            New-Item -ItemType Directory -Force $startup | Out-Null
            $link = $shell.CreateShortcut((Join-Path $startup 'vefind keys.lnk'))
        }
        if ($link.TargetPath -ne $ahk) {
            $link.TargetPath = $ahk
            $link.Arguments = "`"$script`""
            $link.WorkingDirectory = Split-Path $script
            $link.Save()
        }
        $isRunning = Get-CimInstance Win32_Process -Filter "Name like 'AutoHotkey%'" | Where-Object { "$($_.CommandLine)".Contains($script) }
        if (-not $isRunning) { Start-Process $ahk -ArgumentList "`"$script`"" -WorkingDirectory (Split-Path $script) }
    }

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
