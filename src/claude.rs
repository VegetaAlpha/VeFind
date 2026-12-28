//! Ctrl+G in Claude Code opens the prompt in an editor. vefind is that editor, for Claude only: it adds
//! `@path` to the prompt. Any other file goes to Notepad, which is what Claude opens without vefind.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde_json::{Map, Value};

use crate::sys;

const EDITORS: [&str; 2] = ["VISUAL", "EDITOR"];

#[derive(Debug, PartialEq)]
pub enum Connected {
    Yes,
    NoClaude,
    OtherEditor(String),
}

pub fn settings_file() -> PathBuf {
    let folder = std::env::var_os("CLAUDE_CONFIG_DIR").map_or_else(|| sys::home().join(".claude"), PathBuf::from);
    folder.join("settings.json")
}

/// Sets vefind as the editor of Claude, unless another editor was chosen already.
pub fn connect() -> Result<Connected> {
    let exe = std::env::current_exe().context("where is vefind.exe?")?;
    let chosen = EDITORS.iter().filter_map(|name| std::env::var(name).ok()).find(|e| is_other(e));
    match chosen {
        Some(editor) => Ok(Connected::OtherEditor(editor)),
        None => write_setting(&settings_file(), &format!("\"{}\" claude", exe.display())),
    }
}

fn is_other(editor: &str) -> bool {
    !editor.trim().is_empty() && !editor.contains("vefind.exe")
}

fn write_setting(file: &Path, command: &str) -> Result<Connected> {
    if !file.parent().is_some_and(Path::is_dir) {
        return Ok(Connected::NoClaude);
    }
    let before = if file.exists() { std::fs::read_to_string(file)? } else { String::new() };
    let json = before.trim_start_matches('\u{feff}');
    let mut settings: Map<String, Value> = if json.trim().is_empty() {
        Map::new()
    } else {
        serde_json::from_str(json).with_context(|| format!("left alone, it can't be read: {}", file.display()))?
    };
    let Some(env) = settings.entry("env").or_insert_with(|| Map::new().into()).as_object_mut() else {
        bail!("left alone, `env` is not a list of names: {}", file.display());
    };
    if let Some(editor) = EDITORS.iter().filter_map(|name| env.get(*name)?.as_str()).find(|e| is_other(e)) {
        return Ok(Connected::OtherEditor(editor.to_string()));
    }
    if env.get("VISUAL").and_then(Value::as_str) == Some(command) {
        return Ok(Connected::Yes);
    }
    env.insert("VISUAL".into(), command.into());

    if file.exists() {
        std::fs::copy(file, file.with_extension("json.bak-vefind"))?;
    }
    let new = file.with_extension("json.new-vefind");
    std::fs::write(&new, serde_json::to_string_pretty(&settings)? + "\n")?;
    std::fs::rename(&new, file).with_context(|| format!("can't write {}", file.display()))?;
    Ok(Connected::Yes)
}

pub fn is_prompt(file: &Path) -> bool {
    file.file_name().is_some_and(|n| n.to_string_lossy().starts_with("claude-prompt-"))
}

pub fn add_to_prompt(file: &Path, paths: &[String]) -> Result<()> {
    let prompt = std::fs::read_to_string(file).context("can't read the prompt")?;
    let gap = if prompt.is_empty() || prompt.ends_with(char::is_whitespace) { "" } else { " " };
    std::fs::write(file, format!("{prompt}{gap}{} ", paths.join(" "))).context("can't write the prompt")
}

pub fn open_in_notepad(file: &Path) -> Result<()> {
    Command::new("notepad").arg(file).status().context("can't start Notepad")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const OURS: &str = "\"C:\\Program Files\\vefind.exe\" claude";

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("vefind-claude-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn adds_one_setting_and_keeps_the_rest() {
        let dir = folder("keep");
        let file = dir.join("settings.json");
        let before = "{\n  \"theme\": \"tối\",\n  \"env\": {\n    \"B\": \"1\"\n  },\n  \"a\": [\n    1.5\n  ]\n}\n";
        std::fs::write(&file, before).unwrap();
        assert_eq!(write_setting(&file, OURS).unwrap(), Connected::Yes);
        let after = std::fs::read_to_string(&file).unwrap();
        let line = "    \"B\": \"1\",\n    \"VISUAL\": \"\\\"C:\\\\Program Files\\\\vefind.exe\\\" claude\"\n";
        assert_eq!(after, before.replace("    \"B\": \"1\"\n", line));
        assert_eq!(std::fs::read_to_string(dir.join("settings.json.bak-vefind")).unwrap(), before);

        std::fs::remove_file(dir.join("settings.json.bak-vefind")).unwrap();
        assert_eq!(write_setting(&file, OURS).unwrap(), Connected::Yes);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "nothing is written the second time");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn leaves_other_editors_and_broken_files_alone() {
        let dir = folder("alone");
        let file = dir.join("settings.json");
        let own = "{\"env\":{\"EDITOR\":\"code --wait\"}}";
        std::fs::write(&file, own).unwrap();
        assert_eq!(write_setting(&file, OURS).unwrap(), Connected::OtherEditor("code --wait".into()));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), own);
        for broken in ["{\"env\":", "[]", "{\"env\": 1}"] {
            std::fs::write(&file, broken).unwrap();
            assert!(write_setting(&file, OURS).is_err());
            assert_eq!(std::fs::read_to_string(&file).unwrap(), broken);
        }
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(write_setting(&file, OURS).unwrap(), Connected::NoClaude);
    }

    #[test]
    fn an_old_place_of_vefind_is_replaced() {
        let dir = folder("moved");
        let file = dir.join("settings.json");
        std::fs::write(&file, "\u{feff}{\"env\":{\"VISUAL\":\"D:\\\\old\\\\vefind.exe claude\"}}").unwrap();
        assert_eq!(write_setting(&file, OURS).unwrap(), Connected::Yes);
        assert!(std::fs::read_to_string(&file).unwrap().contains("Program Files"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn paths_go_behind_the_prompt() {
        let dir = folder("prompt");
        let file = dir.join("claude-prompt-1.md");
        let paths = ["@C:\\a\\".to_string(), "@\"C:\\b c.ts\"".to_string()];
        for (before, after) in [("", ""), ("xem giúp", "xem giúp "), ("look at ", "look at "), ("one\n", "one\n")] {
            std::fs::write(&file, before).unwrap();
            add_to_prompt(&file, &paths).unwrap();
            assert_eq!(std::fs::read_to_string(&file).unwrap(), format!("{after}@C:\\a\\ @\"C:\\b c.ts\" "));
        }
        assert!(is_prompt(&file) && !is_prompt(&dir.join("COMMIT_EDITMSG")));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
