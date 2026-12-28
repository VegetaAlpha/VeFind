//! Every action, its default key, and how a key is written in the config, PowerShell and AutoHotkey.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Action {
    Files,
    Folders,
    Place,
    PlaceBefore,
    Menu,
    Accept,
    Insert,
    Open,
    Edit,
    Reveal,
    Copy,
    Into,
    Back,
    Start,
    Mark,
    MarkUp,
    ClearMarks,
    ShowAll,
    Preview,
    Rescan,
    Keys,
    ClearQuery,
    DeleteWord,
    Up,
    Down,
    PageUp,
    PageDown,
    PreviewUp,
    PreviewDown,
    Quit,
}

/// Action, name in the config, default key (empty = none), what it does.
pub const ACTIONS: [(Action, &str, &str, &str); 30] = [
    (Action::Files, "files", "ctrl-t", "Find a file"),
    (Action::Folders, "folders", "ctrl-g", "Find a folder"),
    (Action::Place, "place", "tab", "Search the next place: only here, then each drive"),
    (Action::PlaceBefore, "place-before", "shift-tab", "Search the place before"),
    (Action::Menu, "menu", "ctrl-x", "More: then one letter"),
    (Action::Accept, "accept", "enter", "Go to the folder / put the file path on the command line"),
    (Action::Insert, "insert", "ctrl-y", "Always put the path on the command line"),
    (Action::Open, "open", "ctrl-o", "Open it: folder in Explorer, file in its app"),
    (Action::Into, "into", "right", "Look inside the folder"),
    (Action::Back, "back", "left", "Up to the parent folder"),
    (Action::Start, "start", "ctrl-r", "Back to the full list"),
    (Action::Mark, "mark", "shift-down", "Select this row and go down"),
    (Action::MarkUp, "mark-up", "shift-up", "Select this row and go up"),
    (Action::Edit, "edit", "menu e", "Open in the editor"),
    (Action::Reveal, "reveal", "menu l", "Show in Explorer"),
    (Action::Copy, "copy", "menu c", "Copy the path"),
    (Action::ShowAll, "show-all", "menu h", "Show / hide hidden and git-ignored names"),
    (Action::Preview, "preview", "menu v", "Show / hide the preview"),
    (Action::ClearMarks, "clear-marks", "menu u", "Unselect all"),
    (Action::Rescan, "rescan", "menu r", "Read the disk again"),
    (Action::Keys, "keys", "menu k", "All keys, and change them"),
    (Action::ClearQuery, "clear-query", "ctrl-u", "Clear what was typed"),
    (Action::DeleteWord, "delete-word", "ctrl-w", "Delete the last word"),
    (Action::Up, "up", "up", "Move up"),
    (Action::Down, "down", "down", "Move down"),
    (Action::PageUp, "page-up", "pageup", "One page up"),
    (Action::PageDown, "page-down", "pagedown", "One page down"),
    (Action::PreviewUp, "preview-up", "shift-pageup", "Scroll the preview up"),
    (Action::PreviewDown, "preview-down", "shift-pagedown", "Scroll the preview down"),
    (Action::Quit, "quit", "esc", "Close"),
];

/// Keys that also work in PowerShell and Claude. The name in the config is the word after `vefind`, too.
pub const LAUNCH: [Action; 2] = [Action::Files, Action::Folders];

impl Action {
    pub fn is_launch(self) -> bool {
        LAUNCH.contains(&self)
    }

    pub fn name(self) -> &'static str {
        ACTIONS.iter().find(|x| x.0 == self).map_or("", |x| x.1)
    }
}

pub fn describe(a: Action) -> &'static str {
    ACTIONS.iter().find(|x| x.0 == a).map_or("", |x| x.3)
}

