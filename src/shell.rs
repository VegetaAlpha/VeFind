//! Writes the files that connect vefind to PowerShell (`vefind.ps1`) and, inside Claude / Codex, to
//! AutoHotkey: `vefind.ahk` has the keys and is written again every time a key changes, `vefind-keys.ahk`
//! is the script around it, for people without a script of their own.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::config::Config;
use crate::keys::{Action, Before, Chord, LAUNCH, describe};
use crate::{session, sys};

/// Keys that only AutoHotkey and Windows Terminal use between them, as each of them writes it.
pub const PANE_KEYS: [(Action, &str, &str); 2] = [(Action::Files, "^!+t", "ctrl+alt+shift+t"), (Action::Folders, "^+g", "ctrl+shift+g")];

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
    $history = (Get-PSReadLineOption).HistorySavePath
    if ($history) { $arguments += '--history', $history }
    if ($What -eq 'history') { $env:VEFIND_LINE = $line }
    try { $out = @(Read-Vefind $arguments) } finally { $env:VEFIND_LINE = $null }
    [Microsoft.PowerShell.PSConsoleReadLine]::InvokePrompt()
    if ($out.Count -lt 2) { return }

    if ($out[0] -eq 'command') {
        [Microsoft.PowerShell.PSConsoleReadLine]::Replace(0, $line.Length, ($out[1..($out.Count - 1)] -join "`n"))
        return
    }
    if ($out[0] -eq 'open') { Invoke-Vefind $out[1]; return }

    $paths =($out[1..($out.Count - 1)] | ForEach-Object { "'" + ($_ -replace "'", "''") + "'" }) -join ' '
    if ($out[0] -eq 'cd') {
        [Microsoft.PowerShell.PSConsoleReadLine]::RevertLine()
        [Microsoft.PowerShell.PSConsoleReadLine]::Insert("Set-Location -LiteralPath $paths")
        [Microsoft.PowerShell.PSConsoleReadLine]::AcceptLine()
    } else {
        [Microsoft.PowerShell.PSConsoleReadLine]::Insert("$paths ")
    }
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

const SCRIPT: &str = r#"; Written by vefind, don't change it here.
; Ctrl+G and Ctrl+T in Claude / Codex open vefind in a pane below the conversation. Only Windows
; Terminal, and only while Claude or Codex is in front. To stop it: right-click its icon near the
; clock, Exit. To stop it for good, also delete "vefind keys" from the folder shell:startup.
#Requires AutoHotkey v2.0
#SingleInstance Force
A_IconTip := "vefind: Ctrl+G and Ctrl+T in Claude / Codex"

EscWindow := 500
escAt := 0
pasteUntil := 0

; Claude puts a sign and a space in front of the title.
InAI() {
    if !WinActive("ahk_exe WindowsTerminal.exe")
        return false
    title := WinGetTitle("A")
    if title ~= "i)^(PS |Windows PowerShell|PowerShell|Administrator:)"
        return false
    return title ~= "i)(^|\s|\\)(claude|codex)(\.exe|\.cmd)?(\s|$)" || title ~= "^[^\x00-\x7F]\s"
}

; Windows Terminal opens the pane for this key.
OpenPicker(keys) {
    global pasteUntil
    pasteUntil := A_TickCount + 120000
    Send keys
}

; vefind copies "@path" and closes the pane.
OnClipboardChange(PastePath)
PastePath(kind) {
    global pasteUntil
    if (kind != 1 || A_TickCount > pasteUntil || SubStr(A_Clipboard, 1, 1) != "@")
        return
    pasteUntil := 0
    Sleep 300
    if WinActive("ahk_exe WindowsTerminal.exe")
        Send "^+v"
}

#Include *i %A_ScriptDir%\vefind.ahk
"#;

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
        s += &format!("Set-PSReadLineKeyHandler -Chord {chord} -BriefDescription 'vefind {name}' -Description 'vefind: {what}' -ScriptBlock {{ Invoke-Vefind '{name}' }}\n");
    }
    s.replace('\n', "\r\n")
}

fn autohotkey(cfg: &Config) -> String {
    let keys: Vec<(Chord, &str)> = PANE_KEYS.iter().filter_map(|(a, send, _)| Some((cfg.key(*a)?, *send))).collect();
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

fn bom(s: String) -> String {
    format!("\u{feff}{s}")
}

/// Which AutoHotkey runs which script: two lines.
fn script_note() -> PathBuf {
    sys::config_dir().join("autohotkey.txt")
}

/// Keeps in mind how the keys for Claude are started. Without `own` it is the script of vefind.
pub fn use_script(autohotkey: &Path, own: Option<&Path>) -> Result<PathBuf> {
    let script = match own {
        Some(script) => script.to_path_buf(),
        None => {
            let script = sys::config_dir().join("vefind-keys.ahk");
            std::fs::write(&script, bom(SCRIPT.replace('\n', "\r\n"))).context("can't write vefind-keys.ahk")?;
            script
        }
    };
    std::fs::write(script_note(), format!("{}\n{}\n", autohotkey.display(), script.display()))?;
    Ok(script)
}

/// Starts the script again when its AutoHotkey is not running any more.
pub fn wake_script() -> Result<()> {
    let Ok(note) = std::fs::read_to_string(script_note()) else { return Ok(()) };
    let mut lines = note.lines().map(Path::new);
    match (lines.next(), lines.next()) {
        (Some(program), Some(script)) if program.is_file() && script.is_file() && !session::is_running(program) => sys::start_script(program, script),
        _ => Ok(()),
    }
}

pub fn write_files(cfg: &Config) -> Result<()> {
    let exe = std::env::current_exe().context("where is vefind.exe?")?;
    std::fs::create_dir_all(sys::config_dir())?;
    std::fs::write(powershell_file(), bom(powershell(cfg, &exe))).context("can't write vefind.ps1")?;
    std::fs::write(autohotkey_file(), bom(autohotkey(cfg))).context("can't write vefind.ahk")
}
