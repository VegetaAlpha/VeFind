//! Inside Claude / Codex: which folder is that session in?
//! A PowerShell prompt can write its folder to `%TEMP%\pwd-by-pid\<PID>`, and AutoHotkey the PID of the
//! pane in use to `target`. Without them the open sessions of Claude are used.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};

use crate::claude;

struct Process {
    id: u32,
    parent: u32,
    name: String,
}

fn processes() -> Vec<Process> {
    let mut all = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return all;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snap, &mut e);
        while more != 0 {
            let end = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
            all.push(Process { id: e.th32ProcessID, parent: e.th32ParentProcessID, name: String::from_utf16_lossy(&e.szExeFile[..end]).to_lowercase() });
            more = Process32NextW(snap, &mut e);
        }
        CloseHandle(snap);
    }
    all
}

fn folder_of(dir: &Path, pid: &str) -> Option<PathBuf> {
    let text = std::fs::read_to_string(dir.join(pid)).ok()?;
    Some(PathBuf::from(text.trim_start_matches('\u{feff}').trim())).filter(|p| p.is_dir())
}

fn from_title(dir: &Path) -> Option<PathBuf> {
    let target = dir.join("target");
    let age = std::fs::metadata(&target).ok()?.modified().ok()?.elapsed().unwrap_or_default();
    if age > Duration::from_secs(15) {
        return None;
    }
    let pid = std::fs::read_to_string(&target).ok()?;
    let _ = std::fs::remove_file(&target);
    let pid = pid.trim_start_matches('\u{feff}').trim();
    pid.parse::<u32>().ok()?;
    folder_of(dir, pid)
}

/// Folders of every PowerShell that is running something; clears files left by closed ones.
fn busy(dir: &Path) -> Vec<PathBuf> {
    let all = processes();
    let shells: HashSet<u32> = all.iter().filter(|p| matches!(p.name.as_str(), "powershell.exe" | "pwsh.exe")).map(|p| p.id).collect();
    let parents: HashSet<u32> = all.iter().filter(|p| p.name != "conhost.exe").map(|p| p.parent).collect();
    let mut found = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Ok(pid) = name.parse::<u32>() else { continue };
        if !shells.contains(&pid) {
            let _ = std::fs::remove_file(e.path());
        } else if parents.contains(&pid) {
            found.extend(folder_of(dir, &name));
        }
    }
    found.sort();
    found.dedup();
    found
}

/// Claude notes every open session in `sessions\<PID>.json`. The one used last comes first.
fn of_claude(dir: &Path, running: &HashSet<u32>) -> Vec<PathBuf> {
    let read = |path: PathBuf| -> Option<(i64, PathBuf)> {
        let pid: u32 = path.file_name()?.to_str()?.strip_suffix(".json")?.parse().ok()?;
        let session: Value = serde_json::from_str(&std::fs::read_to_string(&path).ok()?).ok()?;
        let is_open = running.contains(&pid) && session["kind"] == "interactive";
        let used = session["promptedAt"].as_i64().or(session["startedAt"].as_i64()).unwrap_or(0);
        Some((used, PathBuf::from(session["cwd"].as_str()?))).filter(|s| is_open && s.1.is_dir())
    };
    let mut all: Vec<(i64, PathBuf)> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e| read(e.path())).collect();
    all.sort_by_key(|s| std::cmp::Reverse(s.0));
    let mut seen = HashSet::new();
    all.into_iter().map(|s| s.1).filter(|folder| seen.insert(folder.clone())).collect()
}

/// One folder when it is certain, several when the user has to choose, none when unknown.
pub fn folders() -> Vec<PathBuf> {
    let dir = std::env::temp_dir().join("pwd-by-pid");
    if let Some(folder) = from_title(&dir) {
        return vec![folder];
    }
    let found = busy(&dir);
    if !found.is_empty() {
        return found;
    }
    let running = processes().iter().map(|p| p.id).collect();
    of_claude(&claude::folder().join("sessions"), &running)
}

pub fn is_running(program: &Path) -> bool {
    let name = program.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    processes().iter().any(|p| p.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_claude_sessions_last_used_first() {
        let dir = std::env::temp_dir().join(format!("vefind-sessions-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::create_dir_all(dir.join("b")).unwrap();
        let session = |pid: u32, folder: &str, kind: &str, used: i64| {
            let text = serde_json::json!({ "cwd": dir.join(folder), "kind": kind, "startedAt": 1, "promptedAt": used });
            std::fs::write(dir.join(format!("{pid}.json")), text.to_string()).unwrap();
        };
        session(1, "a", "interactive", 10);
        session(2, "b", "interactive", 20);
        session(3, "b", "interactive", 5);
        session(4, "gone", "interactive", 90);
        session(5, "a", "background", 80);
        session(6, "a", "interactive", 70);
        std::fs::write(dir.join("7.json"), "not json").unwrap();
        std::fs::write(dir.join("1.abc.key"), "").unwrap();
        let running = HashSet::from([1, 2, 3, 4, 5, 7]);
        assert_eq!(of_claude(&dir, &running), [dir.join("b"), dir.join("a")]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
