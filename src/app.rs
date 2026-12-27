//! What vefind is showing and what each key does.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use anyhow::Result;
use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;

use crate::config::Config;
use crate::index::{Index, Item};
use crate::keys::{ACTIONS, Action, Before, Chord};
use crate::lists::{self, Which};
use crate::preview::{self, Preview};
use crate::scan::Source;
use crate::search::{Found, Kind, Lists, Query, Scope, search};
use crate::sys::{self, Drive};
use crate::{recent, shell};

pub enum Msg {
    Input(Event),
    /// No index: the one shown is still right.
    List { job: u64, which: Which, index: Option<Arc<Index>>, done: bool },
    Preview { path: String, preview: Preview },
}

#[derive(Clone, Copy, PartialEq)]
pub enum Target {
    Shell { insert: bool },
    Claude,
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Nothing,
    Go(String),
    Insert(Vec<String>),
}

#[derive(Clone, Copy, PartialEq)]
pub enum Capture {
    No,
    Waiting,
    After(Before),
}

pub struct KeysPage {
    pub sel: usize,
    pub capture: Capture,
}

/// A window over the list.
pub enum Page {
    Keys(KeysPage),
    Menu,
    /// The selected row, see `App::place_of`.
    Places(usize),
}

#[derive(Clone, Copy)]
pub enum Click {
    Do(Action),
    KeyRow(usize),
    Place(usize),
}

/// Where to search.
#[derive(Clone, PartialEq, Debug)]
pub enum Place {
    /// The current folder first, then the usual folders, or the drive that the current folder is on.
    Everywhere,
    OnlyHere,
    Drive(PathBuf),
}

pub struct App {
    pub cfg: Config,
    /// The current folder; in Claude the folders of all sessions when it is not known which one asks.
    pub here: Vec<PathBuf>,
    /// Files, or folders.
    pub files: bool,
    pub place: Place,
    pub drives: Vec<Drive>,
    /// Looking inside this folder, one level.
    pub inside: Option<PathBuf>,
    pub show_all: bool,
    pub input: String,
    pub query: Query,
    pub lists: Lists,
    pub loading: bool,
    pub found: Found,
    pub sel: usize,
    pub top: usize,
    pub marks: Vec<String>,
    pub show_preview: bool,
    pub preview: Option<(String, Preview)>,
    pub preview_top: usize,
    pub page: Option<Page>,
    pub toast: String,
    pub outcome: Option<Outcome>,
    pub keys_changed: bool,
    pub list_area: Rect,
    pub preview_area: Rect,
    pub clicks: Vec<(Rect, Click)>,
    target: Target,
    source: Option<Source>,
    /// The list of the current folder is still being read.
    here_loading: bool,
    picked: Vec<(String, u16)>,
    select_next: Option<String>,
    stale: bool,
    asked: String,
    last_click: Option<(Instant, usize)>,
    job: Arc<AtomicU64>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    ask_preview: Sender<String>,
}

fn preview_worker(tx: Sender<Msg>) -> Sender<String> {
    let (ask, asked) = channel::<String>();
    std::thread::spawn(move || {
        while let Ok(mut path) = asked.recv() {
            while let Ok(newer) = asked.try_recv() {
                path = newer;
            }
            preview::make(Path::new(&path), |preview| {
                let _ = tx.send(Msg::Preview { path: path.clone(), preview });
            });
        }
    });
    ask
}

