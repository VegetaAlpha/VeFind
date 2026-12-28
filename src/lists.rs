//! Where the lists come from. The finder only shows a saved list; a second `vefind read` brings it
//! up to date and saves it again. That one goes on after the finder is closed, then ends.

use std::ffi::OsStr;
use std::fs::{File, TryLockError};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::mpsc::{SendError, Sender, SyncSender, sync_channel};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};

use crate::app::Msg;
use crate::config::Config;
use crate::index::{Index, Saved};
use crate::scan::{Old, Source, scan};
use crate::sys;

/// Opening waits this long for a list, so the first picture is not an empty one.
const AT_ONCE: Duration = Duration::from_millis(50);
/// Reading the current folder on another drive stops after this; the list of the drive has it too.
const HERE_LIMIT: Duration = Duration::from_secs(10);
const KEEP_LISTS: Duration = Duration::from_secs(30 * 24 * 3600);
/// A search that finds no name looks in the hidden names too. That alone reads them again only after this:
/// it is ten times the work of the usual list.
const HIDDEN_AGE: Duration = Duration::from_secs(3600);

fn now() -> Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()
}

/// The saved files of one source are `list-<hash>-<time>.bin`; the newest one counts.
fn name_of(source: &Source, skip: &[String]) -> String {
    let mut h = DefaultHasher::new();
    (&source.roots, source.all, source.depth, skip).hash(&mut h);
    format!("list-{:016x}", h.finish())
}

fn files_of(name: &str) -> Vec<PathBuf> {
    let list = std::fs::read_dir(sys::cache_dir()).into_iter().flatten().flatten();
    let mut files: Vec<PathBuf> = list.filter(|e| e.file_name().to_string_lossy().starts_with(name)).map(|e| e.path()).filter(|p| p.extension() == Some(OsStr::new("bin"))).collect();
    files.sort();
    files
}

fn save(ix: &Index, name: &str, about: Saved) -> Result<()> {
    std::fs::create_dir_all(sys::cache_dir())?;
    let file = sys::cache_dir().join(format!("{name}-{:013x}.bin", now().as_millis()));
    let before = files_of(name);
    ix.save(&file, about).with_context(|| format!("can't write {}", file.display()))?;
    // One that a finder still shows cannot be removed: the next reading does it.
    before.iter().for_each(|f| drop(std::fs::remove_file(f)));
    Ok(())
}

