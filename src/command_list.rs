//! The commands typed before, as one list that fills the window.

use std::time::{Duration, Instant};

use anyhow::Result;
use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use ratatui::text::Span;
use ratatui::{Frame, Terminal};
use unicode_width::UnicodeWidthStr;

use crate::config::Config;
use crate::history::History;
use crate::keys::{Action, Chord};
use crate::search::{Found, Query};
use crate::sys;
use crate::ui::{BAR_BG, BLUE, BRIGHT, DIM, FAINT, FG, GREEN, INPUT_BG, SEL_BG, YELLOW, bold, fill, fit_end, put, put_name, st, thousands};

#[derive(Debug, PartialEq)]
pub enum Picked {
    Nothing,
    Command(String),
    /// The key for files or folders was pressed.
    Other(Action),
}

struct CommandList {
    cfg: Config,
    history: History,
    input: String,
    query: Query,
    found: Found,
    sel: usize,
    top: usize,
    area: Rect,
    last_click: Option<(Instant, usize)>,
    toast: String,
    picked: Option<Picked>,
}

pub fn run(cfg: Config, history: History, words: String) -> Result<Picked> {
    let mut list = CommandList::new(cfg, history, words);
    let (_screen, writer) = sys::Screen::open(None)?;
    let mut term = Terminal::new(CrosstermBackend::new(writer))?;
    loop {
        term.draw(|f| list.draw(f))?;
        list.wait_for_input()?;
        if let Some(picked) = list.picked.take() {
            return Ok(picked);
        }
    }
}

impl CommandList {
    fn new(cfg: Config, history: History, words: String) -> CommandList {
        let mut list = CommandList {
            cfg,
            history,
            input: words,
            query: Query::for_command(""),
            found: Found::default(),
            sel: 0,
            top: 0,
            area: Rect::default(),
            last_click: None,
            toast: String::new(),
            picked: None,
        };
        list.search();
        list
    }

    fn search(&mut self) {
        self.query = Query::for_command(&self.input);
        self.found = self.history.search(&self.query);
        self.sel = 0;
        self.top = 0;
    }

    /// Everything that is waiting, so that pasted text is drawn once.
    fn wait_for_input(&mut self) -> Result<()> {
        loop {
            match event::read()? {
                Event::Key(k) if k.kind != KeyEventKind::Release => self.press(k),
                Event::Mouse(m) => self.mouse(m),
                _ => {}
            }
            if self.picked.is_some() || !event::poll(Duration::ZERO)? {
                return Ok(());
            }
        }
    }

    fn command(&self) -> Option<&str> {
        self.found.hits.get(self.sel).map(|h| self.history.command(h.item.id() as usize))
    }

    fn move_to(&mut self, i: usize) {
        self.sel = i.min(self.found.hits.len().saturating_sub(1));
    }

    fn rows(&self) -> usize {
        usize::from(self.area.height).max(1)
    }

    fn mouse(&mut self, m: MouseEvent) {
        match m.kind {
            MouseEventKind::ScrollDown => self.move_to(self.sel + 3),
            MouseEventKind::ScrollUp => self.move_to(self.sel.saturating_sub(3)),
            MouseEventKind::Down(MouseButton::Left) if self.area.contains((m.column, m.row).into()) => {
                let row = self.top + usize::from(m.row - self.area.y);
                if row >= self.found.hits.len() {
                    return;
                }
                let twice = self.last_click.is_some_and(|(t, r)| r == row && t.elapsed() < Duration::from_millis(400));
                self.last_click = Some((Instant::now(), row));
                self.sel = row;
                if twice {
                    self.act(Action::Accept);
                }
            }
            _ => {}
        }
    }

    fn press(&mut self, k: KeyEvent) {
        self.toast.clear();
        let chord = Chord::of(&k);
        match (self.cfg.action(chord), k.code) {
            (Some(a), _) => self.act(a),
            (None, KeyCode::Char(c)) if chord.is_text() => {
                self.input.push(c);
                self.search();
            }
            (None, KeyCode::Backspace) => {
                self.input.pop();
                self.search();
            }
            (None, KeyCode::Home) => self.move_to(0),
            (None, KeyCode::End) => self.move_to(usize::MAX),
            _ => {}
        }
    }

