//! The pane below Claude / Codex. AutoHotkey sends a hidden key, and Windows Terminal opens vefind for it.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::json::{self, Settings};
use crate::shell::PANE_KEYS;

const FOLDERS: [&str; 3] = [
    "Packages\\Microsoft.WindowsTerminal_8wekyb3d8bbwe\\LocalState",
    "Packages\\Microsoft.WindowsTerminalPreview_8wekyb3d8bbwe\\LocalState",
    "Microsoft\\Windows Terminal",
];

/// Adds the panes to every Windows Terminal of this user and gives back the changed or checked files.
pub fn add_panes() -> Result<Vec<PathBuf>> {
    let exe = std::env::current_exe().context("where is vefind.exe?")?;
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default());
    let files: Vec<PathBuf> = FOLDERS.iter().map(|f| local.join(f).join("settings.json")).filter(|f| f.is_file()).collect();
    if files.is_empty() {
        bail!("Windows Terminal was not found. Start it once, then try again");
    }
    for file in &files {
        let mut settings = json::read(file)?;
        if add(&mut settings, &exe.display().to_string())? {
            json::write(file, &settings, "    ")?;
        }
    }
    Ok(files)
}

fn add(settings: &mut Settings, exe: &str) -> Result<bool> {
    let mut changed = false;
    for (action, _, keys) in PANE_KEYS {
        match command_for(settings, keys) {
            Some(command) if command.contains("vefind.exe") => continue,
            Some(command) => bail!("{keys} already does something else in Windows Terminal: {command}"),
            None => {}
        }
        let what = action.name();
        let command = json!({ "action": "splitPane", "split": "down", "size": 0.6, "commandline": format!("\"{exe}\" {what} --claude") });
        // Newer versions keep the keys in a list of their own.
        if settings.contains_key("keybindings") {
            let id = format!("User.vefind.{what}");
            list(settings, "actions")?.push(json!({ "command": command, "id": id }));
            list(settings, "keybindings")?.push(json!({ "id": id, "keys": keys }));
        } else {
            list(settings, "actions")?.push(json!({ "command": command, "keys": keys }));
        }
        changed = true;
    }
    Ok(changed)
}

fn list<'a>(settings: &'a mut Settings, name: &str) -> Result<&'a mut Vec<Value>> {
    let entry = settings.entry(name).or_insert_with(|| json!([]));
    entry.as_array_mut().with_context(|| format!("`{name}` in the settings of Windows Terminal is not a list"))
}

fn command_for(settings: &Settings, keys: &str) -> Option<String> {
    let entries = |name: &str| settings.get(name).and_then(Value::as_array).into_iter().flatten();
    let hit = entries("keybindings").chain(entries("actions")).find(|e| has_keys(e, keys))?;
    let id = hit.get("id");
    let action = entries("actions").find(|a| id.is_some() && a.get("id") == id);
    let command = hit.get("command").or_else(|| action?.get("command")).or(id);
    Some(command.map(Value::to_string).unwrap_or_default())
}

fn has_keys(entry: &Value, wanted: &str) -> bool {
    let sorted = |keys: &str| {
        let mut parts: Vec<String> = keys.to_lowercase().split('+').map(|p| p.trim().to_string()).collect();
        parts.sort();
        parts
    };
    match entry.get("keys") {
        Some(Value::String(keys)) => sorted(keys) == sorted(wanted),
        Some(Value::Array(all)) => all.iter().filter_map(Value::as_str).any(|keys| sorted(keys) == sorted(wanted)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = "C:\\Tools\\vefind.exe";

    fn settings(text: &str) -> Settings {
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn adds_both_panes_once() {
        let mut new = settings(r#"{"actions":[],"keybindings":[{"id":"Terminal.CopyToClipboard","keys":"ctrl+c"}],"theme":"dark"}"#);
        assert!(add(&mut new, EXE).unwrap());
        assert_eq!(new["actions"].as_array().unwrap().len(), 2);
        assert_eq!(new["keybindings"].as_array().unwrap().len(), 3);
        assert_eq!(command_for(&new, "shift+ctrl+g").unwrap(), json!({ "action": "splitPane", "split": "down", "size": 0.6, "commandline": "\"C:\\Tools\\vefind.exe\" folders --claude" }).to_string());
        assert!(!add(&mut new, EXE).unwrap(), "the second time there is nothing to do");
    }

    #[test]
    fn older_versions_keep_the_keys_with_the_action() {
        let mut old = settings(r#"{"actions":[{"command":"paste","keys":"ctrl+v"}]}"#);
        assert!(add(&mut old, EXE).unwrap());
        assert!(!old.contains_key("keybindings"));
        assert_eq!(old["actions"][2]["keys"], "ctrl+shift+g");
        assert!(!add(&mut old, EXE).unwrap());
        assert!(add(&mut Settings::new(), EXE).unwrap());
    }

    #[test]
    fn a_key_that_does_something_else_stays() {
        for taken in [
            r#"{"actions":[{"command":"find","keys":["f3","ctrl+shift+g"]}]}"#,
            r#"{"actions":[{"command":{"action":"splitPane"},"id":"User.Mine"}],"keybindings":[{"id":"User.Mine","keys":"ctrl+shift+g"}]}"#,
            r#"{"keybindings":[{"id":null,"keys":"ctrl+shift+g"}]}"#,
        ] {
            assert!(add(&mut settings(taken), EXE).unwrap_err().to_string().contains("ctrl+shift+g"), "{taken}");
        }
    }
}