impl App {
    pub fn new(cfg: Config, files: bool, here: Vec<PathBuf>, target: Target) -> App {
        let (tx, rx) = channel();
        let ask_preview = preview_worker(tx.clone());
        let mut app = App {
            toast: cfg.problems.first().cloned().unwrap_or_default(),
            cfg,
            here,
            files,
            place: Place::Everywhere,
            drives: sys::drives(),
            inside: None,
            show_all: false,
            input: String::new(),
            query: Query::new(""),
            lists: Lists::default(),
            loading: false,
            found: Found::default(),
            sel: 0,
            top: 0,
            marks: vec![],
            show_preview: true,
            preview: None,
            preview_top: 0,
            page: None,
            outcome: None,
            keys_changed: false,
            list_area: Rect::default(),
            preview_area: Rect::default(),
            clicks: vec![],
            target,
            source: None,
            here_loading: false,
            picked: recent::scores(),
            select_next: None,
            stale: false,
            asked: String::new(),
            last_click: None,
            job: Arc::new(AtomicU64::new(0)),
            tx,
            rx,
            ask_preview,
        };
        app.load(false);
        app
    }

    fn kind(&self) -> Kind {
        match (&self.inside, self.files) {
            (Some(_), _) => Kind::Both,
            (None, true) => Kind::Files,
            (None, false) => Kind::Folders,
        }
    }

    fn wanted_source(&self) -> Source {
        if let Some(d) = &self.inside {
            return Source { roots: vec![d.clone()], all: true, depth: 1 };
        }
        let drive = match &self.place {
            Place::Drive(d) => Some(d.clone()),
            _ => self.here.first().and_then(|h| lists::other_drive(&self.cfg, h)),
        };
        lists::everywhere(&self.cfg, drive.as_deref(), self.show_all)
    }

    /// Shows the saved list at once; it is brought up to date in the background.
    fn load(&mut self, again: bool) {
        let source = self.wanted_source();
        if !again && self.source.as_ref() == Some(&source) {
            return self.search(None);
        }
        self.source = Some(source.clone());
        let on_chosen_drive = matches!(self.place, Place::Drive(_));
        let own = if self.inside.is_some() || on_chosen_drive { None } else { lists::on_their_own(&self.here, &source) };
        self.here_loading = own.is_some();
        self.lists.set_here(None, &[]);
        let (index, done) = lists::start(source, own, again, &self.cfg.skip, &self.job, &self.tx).unwrap_or_default();
        self.loading = !done;
        self.set_list(Which::All, Arc::new(index));
    }

    fn set_list(&mut self, which: Which, index: Arc<Index>) {
        let keep = self.selected().filter(|_| self.sel > 0);
        let here: &[PathBuf] = if self.inside.is_some() { &[] } else { &self.here };
        match which {
            Which::All => self.lists.set_all(index, here, &self.picked),
            Which::Here => self.lists.set_here(Some(index), &self.picked),
        }
        self.search(keep);
    }

    fn search(&mut self, keep: Option<String>) {
        self.stale = false;
        let keep = self.select_next.clone().or(keep);
        self.query = Query::new(&self.input);
        let only_here = self.place == Place::OnlyHere && self.inside.is_none();
        self.found = search(&self.lists, &Scope { kind: self.kind(), roots: self.inside.is_none(), only_here }, &self.query);
        self.sel = keep.and_then(|p| self.found.hits.iter().position(|h| self.lists.path(h.item).eq_ignore_ascii_case(&p))).unwrap_or(0);
        if self.sel > 0 {
            self.select_next = None;
        }
        self.top = self.top.min(self.sel);
    }

    pub fn selected_item(&self) -> Option<Item> {
        self.found.hits.get(self.sel).map(|h| h.item)
    }

    pub fn selected(&self) -> Option<String> {
        self.selected_item().map(|i| self.lists.path(i))
    }

    fn picked_paths(&self) -> Vec<String> {
        if self.marks.is_empty() { self.selected().into_iter().collect() } else { self.marks.clone() }
    }