    fn act(&mut self, a: Action) {
        match a {
            Action::Accept => self.picked = self.command().map(|c| Picked::Command(c.into())),
            Action::Quit => self.picked = Some(Picked::Nothing),
            Action::Files | Action::Folders => self.picked = Some(Picked::Other(a)),
            Action::Up => self.move_to(self.sel.saturating_sub(1)),
            Action::Down | Action::History => self.move_to(self.sel + 1),
            Action::PageUp => self.move_to(self.sel.saturating_sub(self.rows())),
            Action::PageDown => self.move_to(self.sel + self.rows()),
            Action::ClearQuery => {
                self.input.clear();
                self.search();
            }
            Action::DeleteWord => {
                let kept = self.input.trim_end().rfind(' ').map_or(0, |i| i + 1);
                self.input.truncate(kept);
                self.search();
            }
            Action::Copy => {
                if let Some(command) = self.command() {
                    self.toast = sys::copy(command).map_or_else(|e| format!("{e:#}"), |()| "Copied the command".into());
                }
            }
            _ => {}
        }
    }

    fn draw(&mut self, f: &mut Frame) {
        let a = f.area();
        self.area = Rect { y: a.y + 1, height: a.height.saturating_sub(2), ..a };
        if self.sel >= self.top + self.rows() {
            self.top = self.sel + 1 - self.rows();
        }
        self.top = self.top.min(self.sel).min(self.found.hits.len().saturating_sub(self.rows()));
        self.draw_rows(f, self.area);
        self.draw_hints(f, Rect { y: a.bottom().saturating_sub(1), height: 1, ..a });
        self.draw_input(f, Rect { height: 1, ..a });
    }

    fn draw_input(&self, f: &mut Frame, r: Rect) {
        fill(f, r, INPUT_BG);
        let total = self.found.total;
        let info = format!("{} command{} ", thousands(total), if total == 1 { "" } else { "s" });
        let info_w = info.width() as u16;
        let x = put(f, r.x + 1, r.y, 2, vec![Span::styled("❯ ", bold(GREEN))]);
        let room = r.width.saturating_sub(info_w + 6);
        let mut end = x;
        if self.input.is_empty() {
            put(f, x, r.y, room, vec![Span::styled("Type part of the command", st(FAINT))]);
        } else {
            end = put(f, x, r.y, room, vec![Span::styled(fit_end(&self.input, usize::from(room)), bold(BRIGHT))]);
        }
        put(f, r.right().saturating_sub(info_w), r.y, info_w, vec![Span::styled(info, st(DIM))]);
        f.set_cursor_position(Position::new(end, r.y));
    }

    fn draw_rows(&self, f: &mut Frame, area: Rect) {
        if self.found.hits.is_empty() {
            put(f, area.x + 3, area.y, area.width, vec![Span::styled("Nothing found", st(DIM))]);
        }
        for (y, (i, hit)) in (area.y..area.bottom()).zip(self.found.hits.iter().enumerate().skip(self.top)) {
            let selected = i == self.sel;
            if selected {
                fill(f, Rect { y, height: 1, ..area }, SEL_BG);
                put(f, area.x, y, 1, vec![Span::styled("▌", st(GREEN))]);
            }
            let room = Rect { x: area.x + 3, y, width: area.width.saturating_sub(4), height: 1 };
            put_name(f, room, &self.query, self.history.line(hit.item.id() as usize), if selected { bold(BRIGHT) } else { st(FG) }, "");
        }
    }

