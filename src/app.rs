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
use crate::history::History;
use crate::index::{Index, Item};
use crate::keys::{ACTIONS, Action, Before, Chord};
use crate::lists::{self, Which};
use crate::preview::{self, Preview};
use crate::scan::Source;
use crate::search::{Fit, Found, Kind, Lists, Query, Scope, search};
use crate::sys::{self, Drive};
use crate::{recent, shell};

pub enum Msg {
    Input(Event),
    /// No index: the one shown is still right.
    List { job: u64, which: Which, index: Option<Arc<Index>>, done: bool },
    Preview { path: String, preview: Preview },
}

/// What is being looked for.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum What {
    Folders,
    Files,
    /// The commands typed in PowerShell before.
    Commands,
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
    Command(String),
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
}

#[derive(Clone, Copy)]
pub enum Click {
    Do(Action),
    KeyRow(usize),
    /// Its number in `App::places`.
    Place(usize),
    /// Select this row of the list, or take it out again.
    Mark(usize),
    /// Take this one out of `App::marks`.
    Unmark(usize),
}

/// A row that was selected. It stays when something else is searched.
#[derive(Clone, PartialEq, Debug)]
pub struct Mark {
    pub path: String,
    pub is_file: bool,
}

/// Where a name was found that is not in the normal list.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Elsewhere {
    Hidden,
    Drive(char),
}

/// Where to search.
#[derive(Clone, PartialEq, Debug)]
pub enum Place {
    /// The current folder first, then the usual folders, or the drive that the current folder is on.
    Everywhere,
    OnlyHere,
    Drive(PathBuf),
}

const NOT_FOR_COMMANDS: [Action; 8] = [Action::Open, Action::OpenOther, Action::Mark, Action::MarkUp, Action::Into, Action::Back, Action::Place, Action::ShowAll];