const NAMED: [(KeyCode, &str, &str); 14] = [
    (KeyCode::Enter, "enter", "Enter"),
    (KeyCode::Tab, "tab", "Tab"),
    (KeyCode::Esc, "esc", "Esc"),
    (KeyCode::Char(' '), "space", "Space"),
    (KeyCode::Up, "up", "↑"),
    (KeyCode::Down, "down", "↓"),
    (KeyCode::Left, "left", "←"),
    (KeyCode::Right, "right", "→"),
    (KeyCode::Home, "home", "Home"),
    (KeyCode::End, "end", "End"),
    (KeyCode::PageUp, "pageup", "PgUp"),
    (KeyCode::PageDown, "pagedown", "PgDn"),
    (KeyCode::Insert, "insert", "Ins"),
    (KeyCode::Delete, "delete", "Del"),
];

const MODS: [(KeyModifiers, &str, &str, &str); 3] =
    [(KeyModifiers::CONTROL, "ctrl-", "Ctrl+", "^"), (KeyModifiers::ALT, "alt-", "Alt+", "!"), (KeyModifiers::SHIFT, "shift-", "Shift+", "+")];

/// What is pressed first, before the key itself.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Before {
    Nothing,
    Esc,
    /// The key of `Action::Menu`.
    Menu,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Chord {
    pub before: Before,
    pub mods: KeyModifiers,
    pub code: KeyCode,
}

impl Chord {
    pub fn parse(text: &str) -> Option<Chord> {
        let text = text.trim().to_lowercase();
        let (before, mut rest) = match (text.strip_prefix("esc "), text.strip_prefix("menu ")) {
            (Some(r), _) => (Before::Esc, r.trim()),
            (_, Some(r)) => (Before::Menu, r.trim()),
            _ => (Before::Nothing, text.as_str()),
        };
        let mut mods = KeyModifiers::NONE;
        while let Some((m, r)) = MODS.iter().find_map(|m| Some((m.0, rest.strip_prefix(m.1)?))).filter(|(_, r)| !r.is_empty()) {
            mods |= m;
            rest = r;
        }
        let mut chars = rest.chars();
        let code = match (chars.next(), chars.next()) {
            (Some(c), None) => KeyCode::Char(c),
            _ => match NAMED.iter().find(|n| n.1 == rest) {
                Some(n) => n.0,
                None => KeyCode::F(rest.strip_prefix('f')?.parse().ok().filter(|n| (1..=12).contains(n))?),
            },
        };
        Some(Chord { before, mods, code })
    }

    pub fn of(e: &KeyEvent) -> Chord {
        let mut mods = e.modifiers & (KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SHIFT);
        let code = match e.code {
            KeyCode::BackTab => {
                mods |= KeyModifiers::SHIFT;
                KeyCode::Tab
            }
            KeyCode::Char(c) => {
                if !c.is_alphabetic() || !mods.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
                    mods -= KeyModifiers::SHIFT;
                }
                KeyCode::Char(c.to_ascii_lowercase())
            }
            c => c,
        };
        Chord { before: Before::Nothing, mods, code }
    }

    pub fn plain(code: KeyCode) -> Chord {
        Chord { before: Before::Nothing, mods: KeyModifiers::NONE, code }
    }

    /// This key pressed while the menu is open; Ctrl may still be down.
    pub fn in_menu(self) -> Chord {
        Chord { before: Before::Menu, mods: self.mods - KeyModifiers::CONTROL, ..self }
    }

    /// Terminals send `Esc c` and `Alt+C` as the same thing, so inside vefind they are.
    pub fn matches(self, pressed: Chord) -> bool {
        self == pressed || (self.before == Before::Esc && pressed == Chord { before: Before::Nothing, mods: self.mods | KeyModifiers::ALT, code: self.code })
    }

    /// A plain letter types text; it cannot be a key.
    pub fn is_text(self) -> bool {
        matches!(self.code, KeyCode::Char(_)) && self.before == Before::Nothing && !self.mods.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
    }

    /// Can open vefind from PowerShell or Claude without breaking normal typing there.
    pub fn can_launch(self) -> bool {
        match self.code {
            _ if self.before == Before::Menu => false,
            KeyCode::Char(c) => c.is_ascii_graphic() && !self.is_text(),
            KeyCode::F(_) => true,
            _ => false,
        }
    }

    fn write(self, first: [&str; 2], mod_name: impl Fn(usize) -> &'static str, key: impl Fn(KeyCode) -> String) -> String {
        let mut s = match self.before {
            Before::Nothing => String::new(),
            Before::Esc => first[0].to_string(),
            Before::Menu => first[1].to_string(),
        };
        for (i, _) in MODS.iter().enumerate().filter(|(_, m)| self.mods.contains(m.0)) {
            s += mod_name(i);
        }
        s + &key(self.code)
    }

    pub fn config(self) -> String {
        self.write(["esc ", "menu "], |i| MODS[i].1, |c| match c {
            KeyCode::F(n) => format!("f{n}"),
            c => NAMED.iter().find(|n| n.0 == c).map(|n| n.1.to_string()).unwrap_or_else(|| letter(c)),
        })
    }

    /// Without the menu key itself: `Config::label` adds it.
    pub fn label(self) -> String {
        self.write(["Esc ", ""], |i| MODS[i].2, |c| match c {
            KeyCode::F(n) => format!("F{n}"),
            c => NAMED.iter().find(|n| n.0 == c).map(|n| n.2.to_string()).unwrap_or_else(|| letter(c).to_uppercase()),
        })
    }

    pub fn powershell(self) -> String {
        self.write(["Escape,", ""], |i| MODS[i].2, |c| if let KeyCode::F(n) = c { format!("F{n}") } else { letter(c) })
    }

    /// Without the leading `Esc`: AutoHotkey handles that part on its own.
    pub fn autohotkey(self) -> String {
        let key = |c| match c {
            KeyCode::F(n) => format!("F{n}"),
            KeyCode::Char(c @ (';' | '`')) => format!("`{c}"),
            c => letter(c),
        };
        Chord { before: Before::Nothing, ..self }.write(["", ""], |i| MODS[i].3, key)
    }
}