    fn draw_hints(&self, f: &mut Frame, r: Rect) {
        fill(f, r, BAR_BG);
        if !self.toast.is_empty() {
            put(f, r.x + 1, r.y, r.width - 1, vec![Span::styled(self.toast.as_str(), bold(YELLOW))]);
            return;
        }
        let mut x = r.x + 1;
        for (action, text) in [(Action::Accept, "use it"), (Action::History, "older"), (Action::Copy, "copy"), (Action::ClearQuery, "clear"), (Action::Quit, "close")] {
            let key = self.cfg.label(action);
            let w = (key.width() + 1 + text.width()) as u16;
            if key.is_empty() || x + w > r.right() {
                continue;
            }
            put(f, x, r.y, w, vec![Span::styled(key, bold(BLUE)), Span::styled(format!(" {text}"), st(DIM))]);
            x += w + 3;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;

    fn list(words: &str) -> CommandList {
        let many: String = (1..=20).map(|i| format!("echo {i}\n")).collect();
        let history = History::parse(&format!("{many}git push origin main\nfor ($i) {{`\n  $i`\n}}\ncd C:\\work\ngit status\n"));
        CommandList::new(Config::load(), history, words.into())
    }

    fn press(list: &mut CommandList, key: &str) {
        let chord = Chord::parse(key).unwrap();
        list.press(KeyEvent::new(chord.code, chord.mods));
    }

    #[test]
    fn enter_gives_the_whole_command_back() {
        let mut l = list("");
        press(&mut l, "ctrl-r");
        press(&mut l, "ctrl-r");
        press(&mut l, "enter");
        assert_eq!(l.picked, Some(Picked::Command("for ($i) {\n  $i\n}".into())));

        let mut l = list("git stat");
        assert_eq!(l.command(), Some("git status"));
        press(&mut l, "ctrl-u");
        "cd c:\\w".chars().for_each(|c| l.press(KeyEvent::from(KeyCode::Char(c))));
        assert_eq!(l.command(), Some("cd C:\\work"));
    }

    #[test]
    fn nothing_found_gives_nothing_back() {
        let mut l = list("zzzz");
        ["enter", "down", "pagedown"].iter().for_each(|k| press(&mut l, k));
        assert_eq!(l.picked, None);
        press(&mut l, "esc");
        assert_eq!(l.picked, Some(Picked::Nothing));
    }

    #[test]
    fn the_keys_for_files_and_folders_go_there() {
        for (key, action) in [("ctrl-t", Action::Files), ("ctrl-g", Action::Folders)] {
            let mut l = list("git");
            press(&mut l, key);
            assert_eq!(l.picked, Some(Picked::Other(action)));
        }
    }

    #[test]
    fn a_double_click_takes_the_command() {
        let mut term = Terminal::new(TestBackend::new(60, 8)).unwrap();
        let mut l = list("");
        term.draw(|f| l.draw(f)).unwrap();
        let mut on_row = |kind, row| l.mouse(MouseEvent { kind, column: 5, row, modifiers: ratatui::crossterm::event::KeyModifiers::NONE });
        let click = MouseEventKind::Down(MouseButton::Left);
        on_row(click, 0);
        on_row(click, 1);
        on_row(click, 2);
        on_row(click, 2);
        assert_eq!(l.picked.take(), Some(Picked::Command("cd C:\\work".into())));
        l.mouse(MouseEvent { kind: MouseEventKind::ScrollDown, column: 5, row: 3, modifiers: ratatui::crossterm::event::KeyModifiers::NONE });
        assert_eq!((l.sel, l.picked), (4, None));
    }

    #[test]
    fn the_selected_command_stays_in_view() {
        for height in [1, 2, 3, 12] {
            let mut term = Terminal::new(TestBackend::new(60, height)).unwrap();
            let mut l = list("");
            for key in ["end", "home", "pagedown", "down"] {
                press(&mut l, key);
                term.draw(|f| l.draw(f)).unwrap();
                assert!(l.sel >= l.top && l.sel < l.top + l.rows(), "{key} at height {height}");
            }
        }
        let mut term = Terminal::new(TestBackend::new(60, 4)).unwrap();
        term.draw(|f| list("nothing like this").draw(f)).unwrap();
    }
}