    pub fn run<B: ratatui::backend::Backend>(&mut self, term: &mut ratatui::Terminal<B>) -> Result<Outcome>
    where
        B::Error: std::error::Error + Send + Sync + 'static,
    {
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            sys::go_first();
            while let Ok(e) = ratatui::crossterm::event::read() {
                if tx.send(Msg::Input(e)).is_err() {
                    break;
                }
            }
        });
        loop {
            self.refresh_preview();
            term.draw(|f| crate::ui::draw(f, self))?;
            let first = self.rx.recv()?;
            self.handle(first);
            while self.outcome.is_none()
                && let Ok(m) = self.rx.try_recv()
            {
                self.handle(m);
            }
            if let Some(o) = self.outcome.take() {
                return Ok(o);
            }
            if self.stale {
                self.search(None);
            }
        }
    }

    /// For `--snapshot`: waits until the list and the preview are ready.
    pub fn settle(&mut self) {
        if self.stale {
            self.search(None);
        }
        self.refresh_preview();
        let end = Instant::now() + Duration::from_secs(30);
        while self.is_loading() && Instant::now() < end {
            if let Ok(m) = self.rx.recv_timeout(Duration::from_millis(100)) {
                self.handle(m);
            }
            self.refresh_preview();
        }
        while let Ok(m) = self.rx.recv_timeout(Duration::from_millis(400)) {
            self.handle(m);
            self.refresh_preview();
        }
    }

    pub fn is_loading(&self) -> bool {
        self.loading || self.here_loading
    }

    fn refresh_preview(&mut self) {
        let path = self.selected().filter(|_| self.show_preview).unwrap_or_default();
        if path != self.asked {
            self.asked = path.clone();
            self.preview_top = 0;
            if path.is_empty() {
                self.preview = None;
            } else {
                let _ = self.ask_preview.send(path);
            }
        }
    }

    pub fn handle(&mut self, m: Msg) {
        match m {
            Msg::Input(Event::Key(k)) if k.kind != KeyEventKind::Release => self.press(k),
            Msg::Input(Event::Mouse(m)) => self.mouse(m),
            Msg::Input(_) => {}
            Msg::List { job, which, index, done } if job == self.job.load(SeqCst) => {
                match which {
                    Which::All => self.loading = !done,
                    Which::Here => self.here_loading = !done,
                }
                // Half a list of the current folder would hide what the big list knows about it.
                let useful = which == Which::All || done || !self.lists.has_here();
                if let Some(index) = index.filter(|_| useful) {
                    self.set_list(which, index);
                }
                if !self.is_loading() {
                    self.select_next = None;
                }
            }
            Msg::List { .. } => {}
            Msg::Preview { path, preview } => {
                if path == self.asked {
                    self.preview = Some((path, preview));
                }
            }
        }
    }

    pub fn press(&mut self, k: KeyEvent) {
        let chord = Chord::of(&k);
        match self.page {
            Some(Page::Keys(_)) => return self.press_keys_page(chord),
            Some(Page::Menu) => return self.press_menu(chord),
            Some(Page::Places(sel)) => return self.press_places(chord, sel),
            None => {}
        }
        self.toast.clear();
        if let Some(a) = self.cfg.action(chord) {
            return self.act(a);
        }
        match k.code {
            KeyCode::Char('c') if k.modifiers == KeyModifiers::CONTROL => self.act(Action::Quit),
            KeyCode::Char(c @ (':' | '\\' | '/')) if self.place_typed(c) => {}
            KeyCode::Char(c) if chord.is_text() => {
                self.input.push(c);
                self.stale = true;
            }
            KeyCode::Backspace if self.input.pop().is_some() => self.stale = true,
            KeyCode::Backspace if self.place != Place::Everywhere && self.inside.is_none() => self.go_to(Place::Everywhere),
            KeyCode::Home => self.move_to(0),
            KeyCode::End => self.move_to(usize::MAX),
            _ => {}
        }
    }

    pub fn ask(&mut self, words: String) {
        self.input = words;
        self.stale = true;
    }

    /// `m:` at the start or after a space means drive M, `.\` only the current folder. The other words stay.
    fn place_typed(&mut self, last: char) -> bool {
        let start = self.input.rfind(' ').map_or(0, |i| i + 1);
        let mut word = self.input[start..].chars();
        let (Some(c), None) = (word.next(), word.next()) else { return false };
        let place = match (c, last) {
            (_, ':') => self.drive(c),
            ('.', _) => Some(Place::OnlyHere),
            _ => return false,
        };
        let Some(place) = place else {
            self.toast = format!("There is no drive {}:", c.to_uppercase());
            return false;
        };
        self.input.truncate(start);
        self.go_to(place);
        true
    }

    fn drive(&self, letter: char) -> Option<Place> {
        self.drives.iter().find(|d| d.letter.eq_ignore_ascii_case(&letter)).map(|d| Place::Drive(d.path.clone()))
    }

    /// Everywhere, only here, then every drive.
    pub fn place_of(&self, row: usize) -> Place {
        match row {
            0 => Place::Everywhere,
            1 => Place::OnlyHere,
            _ => Place::Drive(self.drives[row - 2].path.clone()),
        }
    }

    pub fn places(&self) -> usize {
        self.drives.len() + 2
    }

    fn go_to(&mut self, place: Place) {
        self.place = place;
        self.show(self.files);
    }

    pub fn only_here(&mut self, yes: bool) {
        if yes {
            self.go_to(Place::OnlyHere);
        }
    }

    fn show(&mut self, files: bool) {
        self.page = None;
        self.files = files;
        self.inside = None;
        self.sel = 0;
        self.load(false);
    }

    fn press_menu(&mut self, chord: Chord) {
        if let Some(a) = self.cfg.action(chord.in_menu()) {
            self.act(a);
        } else if chord == Chord::plain(KeyCode::Esc) || self.cfg.action(chord) == Some(Action::Menu) {
            self.page = None;
        }
    }

    fn press_places(&mut self, chord: Chord, sel: usize) {
        match chord.code {
            _ if self.cfg.action(chord) == Some(Action::Place) => self.go_to(Place::Everywhere),
            KeyCode::Esc => self.page = None,
            KeyCode::Enter => self.go_to(self.place_of(sel)),
            KeyCode::Up => self.page = Some(Page::Places(sel.saturating_sub(1))),
            KeyCode::Down => self.page = Some(Page::Places((sel + 1).min(self.places() - 1))),
            KeyCode::Char('.') => self.go_to(Place::OnlyHere),
            KeyCode::Char(c) => {
                if let Some(place) = self.drive(c) {
                    self.go_to(place);
                }
            }
            _ => {}
        }
    }

    fn move_to(&mut self, i: usize) {
        self.sel = i.min(self.found.hits.len().saturating_sub(1));
    }

    fn page(&self) -> usize {
        usize::from(self.list_area.height).max(2) - 1
    }

    pub fn act(&mut self, a: Action) {
        if self.stale {
            self.search(None);
        }
        self.page = None;
        match a {
            Action::Files => self.show(true),
            Action::Folders => self.show(false),
            Action::Quit => self.outcome = Some(Outcome::Nothing),
            Action::Place => self.page = Some(Page::Places((0..self.places()).position(|row| self.place_of(row) == self.place).unwrap_or(0))),
            Action::Menu => self.page = Some(Page::Menu),
            Action::Accept => self.accept(false),
            Action::Insert => self.accept(true),
            Action::Open => self.each_then_close(|cfg, p| sys::open(&cfg.editor, p)),
            Action::Edit => self.each_then_close(|cfg, p| sys::edit(&cfg.editor, p)),
            Action::Reveal => self.each_then_close(|_, p| sys::reveal(p)),
            Action::Copy => {
                let paths = self.picked_paths();
                if !paths.is_empty() {
                    self.toast = match sys::copy(&paths.join("\r\n")) {
                        Ok(()) => format!("Copied {}", if paths.len() == 1 { paths[0].clone() } else { format!("{} paths", paths.len()) }),
                        Err(e) => format!("{e:#}"),
                    };
                }
            }
            Action::Into => {
                if let Some(i) = self.selected_item().filter(|i| !i.is_file()) {
                    self.look_inside(PathBuf::from(self.lists.path(i)), None);
                }
            }
            Action::Back => {
                let from = self.inside.clone().or_else(|| self.selected().map(PathBuf::from));
                if let Some(from) = from
                    && let Some(up) = from.parent()
                {
                    self.look_inside(up.to_path_buf(), Some(from.to_string_lossy().into_owned()));
                }
            }
            Action::Start => {
                self.inside = None;
                self.input.clear();
                self.sel = 0;
                self.load(false);
            }
            Action::Mark => {
                if let Some(p) = self.selected() {
                    match self.marks.iter().position(|m| *m == p) {
                        Some(i) => {
                            self.marks.remove(i);
                        }
                        None => self.marks.push(p),
                    }
                    self.move_to(self.sel + 1);
                }
            }
            Action::ClearMarks => self.marks.clear(),
            Action::ShowAll => {
                self.show_all = !self.show_all;
                self.load(false);
            }
            Action::Preview => self.show_preview = !self.show_preview,
            Action::Rescan => self.load(true),
            Action::Keys => self.page = Some(Page::Keys(KeysPage { sel: 0, capture: Capture::No })),
            Action::ClearQuery => {
                self.input.clear();
                self.stale = true;
            }
            Action::DeleteWord => {
                let kept = self.input.trim_end().rfind(' ').map_or(0, |i| i + 1);
                self.input.truncate(kept);
                self.stale = true;
            }
            Action::Up => self.move_to(self.sel.saturating_sub(1)),
            Action::Down => self.move_to(self.sel + 1),
            Action::PageUp => self.move_to(self.sel.saturating_sub(self.page())),
            Action::PageDown => self.move_to(self.sel + self.page()),
            Action::PreviewUp => self.preview_top = self.preview_top.saturating_sub(5),
            Action::PreviewDown => self.scroll_preview(5),
        }
    }

    fn scroll_preview(&mut self, by: usize) {
        let lines = self.preview.as_ref().map_or(0, |p| p.1.lines.len());
        self.preview_top = (self.preview_top + by).min(lines.saturating_sub(usize::from(self.preview_area.height)));
    }

    fn look_inside(&mut self, dir: PathBuf, select: Option<String>) {
        self.inside = Some(dir);
        self.input.clear();
        self.sel = 0;
        self.select_next = select;
        self.load(false);
    }

    fn close(&mut self, paths: &[String], outcome: Outcome) {
        recent::remember(paths);
        self.outcome = Some(outcome);
    }

    fn accept(&mut self, always_insert: bool) {
        let paths = self.picked_paths();
        let Some(first) = paths.first().cloned() else { return };
        if let Some(gone) = paths.iter().find(|p| !Path::new(p).exists()) {
            self.toast = format!("It is gone: {gone}");
            return;
        }
        let go = self.target == Target::Shell { insert: false } && !always_insert && paths.len() == 1 && Path::new(&first).is_dir();
        if go {
            return self.close(&paths, Outcome::Go(first));
        }
        let text = |p: &String| match self.target {
            Target::Claude => for_claude(p),
            Target::Shell { .. } if self.files && self.here.len() == 1 => from_here(p, &self.here[0]),
            Target::Shell { .. } => p.clone(),
        };
        let out = Outcome::Insert(paths.iter().map(text).collect());
        self.close(&paths, out);
    }

    fn each_then_close(&mut self, open: impl Fn(&Config, &str) -> Result<()>) {
        let paths = self.picked_paths();
        if paths.is_empty() {
            return;
        }
        match paths.iter().try_for_each(|p| open(&self.cfg, p)) {
            Ok(()) => self.close(&paths, Outcome::Nothing),
            Err(e) => self.toast = format!("{e:#}"),
        }
    }

    fn press_keys_page(&mut self, chord: Chord) {
        let is_menu = self.cfg.action(chord) == Some(Action::Menu);
        let Some(Page::Keys(page)) = &mut self.page else { return };
        let esc = chord == Chord::plain(KeyCode::Esc);
        let (action, _, default, _) = ACTIONS[page.sel];
        match page.capture {
            Capture::Waiting if esc => page.capture = Capture::After(Before::Esc),
            Capture::Waiting if is_menu && action != Action::Menu => page.capture = Capture::After(Before::Menu),
            Capture::After(_) if esc => {
                page.capture = Capture::No;
                self.toast = "Not changed".into();
            }
            Capture::Waiting => self.set_key(action, Some(chord)),
            Capture::After(Before::Menu) => self.set_key(action, Some(chord.in_menu())),
            Capture::After(before) => self.set_key(action, Some(Chord { before, ..chord })),
            Capture::No if esc => self.page = None,
            Capture::No => {
                self.toast.clear();
                match chord.code {
                    KeyCode::Up => page.sel = page.sel.saturating_sub(1),
                    KeyCode::Down => page.sel = (page.sel + 1).min(ACTIONS.len() - 1),
                    KeyCode::Enter => page.capture = Capture::Waiting,
                    KeyCode::Delete | KeyCode::Backspace => self.set_key(action, Chord::parse(default)),
                    _ => {}
                }
            }
        }
    }

    fn set_key(&mut self, a: Action, chord: Option<Chord>) {
        if let Some(Page::Keys(page)) = &mut self.page {
            page.capture = Capture::No;
        }
        if let Some(why) = chord.and_then(|c| self.cfg.refuse(a, c)) {
            self.toast = why;
            return;
        }
        let saved = self.cfg.set_key(a, chord).and_then(|()| shell::write_files(&self.cfg));
        self.toast = match (saved, chord) {
            (Ok(()), Some(c)) => format!("{} → {}", self.cfg.label_of(c), crate::keys::describe(a)),
            (Ok(()), None) => format!("No key → {}", crate::keys::describe(a)),
            (Err(e), _) => format!("{e:#}"),
        };
        self.keys_changed |= a.is_launch();
    }

    fn mouse(&mut self, m: MouseEvent) {
        let on = |r: Rect| r.contains((m.column, m.row).into());
        let clicked = self.clicks.iter().rev().find(|c| on(c.0)).map(|c| c.1);
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) => match clicked {
                Some(Click::Do(a)) => self.act(a),
                Some(Click::KeyRow(i)) => self.page = Some(Page::Keys(KeysPage { sel: i, capture: Capture::Waiting })),
                Some(Click::Place(row)) => self.go_to(self.place_of(row)),
                None if matches!(self.page, Some(Page::Menu | Page::Places(_))) => self.page = None,
                None if self.page.is_none() && on(self.list_area) => {
                    let row = self.top + usize::from(m.row - self.list_area.y);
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
                None => {}
            },
            MouseEventKind::ScrollDown if on(self.preview_area) => self.scroll_preview(3),
            MouseEventKind::ScrollUp if on(self.preview_area) => self.preview_top = self.preview_top.saturating_sub(3),
            MouseEventKind::ScrollDown => self.move_to(self.sel + 3),
            MouseEventKind::ScrollUp => self.move_to(self.sel.saturating_sub(3)),
            _ => {}
        }
    }

    /// For `--keys`: `rocket<Down><Ctrl-O>`.
    pub fn type_keys(&mut self, text: &str) {
        let mut rest = text;
        while let Some(c) = rest.chars().next() {
            let named = rest.strip_prefix('<').and_then(|r| r.split_once('>')).and_then(|(n, r)| Some((Chord::parse(n)?, r)));
            let (chord, after) = named.unwrap_or((Chord::plain(KeyCode::Char(c)), &rest[c.len_utf8()..]));
            self.press(KeyEvent::new(chord.code, chord.mods));
            rest = after;
            if self.source != Some(self.wanted_source()) || self.is_loading() || rest.starts_with('<') {
                self.settle();
            }
        }
    }
}