fn letter(c: KeyCode) -> String {
    if let KeyCode::Char(c) = c { c.to_string() } else { String::new() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_keys_are_valid_and_different() {
        let set: Vec<_> = ACTIONS.iter().filter(|a| !a.2.is_empty()).collect();
        let all: Vec<Chord> = set.iter().map(|a| Chord::parse(a.2).unwrap_or_else(|| panic!("{}", a.2))).collect();
        for (i, c) in all.iter().enumerate() {
            assert_eq!(c.config(), set[i].2);
            assert!(!all[..i].iter().any(|o| o.matches(*c) || c.matches(*o)), "{}", set[i].1);
        }
    }

    #[test]
    fn writes_keys_for_each_program() {
        let c = |s| Chord::parse(s).unwrap();
        assert_eq!((c("ctrl-t").powershell(), c("ctrl-t").autohotkey(), c("ctrl-t").label()), ("Ctrl+t".into(), "^t".into(), "Ctrl+T".into()));
        assert_eq!((c("esc c").powershell(), c("esc c").autohotkey(), c("esc c").label()), ("Escape,c".into(), "c".into(), "Esc C".into()));
        assert_eq!((c("menu e").config(), c("menu e").label(), c("menu e").can_launch()), ("menu e".into(), "E".into(), false));
        assert_eq!(c("ctrl-shift-f").powershell(), "Ctrl+Shift+f");
        assert_eq!(c("ctrl--").code, KeyCode::Char('-'));
        assert!(Chord::parse("ctrl-foo").is_none() && Chord::parse("f13").is_none() && Chord::parse("").is_none());
    }

    #[test]
    fn esc_c_is_alt_c_inside() {
        let pressed = Chord::of(&KeyEvent::new(KeyCode::Char('c'), KeyModifiers::ALT));
        assert!(Chord::parse("esc c").unwrap().matches(pressed));
        assert!(!Chord::parse("ctrl-c").unwrap().matches(pressed));
    }

    #[test]
    fn a_menu_letter_works_with_ctrl_still_down() {
        let copy = Chord::parse("menu c").unwrap();
        let press = |mods| Chord::of(&KeyEvent::new(KeyCode::Char('c'), mods));
        assert!(copy.matches(press(KeyModifiers::NONE).in_menu()) && copy.matches(press(KeyModifiers::CONTROL).in_menu()));
        assert!(!copy.matches(press(KeyModifiers::NONE)));
    }
}