pub struct App {
    pub cfg: Config,
    /// The current folder; in Claude the folders of all sessions when it is not known which one asks.
    pub here: Vec<PathBuf>,
    pub what: What,
    pub place: Place,
    pub drives: Vec<Drive>,
    /// Looking inside this folder, one level.
    pub inside: Option<PathBuf>,
    pub show_all: bool,
    pub input: String,
    pub query: Query,
    pub found_on: Option<Elsewhere>,
    pub loading: bool,
    pub found: Found,
    pub sel: usize,
    pub top: usize,
    pub marks: Vec<Mark>,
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
    history: History,
    history_file: PathBuf,
    source: Option<Source>,
    lists: Lists,
    /// The saved lists of the other drives, opened when they are needed.
    other_drives: Option<Vec<(char, Lists)>>,
    /// The usual folders with hidden names, asked for when a search needs it.
    hidden: Option<Lists>,
    hidden_asked: bool,
    hidden_loading: bool,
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
    pub fn new(cfg: Config, what: What, here: Vec<PathBuf>, target: Target, history_file: PathBuf) -> App {
        let (tx, rx) = channel();
        let ask_preview = preview_worker(tx.clone());
        let mut app = App {
            toast: cfg.problems.first().cloned().unwrap_or_default(),
            cfg,
            here,
            what,
            place: Place::Everywhere,
            drives: sys::drives(),
            inside: None,
            show_all: false,
            input: String::new(),
            query: Query::new(""),
            found_on: None,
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
            history: History::default(),
            history_file,
            source: None,
            lists: Lists::default(),
            other_drives: None,
            hidden: None,
            hidden_asked: false,
            hidden_loading: false,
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
        match (&self.inside, self.what) {
            (Some(_), _) => Kind::Both,
            (None, What::Files) => Kind::Files,
            (None, _) => Kind::Folders,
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
        if self.is_history() {
            self.history = History::load(&self.history_file);
            return self.search(None);
        }
        let source = self.wanted_source();
        if !again && self.source.as_ref() == Some(&source) {
            return self.search(None);
        }
        self.source = Some(source.clone());
        self.other_drives = None;
        self.hidden = None;
        self.hidden_asked = false;
        self.hidden_loading = false;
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
            Which::Hidden => self.hidden.get_or_insert_default().set_all(index, here, &[]),
        }
        if !self.is_history() {
            self.search(keep);
        }
    }

    /// The list that `found` is about.
    pub fn lists(&self) -> &Lists {
        let other = match self.found_on {
            None => None,
            Some(Elsewhere::Hidden) => self.hidden.as_ref(),
            Some(Elsewhere::Drive(c)) => self.other_drives.as_ref().and_then(|all| all.iter().find(|d| d.0 == c)).map(|d| &d.1),
        };
        other.unwrap_or(&self.lists)
    }

    fn search(&mut self, keep: Option<String>) {
        self.stale = false;
        if self.is_history() {
            self.query = Query::for_command(&self.input);
            self.found = self.history.search(&self.query);
            self.found_on = None;
            self.sel = 0;
            self.top = 0;
            return;
        }
        let keep = self.select_next.clone().or(keep);
        self.query = Query::new(&self.input);
        let only_here = self.place == Place::OnlyHere && self.inside.is_none();
        let scope = Scope { kind: self.kind(), roots: self.inside.is_none(), only_here };
        self.found = search(&self.lists, &scope, &self.query);
        self.found_on = None;
        if self.can_look_elsewhere() && !self.query.is_empty() && self.found.fit() >= Fit::Scattered {
            self.search_elsewhere(&scope);
        }
        self.sel = keep.and_then(|p| self.found.hits.iter().position(|h| self.lists().path(h.item).eq_ignore_ascii_case(&p))).unwrap_or(0);
        if self.sel > 0 {
            self.select_next = None;
        }
        self.top = self.top.min(self.sel);
    }

    pub fn is_history(&self) -> bool {
        self.what == What::Commands
    }

    /// Claude has its own history, a PowerShell command is of no use there.
    pub fn has_history(&self) -> bool {
        self.target != Target::Claude
    }

    fn can_look_elsewhere(&self) -> bool {
        self.inside.is_none() && !self.is_history() && !matches!(self.place, Place::Drive(_))
    }

    /// Hidden names in the current folder come first, then the other drives, then all hidden names.
    fn search_elsewhere(&mut self, scope: &Scope) {
        self.ask_for_hidden();
        if !scope.only_here && self.other_drives.is_none() {
            self.other_drives = Some(self.open_other_drives());
        }
        let named = |lists: &Lists, only_here| Some(search(lists, &Scope { only_here, ..*scope }, &self.query)).filter(|f| f.fit() == Fit::Name);
        let in_hidden = || Some((Elsewhere::Hidden, named(self.hidden.as_ref()?, scope.only_here)?));
        let on_drives = || self.other_drives.as_ref()?.iter().find_map(|(letter, lists)| Some((Elsewhere::Drive(*letter), named(lists, false)?)));
        let hidden_here = self.hidden.as_ref().is_some_and(|h| named(h, true).is_some());
        let hit = if hidden_here || scope.only_here { in_hidden() } else { on_drives().or_else(in_hidden) };
        if let Some((place, found)) = hit {
            self.found = found;
            self.found_on = Some(place);
        }
    }

    /// Only for the usual folders: a whole drive with its hidden names is too much to read unasked.
    fn ask_for_hidden(&mut self) {
        let usual = self.source.as_ref().is_some_and(|s| !s.all && s.roots == self.cfg.roots);
        if usual && !self.hidden_asked {
            self.hidden_asked = true;
            self.hidden_loading = true;
            lists::follow_hidden(&self.cfg, &self.job, &self.tx);
        }
    }

    /// ` here, on C: M: or among hidden names` after the name was in none of them.
    pub fn also_searched(&self) -> String {
        if !self.can_look_elsewhere() || self.query.is_empty() {
            return String::new();
        }
        let drives = self.other_drives.as_ref().filter(|d| !d.is_empty() && self.place == Place::Everywhere);
        let on_drives = drives.map(|d| format!(" on{}", d.iter().map(|d| format!(" {}:", d.0)).collect::<String>()));
        let hidden = self.hidden.as_ref().map(|_| " among hidden names".to_string());
        match (on_drives, hidden) {
            (None, None) => String::new(),
            (Some(one), None) | (None, Some(one)) => format!(" here or{one}"),
            (Some(drives), Some(hidden)) => format!(" here,{drives} or{hidden}"),
        }
    }

    pub fn is_looking_elsewhere(&self) -> bool {
        !self.is_history() && self.hidden_loading
    }

    /// Only lists that were saved before: reading a drive can take minutes.
    /// What was often picked is left out, looking that up is most of the work.
    fn open_other_drives(&self) -> Vec<(char, Lists)> {
        let open = |d: &Drive| {
            let source = lists::everywhere(&self.cfg, Some(&d.path), self.show_all);
            let (index, _) = lists::saved(&source, &self.cfg.skip).filter(|_| self.source.as_ref() != Some(&source))?;
            let mut lists = Lists::default();
            lists.set_all(Arc::new(index), &[], &[]);
            Some((d.letter, lists))
        };
        self.drives.iter().filter_map(open).collect()
    }

    pub fn selected_item(&self) -> Option<Item> {
        self.found.hits.get(self.sel).map(|h| h.item)
    }

    /// The path, or the whole command.
    pub fn text_of(&self, item: Item) -> String {
        if self.is_history() { self.history.command(item.id() as usize).into() } else { self.lists().path(item) }
    }

    /// The command in one line.
    pub fn command_line(&self, item: Item) -> &str {
        self.history.line(item.id() as usize)
    }

    pub fn selected(&self) -> Option<String> {
        self.selected_item().map(|i| self.text_of(i))
    }

    fn selected_mark(&self) -> Option<Mark> {
        self.selected_item().map(|i| Mark { path: self.text_of(i), is_file: i.is_file() })
    }

    /// What the next key is about: the selected rows, or else the row with the cursor.
    pub fn picked(&self) -> Vec<Mark> {
        if self.marks.is_empty() { self.selected_mark().into_iter().collect() } else { self.marks.clone() }
    }

    /// Enter goes to the folder; otherwise it gives the paths back.
    pub fn goes_there(&self) -> bool {
        self.target == Target::Shell { insert: false } && matches!(self.picked().as_slice(), [one] if !one.is_file)
    }

    pub fn run<B: ratatui::backend::Backend>(&mut self, term: &mut ratatui::Terminal<B>) -> Result<Outcome>
    where
        B::Error: std::error::Error + Send + Sync + 'static,
    {
        lists::prepare_hidden(&self.cfg);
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
        while (self.is_loading() || self.is_looking_elsewhere()) && Instant::now() < end {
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
        !self.is_history() && (self.loading || self.here_loading)
    }

    fn refresh_preview(&mut self) {
        let path = self.selected().filter(|_| self.show_preview).unwrap_or_default();
        if path != self.asked {
            self.asked = path.clone();
            self.preview_top = 0;
            if path.is_empty() || self.is_history() {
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
                    Which::Hidden => self.hidden_loading = !done,
                }
                // Half a list of the current folder would hide what the big list knows about it.
                let useful = which != Which::Here || done || !self.lists.has_here();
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
            None => {}
        }
        self.toast.clear();
        if let Some(a) = self.cfg.action(chord) {
            return self.act(a);
        }
        match k.code {
            KeyCode::Char('c') if k.modifiers == KeyModifiers::CONTROL => self.act(Action::Quit),
            KeyCode::Char(c @ (':' | '\\' | '/')) if !self.is_history() && self.place_typed(c) => {}
            KeyCode::Char(c) if chord.is_text() => {
                self.input.push(c);
                self.stale = true;
            }
            KeyCode::Backspace if self.input.pop().is_some() => self.stale = true,
            KeyCode::Backspace if self.place != Place::Everywhere && self.inside.is_none() && !self.is_history() => self.go_to(Place::Everywhere),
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

    /// In the order of the key for the next place.
    pub fn places(&self) -> Vec<Place> {
        let drives = self.drives.iter().map(|d| Place::Drive(d.path.clone()));
        [Place::Everywhere, Place::OnlyHere].into_iter().chain(drives).collect()
    }

    /// `C:` for a drive, else a short name.
    pub fn place_name(&self, place: &Place) -> String {
        match place {
            Place::Everywhere => "everywhere".into(),
            Place::OnlyHere => "only here".into(),
            Place::Drive(path) => path.to_string_lossy().trim_end_matches('\\').to_string(),
        }
    }

    /// The place after this one, or before it; the words stay.
    fn next_place(&mut self) {
        let places = self.places();
        let now = places.iter().position(|p| *p == self.place).unwrap_or(0);
        self.go_to(places[(now + 1) % places.len()].clone());
    }

    fn go_to(&mut self, place: Place) {
        self.place = place;
        self.show(self.what);
    }

    pub fn only_here(&mut self, yes: bool) {
        if yes {
            self.go_to(Place::OnlyHere);
        }
    }

    fn show(&mut self, what: What) {
        self.page = None;
        if self.inside.take().is_some() {
            self.input.clear();
        }
        self.what = what;
        if self.is_history() {
            self.marks.clear();
        }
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
        if self.is_history() && NOT_FOR_COMMANDS.contains(&a) {
            return;
        }
        match a {
            Action::Files => self.show(What::Files),
            Action::Folders => self.show(What::Folders),
            Action::History if self.has_history() => self.show(What::Commands),
            Action::History => {}
            Action::Quit if !self.marks.is_empty() => self.marks.clear(),
            Action::Quit => self.outcome = Some(Outcome::Nothing),
            Action::Place => self.next_place(),
            Action::Menu => self.page = Some(Page::Menu),
            Action::Accept => self.accept(false),
            Action::Insert => self.accept(true),
            Action::Open => self.each_then_close(|cfg, m| sys::open(&cfg.editor, &m.path)),
            Action::OpenOther => self.each_then_close(|cfg, m| if m.is_file { sys::reveal(&m.path) } else { sys::edit(&cfg.editor, &m.path) }),
            Action::Copy => {
                let paths = paths_of(&self.picked());
                if !paths.is_empty() {
                    self.toast = match sys::copy(&paths.join("\r\n")) {
                        Ok(()) => format!("Copied {}", if self.is_history() { "the command".into() } else if paths.len() == 1 { paths[0].clone() } else { format!("{} paths", paths.len()) }),
                        Err(e) => format!("{e:#}"),
                    };
                }
            }
            Action::Into => {
                if let Some(i) = self.selected_item().filter(|i| !i.is_file()) {
                    self.look_inside(PathBuf::from(self.lists().path(i)), None);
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
            Action::Mark => {
                self.mark();
                self.move_to(self.sel + 1);
            }
            Action::MarkUp => {
                self.mark();
                self.move_to(self.sel.saturating_sub(1));
            }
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

    /// Selects the row, or takes it out again.
    fn mark(&mut self) {
        let Some(new) = self.selected_mark() else { return };
        match self.marks.iter().position(|m| m.path == new.path) {
            Some(i) => {
                self.marks.remove(i);
            }
            None => self.marks.push(new),
        }
    }

    fn scroll_preview(&mut self, by: usize) {
        if self.is_history() {
            self.preview_top += by;
            return;
        }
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
        let paths = paths_of(&self.picked());
        let Some(first) = paths.first().cloned() else { return };
        if self.is_history() {
            self.outcome = Some(Outcome::Command(first));
            return;
        }
        if let Some(gone) = paths.iter().find(|p| !Path::new(p).exists()) {
            self.toast = format!("It is gone: {gone}");
            return;
        }
        if self.goes_there() && !always_insert {
            return self.close(&paths, Outcome::Go(first));
        }
        let text = |p: &String| match self.target {
            Target::Claude => for_claude(p),
            Target::Shell { .. } if self.what == What::Files && self.here.len() == 1 => from_here(p, &self.here[0]),
            Target::Shell { .. } => p.clone(),
        };
        let out = Outcome::Insert(paths.iter().map(text).collect());
        self.close(&paths, out);
    }

    fn each_then_close(&mut self, open: impl Fn(&Config, &Mark) -> Result<()>) {
        let picked = self.picked();
        if picked.is_empty() {
            return;
        }
        match picked.iter().try_for_each(|m| open(&self.cfg, m)) {
            Ok(()) => self.close(&paths_of(&picked), Outcome::Nothing),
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
                Some(Click::Place(i)) => self.go_to(self.places()[i].clone()),
                Some(Click::Mark(row)) => {
                    self.move_to(row);
                    self.mark();
                }
                Some(Click::Unmark(i)) => drop(self.marks.remove(i)),
                None if matches!(self.page, Some(Page::Menu)) => self.page = None,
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

fn paths_of(marks: &[Mark]) -> Vec<String> {
    marks.iter().map(|m| m.path.clone()).collect()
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
    if let Some(Elsewhere::Drive(letter)) = app.found_on {
        return format!("not in {roots}, but on {letter}:");
    }
    match (&app.inside, &app.place) {
        _ if app.is_history() => "newest first".into(),
        (Some(d), _) => sys::short(&d.to_string_lossy()),
        _ if app.found_on == Some(Elsewhere::Hidden) => "hidden or git-ignored".into(),
        (_, Place::OnlyHere) => list(&app.here),
        (_, Place::Everywhere) if !app.here.is_empty() => format!("here first, then {roots}"),
        _ => roots,
    }
}

pub fn title(app: &App) -> &'static str {
    match (&app.inside, app.what) {
        (Some(_), _) => "Inside",
        (None, What::Files) => "Files",
        (None, What::Folders) => "Folders",
        (None, What::Commands) => "Commands",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::tests::index_of;

    fn small_folder() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
    }

    fn app() -> App {
        let mut app = App::new(Config::load(), What::Folders, vec![small_folder()], Target::Shell { insert: false }, PathBuf::new());
        app.job.fetch_add(1, SeqCst);
        app.picked.clear();
        app
    }

    fn press_key(app: &mut App, key: &str) {
        let chord = Chord::parse(key).unwrap();
        app.press(KeyEvent::new(chord.code, chord.mods));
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
        let drive = Place::Drive(small_folder());
        app.drives = vec![Drive { path: small_folder(), letter: 'M' }];
        let press = |app: &mut App, keys: &str| keys.chars().for_each(|c| app.press(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)));
        press(&mut app, "x m:");
        assert_eq!((app.input.as_str(), &app.place), ("x ", &drive));
        app.act(Action::Files);
        assert_eq!((app.what, &app.place), (What::Files, &drive), "the other key keeps the place");
        app.act(Action::ClearQuery);
        app.press(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        assert_eq!(app.place, Place::Everywhere);
        press(&mut app, ".\\main.ts a\\b q:");
        assert_eq!((app.input.as_str(), &app.place), ("main.ts a\\b q:", &Place::OnlyHere));
        assert!(app.toast.contains("no drive Q"));
    }

    #[test]
    fn one_key_goes_through_the_places_and_keeps_the_words() {
        let mut app = app();
        let drive = Place::Drive(small_folder());
        app.drives = vec![Drive { path: small_folder(), letter: 'M' }];
        app.ask("rocket".into());
        let press = |app: &mut App| {
            press_key(app, "ctrl-d");
            (app.place.clone(), app.input.clone())
        };
        let at = |place: &Place| (place.clone(), "rocket".to_string());
        assert_eq!([(); 3].map(|()| press(&mut app)), [at(&Place::OnlyHere), at(&drive), at(&Place::Everywhere)]);
    }

    #[test]
    fn another_drive_only_helps_when_no_name_here_matches() {
        let mut app = app();
        let mut drive = Lists::default();
        drive.set_all(Arc::new(index_of("M:\\", &["art\\rocket-tower\\", "art\\sky-map\\"])), &[], &[]);
        app.set_list(Which::All, Arc::new(index_of("C:\\", &["rocket\\", "s-k-y-m\\"])));
        app.other_drives = Some(vec![('M', drive)]);
        let mut ask = |words: &str| {
            app.ask(words.into());
            app.search(None);
            (app.selected().unwrap_or_default(), app.found_on)
        };
        assert_eq!(ask("rocket"), ("C:\\rocket".into(), None));
        assert_eq!(ask("rocket tower"), ("M:\\art\\rocket-tower".into(), Some(Elsewhere::Drive('M'))));
        assert_eq!(ask("skym"), ("C:\\s-k-y-m".into(), None), "first letters are a good match too");
        assert_eq!(ask("nowhere"), (String::new(), None));
        app.go_to(Place::OnlyHere);
        assert_eq!(app.found_on, None);
    }

    #[test]
    fn hidden_names_help_after_the_other_drives_but_first_in_the_current_folder() {
        let mut app = app();
        app.here = vec!["C:\\web".into()];
        let mut drive = Lists::default();
        drive.set_all(Arc::new(index_of("M:\\", &["sunflower\\", "rocket\\"])), &[], &[]);
        app.other_drives = Some(vec![('M', drive)]);
        app.set_list(Which::All, Arc::new(index_of("C:\\", &["web\\", "web\\src\\"])));
        app.set_list(Which::Hidden, Arc::new(index_of("C:\\", &["web\\", "web\\src\\", "web\\build\\", "web\\build\\rocket\\", "tmp\\", "tmp\\sunflower\\", "tmp\\moon\\"])));
        let ask = |app: &mut App, words: &str| {
            app.ask(words.into());
            app.search(None);
            (app.selected().unwrap_or_default(), app.found_on)
        };
        assert_eq!(ask(&mut app, "src"), ("C:\\web\\src".into(), None));
        assert_eq!(ask(&mut app, "rocket"), ("C:\\web\\build\\rocket".into(), Some(Elsewhere::Hidden)));
        assert_eq!(ask(&mut app, "sunflower"), ("M:\\sunflower".into(), Some(Elsewhere::Drive('M'))));
        assert_eq!(ask(&mut app, "moon"), ("C:\\tmp\\moon".into(), Some(Elsewhere::Hidden)));
        app.place = Place::OnlyHere;
        assert_eq!(ask(&mut app, "moon"), (String::new(), None));
        assert_eq!(app.also_searched(), " here or among hidden names");
        assert_eq!(ask(&mut app, "rocket"), ("C:\\web\\build\\rocket".into(), Some(Elsewhere::Hidden)));
    }

    #[test]
    fn tab_selects_rows_and_esc_unselects_them() {
        let mut app = app();
        app.set_list(Which::All, Arc::new(index_of("C:\\", &["a\\", "b\\", "c\\"])));
        let marks = |app: &App| paths_of(&app.marks);
        press_key(&mut app, "down");
        ["tab", "tab"].iter().for_each(|k| press_key(&mut app, k));
        assert_eq!((marks(&app), app.sel), (vec!["C:\\a".to_string(), "C:\\b".into()], 3));
        press_key(&mut app, "up");
        press_key(&mut app, "shift-tab");
        assert_eq!((marks(&app), app.sel), (vec!["C:\\a".to_string()], 1));
        press_key(&mut app, "esc");
        assert_eq!((marks(&app), app.outcome.is_none()), (vec![], true));
        press_key(&mut app, "esc");
        assert_eq!(app.outcome, Some(Outcome::Nothing));
    }

    #[test]
    fn selected_rows_stay_when_something_else_is_searched() {
        let mut app = app();
        app.set_list(Which::All, Arc::new(index_of("C:\\", &["one\\", "one\\a.txt", "two\\"])));
        app.ask("one".into());
        app.search(None);
        assert!(app.goes_there());
        press_key(&mut app, "tab");
        app.what = What::Files;
        app.ask("a.txt".into());
        press_key(&mut app, "tab");
        let picked = app.picked();
        assert_eq!(picked, [Mark { path: "C:\\one".into(), is_file: false }, Mark { path: "C:\\one\\a.txt".into(), is_file: true }]);
        assert!(!app.goes_there(), "two paths are put on the command line");
    }

    #[test]
    fn the_history_only_gives_commands_back() {
        let file = std::env::temp_dir().join(format!("vefind-history-{}.txt", std::process::id()));
        std::fs::write(&file, "git status\ncd C:\\work\nfor ($i) {`\n  $i`\n}\n").unwrap();
        let shell = |insert| Target::Shell { insert };
        let mut app = App::new(Config::load(), What::Commands, vec![small_folder()], shell(false), file.clone());
        let mut in_claude = App::new(Config::load(), What::Files, vec![small_folder()], Target::Claude, file.clone());
        std::fs::remove_file(&file).unwrap();
        assert_eq!(app.selected().unwrap(), "for ($i) {\n  $i\n}");
        "cd c:\\w".chars().for_each(|c| app.press(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)));
        press_key(&mut app, "tab");
        press_key(&mut app, "ctrl-o");
        assert_eq!((app.place.clone(), app.marks.len(), app.outcome.is_none()), (Place::Everywhere, 0, true));
        press_key(&mut app, "enter");
        assert_eq!(app.outcome, Some(Outcome::Command("cd C:\\work".into())));
        press_key(&mut in_claude, "ctrl-r");
        assert_eq!(in_claude.what, What::Files);
    }

    #[test]
    fn writes_paths_the_way_each_program_wants() {
        assert_eq!(from_here("C:\\Here\\src\\a.ts", Path::new("c:\\here")), ".\\src\\a.ts");
        assert_eq!(from_here("C:\\Hereafter\\a.ts", Path::new("C:\\here")), "C:\\Hereafter\\a.ts");
        assert_eq!(for_claude("C:\\no such\\a.ts"), "@\"C:\\no such\\a.ts\"");
        assert!(for_claude(&std::env::temp_dir().to_string_lossy()).ends_with('\\'));
    }
}