/// `@C:\a\` for a folder, `@"C:\a b.txt"` when there is a space.
fn for_claude(path: &str) -> String {
    let path = if Path::new(path).is_dir() { format!("{}\\", path.trim_end_matches('\\')) } else { path.to_string() };
    if path.contains(char::is_whitespace) { format!("@\"{path}\"") } else { format!("@{path}") }
}

/// `C:\here\src\a.ts` → `.\src\a.ts`.
fn from_here(path: &str, cwd: &Path) -> String {
    let here = format!("{}\\", cwd.to_string_lossy().trim_end_matches('\\'));
    match path.get(..here.len()) {
        Some(start) if start.eq_ignore_ascii_case(&here) => format!(".\\{}", &path[here.len()..]),
        _ => path.to_string(),
    }
}

pub fn where_label(app: &App) -> String {
    let list = |v: &[PathBuf]| v.iter().map(|p| sys::short(&p.to_string_lossy())).collect::<Vec<_>>().join(" + ");
    let roots = app.source.as_ref().map(|s| list(&s.roots)).unwrap_or_default();
    match (&app.inside, &app.place) {
        (Some(d), _) => sys::short(&d.to_string_lossy()),
        (_, Place::OnlyHere) => list(&app.here),
        (_, Place::Everywhere) if !app.here.is_empty() => format!("here first, then {roots}"),
        _ => roots,
    }
}