fn remove_old() {
    for e in std::fs::read_dir(sys::cache_dir()).into_iter().flatten().flatten() {
        let age = e.metadata().ok().and_then(|m| m.modified().ok()?.elapsed().ok());
        if e.file_name().to_string_lossy().starts_with("list-") && age.is_some_and(|a| a > KEEP_LISTS) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// The drive when one is chosen, else the folders in the config.
pub fn everywhere(cfg: &Config, drive: Option<&Path>, all: bool) -> Source {
    let roots = drive.map_or_else(|| cfg.roots.clone(), |d| vec![d.to_path_buf()]);
    Source { roots, all, depth: usize::MAX }
}

/// The drive of `folder`, when no folder in the config is on it.
pub fn other_drive(cfg: &Config, folder: &Path) -> Option<PathBuf> {
    let here = sys::drive_of(folder);
    let known = cfg.roots.iter().any(|r| sys::drive_of(r).to_string_lossy().eq_ignore_ascii_case(&here.to_string_lossy()));
    (!known && here.is_dir()).then_some(here)
}

fn is_below(folder: &Path, root: &Path) -> bool {
    let lower = |p: &Path| PathBuf::from(p.to_string_lossy().to_lowercase());
    lower(folder).starts_with(lower(root))
}

/// The current folders that need a list of their own: `source` does not have them, or is a whole
/// drive, which is not read again every time.
pub fn on_their_own(here: &[PathBuf], source: &Source) -> Option<Source> {
    let in_list = |h: &PathBuf| source.roots.iter().any(|r| is_below(h, r) && (!sys::is_drive(r) || r == h));
    let roots: Vec<PathBuf> = here.iter().filter(|h| !in_list(h)).cloned().collect();
    (!roots.is_empty()).then(|| Source { roots, ..source.clone() })
}

pub fn saved(source: &Source, skip: &[String]) -> Option<(Index, Saved)> {
    Index::load(files_of(&name_of(source, skip)).last()?)
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Which {
    All,
    Here,
    /// The usual folders with hidden and git-ignored names.
    Hidden,
}

struct Work {
    which: Which,
    source: Source,
    skip: Vec<String>,
    job: u64,
    now: Arc<AtomicU64>,
    tx: Sender<Msg>,
    first: Option<SyncSender<(Index, bool)>>,
}

/// Gives a list that is there at once, and `true` if it is the final one. Later ones come as `Msg::List`.
/// `again`: read every folder, however new the list is.
pub fn start(source: Source, here: Option<Source>, again: bool, skip: &[String], now: &Arc<AtomicU64>, tx: &Sender<Msg>) -> Option<(Index, bool)> {
    let job = now.fetch_add(1, SeqCst) + 1;
    let (first, at_once) = sync_channel(0);
    let work = |which, source, first| Work { which, source, skip: skip.to_vec(), job, now: now.clone(), tx: tx.clone(), first };
    if let Some(here) = here {
        let work = work(Which::Here, here, None);
        std::thread::spawn(move || work.read_disk(HERE_LIMIT));
    }
    let work = work(Which::All, source, Some(first));
    std::thread::spawn(move || if work.source.depth == 1 { work.read_disk(Duration::MAX) } else { work.follow_reader(again) });
    at_once.recv_timeout(AT_ONCE).ok()
}

/// Sends the list with hidden names as `Msg::List`, for as long as the list from `start` is shown.
pub fn follow_hidden(cfg: &Config, now: &Arc<AtomicU64>, tx: &Sender<Msg>) {
    let source = everywhere(cfg, None, true);
    let work = Work { which: Which::Hidden, source, skip: cfg.skip.clone(), job: now.load(SeqCst), now: now.clone(), tx: tx.clone(), first: None };
    std::thread::spawn(move || work.follow_reader(false));
}

/// Reads the hidden names once, so a search that needs them later has a list. The usual list goes first.
pub fn prepare_hidden(cfg: &Config) {
    let (usual, hidden, skip) = (everywhere(cfg, None, false), everywhere(cfg, None, true), cfg.skip.clone());
    std::thread::spawn(move || {
        let is_complete = |s: &Source| saved(s, &skip).is_some_and(|s| s.1.complete);
        if is_complete(&usual) && !is_complete(&hidden) && !is_being_read(&name_of(&hidden, &skip)) {
            let _ = start_reader(&hidden, false, true);
        }
    });
}

impl Work {
    fn send(&self, index: Option<Index>, done: bool) {
        let _ = self.tx.send(Msg::List { job: self.job, which: self.which, index: index.map(Arc::new), done });
    }

    fn give(&mut self, index: Index, done: bool) {
        let late = match self.first.take() {
            Some(first) => first.send((index, done)).err().map(|SendError((ix, _))| ix),
            None => Some(index),
        };
        if let Some(ix) = late {
            self.send(Some(ix), done);
        }
    }

    fn read_disk(mut self, limit: Duration) {
        let start = Instant::now();
        let (now, job) = (self.now.clone(), self.job);
        let source = self.source.clone();
        let alive = move || now.load(SeqCst) == job && start.elapsed() < limit;
        let done = scan(&source, &self.skip.clone(), None, alive, |part| self.give(part.clone(), false));
        match done {
            Some(d) => self.give(d.index, true),
            None => self.send(None, true),
        }
    }

    fn follow_reader(mut self, again: bool) {
        let name = name_of(&self.source, &self.skip);
        let saved = saved(&self.source, &self.skip);
        let at_least = if self.which == Which::Hidden { HIDDEN_AGE } else { Duration::from_secs(5) };
        let new_enough = |s: &Saved| s.complete && now().saturating_sub(s.began) < s.took * 10 + at_least;
        let read = again || !saved.as_ref().is_some_and(|s| new_enough(&s.1));
        let mut seen = files_of(&name).pop();
        let mut reader = if read { start_reader(&self.source, again, self.which == Which::Hidden).ok() } else { None };
        if let Some((ix, _)) = saved {
            self.give(ix, !read);
        }
        if !read {
            return;
        }
        let mut wait = Duration::from_millis(40);
        loop {
            let reading = reader.as_mut().is_some_and(|r| matches!(r.try_wait(), Ok(None))) || is_being_read(&name);
            if self.now.load(SeqCst) != self.job {
                return;
            }
            let newest = files_of(&name).pop();
            if newest != seen
                && let Some((ix, _)) = newest.as_ref().and_then(|f| Index::load(f))
            {
                seen = newest;
                self.give(ix, !reading);
            }
            if !reading {
                return self.send(None, true);
            }
            std::thread::sleep(wait);
            wait = (wait * 5 / 4).min(Duration::from_millis(500));
        }
    }
}

/// `quietly`: nobody asked for it, so every other program goes first.
fn start_reader(source: &Source, again: bool, quietly: bool) -> Result<std::process::Child> {
    anyhow::ensure!(!cfg!(test), "a test must not start itself again");
    let mut args = vec![OsStr::new("read")];
    args.extend(source.roots.first().filter(|r| sys::is_drive(r)).map(|r| r.as_os_str()));
    args.extend(source.all.then_some(OsStr::new("--all")));
    args.extend(again.then_some(OsStr::new("--again")));
    sys::start_self(&args, quietly)
}

fn lock_of(name: &str) -> Option<File> {
    std::fs::create_dir_all(sys::cache_dir()).ok()?;
    File::create(sys::cache_dir().join(format!("{name}.lock"))).ok()
}

fn is_being_read(name: &str) -> bool {
    lock_of(name).is_some_and(|l| matches!(l.try_lock_shared(), Err(TryLockError::WouldBlock)))
}

/// Holds the lock until it is dropped. A finder may be looking at it for a moment, so it tries again.
fn only_reader(name: &str) -> Option<File> {
    let lock = lock_of(name)?;
    for _ in 0..10 {
        if lock.try_lock().is_ok() {
            return Some(lock);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    None
}

/// `vefind read`: brings the saved list up to date. The very first time it also saves what it has so far.
pub fn read(source: &Source, skip: &[String], again: bool, mut tell: impl FnMut(&str)) -> Result<()> {
    let name = name_of(source, skip);
    let Some(_lock) = only_reader(&name) else {
        tell("Another vefind is already reading this");
        return Ok(());
    };
    let (began, start) = (now(), Instant::now());
    let before = saved(source, skip);
    let has_all = before.as_ref().is_some_and(|b| b.1.complete);
    let mut known = before.as_ref().map_or(0, |b| b.0.dirs.len());
    let old = before.filter(|_| !again).and_then(|(ix, about)| Old::new(ix, about, began));
    let all_read = old.as_ref().map_or(began, Old::all_read);
    let count = |ix: &Index| format!("{:6.1} s  {} folders, {} files", start.elapsed().as_secs_f64(), ix.dirs.len(), ix.files.len());
    let done = scan(source, skip, old, || true, |part| {
        if start.elapsed() < Duration::from_secs(1) {
            return;
        }
        tell(&count(part));
        if !has_all && part.dirs.len() > known {
            known = part.dirs.len();
            let _ = save(part, &name, Saved { complete: false, took: start.elapsed(), began, all_read });
        }
    });
    let done = done.context("stopped")?;
    tell(&format!("{}; {} folders had changed", count(&done.index), done.read));
    save(&done.index, &name, Saved { complete: true, took: start.elapsed(), began, all_read })?;
    remove_old();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drive_or_the_usual_folders() {
        let mut cfg = Config::load();
        cfg.roots = vec!["C:\\Windows".into(), "C:\\Users".into()];
        assert_eq!(everywhere(&cfg, None, false).roots, cfg.roots);
        assert_eq!(everywhere(&cfg, Some(Path::new("C:\\")), false).roots, [PathBuf::from("C:\\")]);
        assert_eq!(other_drive(&cfg, Path::new("c:\\Windows\\System32")), None);
        cfg.roots = vec!["Q:\\x".into()];
        assert_eq!(other_drive(&cfg, Path::new("C:\\Windows")), Some("C:\\".into()));
    }

    #[test]
    fn the_current_folder_is_read_on_its_own_only_when_needed() {
        let source = |root: &str| Source { roots: vec![root.into()], all: false, depth: usize::MAX };
        let own = |here: &str, root: &str| on_their_own(&[here.into()], &source(root)).map(|s| s.roots);
        assert_eq!(own("C:\\Projects\\a", "c:\\projects"), None);
        assert_eq!(own("C:\\projects2", "C:\\projects"), Some(vec!["C:\\projects2".into()]));
        assert_eq!(own("C:\\a\\b", "C:\\"), Some(vec!["C:\\a\\b".into()]));
        assert_eq!(own("C:\\", "C:\\"), None);
    }

    #[test]
    fn only_one_reads_at_a_time() {
        let name = format!("list-test-{}", std::process::id());
        assert!(!is_being_read(&name));
        let lock = only_reader(&name).unwrap();
        assert!(is_being_read(&name));
        drop(lock);
        assert!(!is_being_read(&name));
        std::fs::remove_file(sys::cache_dir().join(format!("{name}.lock"))).unwrap();
    }
}
