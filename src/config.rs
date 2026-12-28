//! `config.toml`: folders to search, keys, editor. Changing a key keeps the rest of the file as it is.

use std::path::PathBuf;

use anyhow::{Context, Result};
use toml_edit::{DocumentMut, Item, Table, value};

use crate::keys::{ACTIONS, Action, Before, Chord};
use crate::sys;

const DEFAULT: &str = "\
# Folders that are always searched. ~ is your home folder. Other drives: type m: in vefind.
# Use 'single quotes', so \\ stays as it is.
roots = ['~', 'C:\\projects']

# Folder names that are always left out (Ctrl+X H shows them).
skip = ['node_modules']

# Program for \"open in the editor\".
editor = 'code'

# Easier to change inside vefind: press Ctrl+X, then K.
# 'ctrl-t', 'f2', 'menu e' (Ctrl+X, then E), '' (no key)
[keys]
";

pub struct Config {
    pub roots: Vec<PathBuf>,
    pub skip: Vec<String>,
    pub editor: String,
    pub keys: Vec<(Action, Option<Chord>)>,
    /// Lines in the file that could not be used.
    pub problems: Vec<String>,
}

pub fn file() -> PathBuf {
    sys::config_dir().join("config.toml")
}

fn strings(doc: &DocumentMut, key: &str) -> Option<Vec<String>> {
    Some(doc.get(key)?.as_array()?.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
}

fn expand(path: &str) -> PathBuf {
    let path = path.replace('/', "\\");
    match path.strip_prefix('~') {
        Some(rest) => PathBuf::from(format!("{}{rest}", sys::home().display())),
        None => PathBuf::from(path),
    }
}

impl Config {
    pub fn load() -> Config {
        let text = std::fs::read_to_string(file()).unwrap_or_else(|_| DEFAULT.into());
        Config::parse(&text)
    }

    fn parse(text: &str) -> Config {
        let mut problems = Vec::new();
        let doc = text.trim_start_matches('\u{feff}').parse::<DocumentMut>().unwrap_or_else(|e| {
            problems.push(format!("config.toml: {}", e.message()));
            DEFAULT.parse().expect("the default config is valid")
        });
        let mut keys: Vec<(Action, Option<Chord>)> = ACTIONS.iter().map(|a| (a.0, Chord::parse(a.2))).collect();
        if let Some(t) = doc.get("keys").and_then(Item::as_table) {
            for (name, v) in t.iter() {
                let slot = ACTIONS.iter().position(|a| a.1 == name);
                let chord = v.as_str().and_then(|k| if k.trim().is_empty() { Some(None) } else { Chord::parse(k).map(Some) });
                match (slot, chord) {
                    (Some(i), Some(c)) => keys[i].1 = c,
                    _ => problems.push(format!("config.toml: can't use key {name} = {}", v.to_string().trim())),
                }
            }
        }
        Config {
            roots: strings(&doc, "roots").unwrap_or_else(|| vec!["~".into()]).iter().map(|p| expand(p)).filter(|p| p.is_dir()).collect(),
            skip: strings(&doc, "skip").unwrap_or_default(),
            editor: doc.get("editor").and_then(Item::as_str).unwrap_or("code").to_string(),
            keys,
            problems,
        }
    }

    pub fn key(&self, a: Action) -> Option<Chord> {
        self.keys.iter().find(|k| k.0 == a).and_then(|k| k.1)
    }

    /// `Ctrl+X E`, or nothing when the action has no key.
    pub fn label(&self, a: Action) -> String {
        self.key(a).map(|c| self.label_of(c)).unwrap_or_default()
    }

    pub fn label_of(&self, c: Chord) -> String {
        if c.before == Before::Menu { format!("{} {}", self.label(Action::Menu), c.label()) } else { c.label() }
    }

    pub fn action(&self, pressed: Chord) -> Option<Action> {
        self.keys.iter().find(|k| k.1.is_some_and(|c| c.matches(pressed))).map(|k| k.0)
    }

    /// Why `chord` cannot be the key of `a`.
    pub fn refuse(&self, a: Action, chord: Chord) -> Option<String> {
        if chord.is_text() {
            return Some("A plain letter is for typing: add Ctrl or Alt".into());
        }
        if a.is_launch() && !chord.can_launch() {
            return Some("This one also works in PowerShell and Claude: use Ctrl, Alt, F1-F12, or Esc then a letter".into());
        }
        if a == Action::Menu && chord.before != Before::Nothing {
            return Some("The menu needs one key of its own".into());
        }
        let taken = |c: Chord| c.matches(chord) || chord.matches(c);
        let other = self.keys.iter().find(|k| k.0 != a && k.1.is_some_and(taken))?;
        Some(format!("{} is already used: {}", self.label_of(chord), crate::keys::describe(other.0)))
    }

    pub fn set_key(&mut self, a: Action, chord: Option<Chord>) -> Result<()> {
        let (_, name, default, _) = ACTIONS.iter().find(|x| x.0 == a).context("unknown action")?;
        let text = std::fs::read_to_string(file()).unwrap_or_else(|_| DEFAULT.into());
        let mut doc = text.parse::<DocumentMut>().context("config.toml has an error: fix it first")?;
        let keys = doc.entry("keys").or_insert(Item::Table(Table::new())).as_table_mut().context("[keys] in config.toml is not a table")?;
        let key = chord.map(Chord::config).unwrap_or_default();
        if key == *default {
            keys.remove(name);
        } else {
            keys[name] = value(key);
        }
        save(&doc.to_string())?;
        if let Some(k) = self.keys.iter_mut().find(|k| k.0 == a) {
            k.1 = chord;
        }
        Ok(())
    }
}

fn save(text: &str) -> Result<()> {
    std::fs::create_dir_all(sys::config_dir())?;
    std::fs::write(file(), text).with_context(|| format!("can't write {}", file().display()))
}

pub fn create_if_missing() -> Result<()> {
    if file().exists() { Ok(()) } else { save(DEFAULT) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_keys_and_reports_bad_lines() {
        let c = Config::parse("roots = ['C:\\Windows']\n[keys]\nfiles = 'alt-f'\nplace = ''\nopen = 'nope'\nfoo = 'ctrl-a'\n");
        assert_eq!(c.label(Action::Files), "Alt+F");
        assert_eq!((c.label(Action::Open), c.label(Action::Rescan), c.label(Action::Place)), ("Ctrl+O".into(), "Ctrl+X R".into(), String::new()));
        assert_eq!(c.problems.len(), 2);
        assert!(!Config::parse("roots = [").problems.is_empty());
        assert!(Config::parse(DEFAULT).problems.is_empty());
    }

    #[test]
    fn refuses_keys_that_would_break_something() {
        let c = Config::parse(DEFAULT);
        let no = |a, k| c.refuse(a, Chord::parse(k).unwrap()).is_some();
        assert!(no(Action::Files, "a") && no(Action::Files, "enter") && no(Action::Files, "ctrl-g") && no(Action::Files, "menu f"));
        assert!(!no(Action::Files, "ctrl-p") && !no(Action::Files, "esc f") && !no(Action::Files, "alt-c"));
        assert!(no(Action::Rescan, "menu h") && !no(Action::Rescan, "menu x") && !no(Action::Rescan, "ctrl-e") && no(Action::Menu, "menu x"));
    }
}