pub fn title(app: &App) -> &'static str {
    match (&app.inside, app.files) {
        (Some(_), _) => "Inside",
        (None, true) => "Files",
        (None, false) => "Folders",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::tests::index_of;

    fn app() -> App {
        let mut app = App::new(Config::load(), false, vec![std::env::temp_dir()], Target::Shell { insert: false });
        app.job.fetch_add(1, SeqCst);
        app.picked.clear();
        app
    }

    #[test]
    fn a_new_list_keeps_the_selected_row() {
        let mut app = app();
        app.set_list(Which::All, Arc::new(index_of("C:\\", &["a\\", "b\\", "c\\", "d\\", "e\\"])));
        app.act(Action::Down);
        app.act(Action::Down);
        app.act(Action::Down);
        assert_eq!(app.selected().unwrap(), "C:\\c");
        app.set_list(Which::All, Arc::new(index_of("C:\\", &["c\\", "x\\"])));
        assert_eq!(app.selected().unwrap(), "C:\\c");
        app.set_list(Which::All, Arc::new(Index::default()));
        assert_eq!(app.selected(), None);
    }

    #[test]
    fn a_place_can_be_typed_before_or_after_the_words() {
        let mut app = app();
        let drive = Place::Drive(std::env::temp_dir());
        app.drives = vec![Drive { path: std::env::temp_dir(), letter: 'M', what: "" }];
        let press = |app: &mut App, keys: &str| keys.chars().for_each(|c| app.press(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)));
        press(&mut app, "x m:");
        assert_eq!((app.input.as_str(), &app.place), ("x ", &drive));
        app.act(Action::Files);
        assert_eq!((app.files, &app.place), (true, &drive), "the other key keeps the place");
        app.act(Action::ClearQuery);
        app.press(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        assert_eq!(app.place, Place::Everywhere);
        press(&mut app, ".\\main.ts a\\b q:");
        assert_eq!((app.input.as_str(), &app.place), ("main.ts a\\b q:", &Place::OnlyHere));
        assert!(app.toast.contains("no drive Q"));
    }

    #[test]
    fn writes_paths_the_way_each_program_wants() {
        assert_eq!(from_here("C:\\Here\\src\\a.ts", Path::new("c:\\here")), ".\\src\\a.ts");
        assert_eq!(from_here("C:\\Hereafter\\a.ts", Path::new("C:\\here")), "C:\\Hereafter\\a.ts");
        assert_eq!(for_claude("C:\\no such\\a.ts"), "@\"C:\\no such\\a.ts\"");
        assert!(for_claude(&std::env::temp_dir().to_string_lossy()).ends_with('\\'));
    }
}
