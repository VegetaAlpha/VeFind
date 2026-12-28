//! Writes the two files that connect vefind to PowerShell (`vefind.ps1`) and, inside Claude / Codex,
//! to AutoHotkey (`vefind.ahk`). Written again every time a key changes.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::config::Config;
use crate::keys::{Action, Before, Chord, LAUNCH, describe};
use crate::sys;

/// Keys that only AutoHotkey and Windows Terminal use between them.
const TERMINAL_KEYS: [(Action, &str); 2] = [(Action::Files, "^!+t"), (Action::Folders, "^+g")];

const POWERSHELL: &str = r#"# Written by vefind. Change keys inside vefind (Ctrl+X K), not here.
$global:VefindExe = '@EXE@'
$global:VefindFile = $PSCommandPath

foreach ($chord in $global:VefindChords) { Remove-PSReadLineKeyHandler -Chord $chord }
$global:VefindChords = @(@CHORDS@)

function global:Read-Vefind([string[]] $Arguments) {
    $before = [Console]::OutputEncoding
    [Console]::OutputEncoding = New-Object Text.UTF8Encoding $false
    try { & $global:VefindExe @Arguments } finally { [Console]::OutputEncoding = $before }
    if ($LASTEXITCODE -eq 3) { . $global:VefindFile }
}

function global:Invoke-Vefind([string] $What) {
    $line = $null; $cursor = $null
    [Microsoft.PowerShell.PSConsoleReadLine]::GetBufferState([ref] $line, [ref] $cursor)
    $arguments = @($What)
    if ($line.Trim()) { $arguments += '--insert' }
    $out = @(Read-Vefind $arguments)
    [Microsoft.PowerShell.PSConsoleReadLine]::InvokePrompt()
    if ($out.Count -lt 2) { return }

    $paths = ($out[1..($out.Count - 1)] | ForEach-Object { "'" + ($_ -replace "'", "''") + "'" }) -join ' '
    if ($out[0] -eq 'cd') {
        [Microsoft.PowerShell.PSConsoleReadLine]::RevertLine()
        [Microsoft.PowerShell.PSConsoleReadLine]::Insert("Set-Location -LiteralPath $paths")
        [Microsoft.PowerShell.PSConsoleReadLine]::AcceptLine()
    } else {
        [Microsoft.PowerShell.PSConsoleReadLine]::Insert("$paths ")
    }
}

# The list opens below the prompt. The window may scroll for it, so the prompt is drawn where it is then.
function global:Invoke-VefindHistory {
    $line = $null; $cursor = $null
    [Microsoft.PowerShell.PSConsoleReadLine]::GetBufferState([ref] $line, [ref] $cursor)
    [Microsoft.PowerShell.PSConsoleReadLine]::SetCursorPosition(0)
    $options = Get-PSReadLineOption
    $arguments = @('history')
    if ($options.HistorySavePath) { $arguments += '--history', $options.HistorySavePath }
    $env:VEFIND_LINE = $line
    try { $out = @(Read-Vefind $arguments) } finally { $env:VEFIND_LINE = $null }
    [Microsoft.PowerShell.PSConsoleReadLine]::InvokePrompt($null, [Console]::CursorTop - $options.ExtraPromptLineCount)

    if ($out.Count -ge 2 -and $out[0] -eq 'command') {
        [Microsoft.PowerShell.PSConsoleReadLine]::Replace(0, $line.Length, ($out[1..($out.Count - 1)] -join "`n"))
        return
    }
    [Microsoft.PowerShell.PSConsoleReadLine]::SetCursorPosition($cursor)
    if ($out.Count -ge 2 -and $out[0] -eq 'open') { Invoke-Vefind $out[1] }
}

function global:vefind {
    if ($args.Count -gt 0) { & $global:VefindExe @args; return }
    $out = @(Read-Vefind @('folders'))
    if ($out.Count -lt 2) { return }
    if ($out[0] -eq 'cd') { Set-Location -LiteralPath $out[1] } else { $out[1..($out.Count - 1)] }
}

"#;

const AUTOHOTKEY: &str = "\
; Written by vefind. Change keys inside vefind (Ctrl+X K), not here.\r
; vefind itself uses the same keys, so they are left alone while it is open.\r
VefindAsks() => InAI() && WinGetTitle(\"A\") != \"vefind\"\r
#HotIf VefindAsks()\r
";

const RELOAD: &str = "\
VefindTime := FileGetTime(A_LineFile)
VefindWatch() {
    try {
        if (FileGetTime(A_LineFile) != VefindTime)
            Reload
    }
}
SetTimer VefindWatch, 2000
";

pub fn powershell_file() -> PathBuf {
    sys::config_dir().join("vefind.ps1")
}

pub fn autohotkey_file() -> PathBuf {
    sys::config_dir().join("vefind.ahk")
}

fn powershell(cfg: &Config, exe: &Path) -> String {
    let quote = |s: String| format!("'{}'", s.replace('\'', "''"));
    let keys: Vec<(String, Action)> = LAUNCH.iter().filter_map(|a| Some((quote(cfg.key(*a)?.powershell()), *a))).collect();
    let chords = keys.iter().map(|k| k.0.as_str()).collect::<Vec<_>>().join(", ");
    let mut s = POWERSHELL.replace("'@EXE@'", &quote(exe.display().to_string())).replace("@CHORDS@", &chords);
    for (chord, action) in keys {
        let (name, what) = (action.name(), describe(action));
        let run = if action == Action::History { "Invoke-VefindHistory".into() } else { format!("Invoke-Vefind '{name}'") };
        s += &format!("Set-PSReadLineKeyHandler -Chord {chord} -BriefDescription 'vefind {name}' -Description 'vefind: {what}' -ScriptBlock {{ {run} }}\n");
    }
    s.replace('\n', "\r\n")
}

fn autohotkey(cfg: &Config) -> String {
    let keys: Vec<(Chord, &str)> = TERMINAL_KEYS.iter().filter_map(|(a, send)| Some((cfg.key(*a)?, *send))).collect();
    let mut s = String::from(AUTOHOTKEY);
    for (c, send) in keys.iter().filter(|(c, _)| c.before == Before::Nothing) {
        s += &format!("${}::OpenPicker(\"{send}\")\r\n", c.autohotkey());
    }
    if keys.iter().any(|(c, _)| c.before == Before::Esc) {
        s += "~Esc:: {\r\n    global escAt\r\n    escAt := A_TickCount\r\n}\r\n#HotIf VefindAsks() && (A_TickCount - escAt < EscWindow)\r\n";
        for (c, send) in keys.iter().filter(|(c, _)| c.before == Before::Esc) {
            s += &format!("${}:: {{\r\n    global escAt\r\n    escAt := 0\r\n    OpenPicker(\"{send}\")\r\n}}\r\n", c.autohotkey());
        }
    }
    s + "#HotIf\r\n" + &RELOAD.replace('\n', "\r\n")
}

pub fn write_files(cfg: &Config) -> Result<()> {
    let exe = std::env::current_exe().context("where is vefind.exe?")?;
    std::fs::create_dir_all(sys::config_dir())?;
    let bom = |s: String| format!("\u{feff}{s}");
    std::fs::write(powershell_file(), bom(powershell(cfg, &exe))).context("can't write vefind.ps1")?;
    std::fs::write(autohotkey_file(), bom(autohotkey(cfg))).context("can't write vefind.ahk")
}
