//! Reads folders from disk on several threads and builds the index. With a list from last time, only
//! folders that changed since then are read again; asking a folder for its date is three times cheaper.

use std::collections::HashMap;
use std::ops::Range;
use std::os::windows::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use rayon::ThreadPool;

use crate::index::{Index, LINK, NONE, Saved, Table};
use crate::rules::{self, Rules};
use crate::sys;

const HIDDEN: u32 = 0x2;
/// The clock of a network drive can be wrong by this much.
const CLOCKS: Duration = Duration::from_secs(3600);
/// Some programs set the date of a folder back, so once a day everything is read.
const READ_ALL: Duration = Duration::from_secs(24 * 3600);

#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub roots: Vec<PathBuf>,
    /// Also hidden and git-ignored names.
    pub all: bool,
    pub depth: usize,
}

/// The list from last time.
pub struct Old {
    index: Index,
    about: Saved,
    dirs: Vec<Range<u32>>,
    files: Vec<Range<u32>>,
}

impl Old {
    pub fn new(index: Index, about: Saved, now: Duration) -> Option<Old> {
        if !about.complete || now.saturating_sub(about.all_read) > READ_ALL {
            return None;
        }
        let n = index.dirs.len();
        Some(Old { dirs: index.dirs.children(n), files: index.files.children(n), index, about })
    }

    pub fn all_read(&self) -> Duration {
        self.about.all_read
    }

    fn since(&self) -> Duration {
        self.about.began.saturating_sub(CLOCKS)
    }

    /// Which rule files the folder had.
    fn rules(&self, id: u32) -> u8 {
        self.index.marks[id as usize] & rules::MARKS
    }

    /// Nothing was added, removed or renamed in this folder, and its ignore rules are the same.
    fn is_same(&self, id: u32, dir: &Path) -> bool {
        let same = sys::written(dir).is_some_and(|t| t < self.since());
        same && !rules::changed_since(dir, self.rules(id), self.since())
    }
}

pub struct Done {
    pub index: Index,
    /// How many folders were really read.
    pub read: u32,
}

struct Batch {
    parent: u32,
    first_child: u32,
    marks_of_parent: u8,
    dirs: Table,
    marks: Vec<u8>,
    files: Table,
}

struct Job {
    source: Source,
    skip: Vec<String>,
    old: Option<Old>,
    ids: AtomicU32,
    read: AtomicU32,
    pool: &'static ThreadPool,
    alive: Box<dyn Fn() -> bool + Send + Sync>,
}

/// A network drive answers slowly but answers many at once. On this computer half of the cores
/// is enough: reading must not slow down everything else.
fn pool(network: bool) -> &'static ThreadPool {
    static LOCAL: OnceLock<ThreadPool> = OnceLock::new();
    static NETWORK: OnceLock<ThreadPool> = OnceLock::new();
    let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
    let (pool, threads) = if network { (&NETWORK, 64) } else { (&LOCAL, (cores / 2).clamp(2, 8)) };
    pool.get_or_init(|| rayon::ThreadPoolBuilder::new().num_threads(threads).build().expect("scan threads"))
}

struct Entry {
    name: String,
    is_dir: bool,
    is_link: bool,
    hidden: bool,
}

fn entries(dir: &Path) -> Vec<Entry> {
    let Ok(list) = std::fs::read_dir(dir) else { return vec![] };
    list.flatten()
        .filter_map(|e| {
            let kind = e.file_type().ok()?;
            let name = e.file_name().to_string_lossy().into_owned();
            let hidden = name.starts_with('.') || e.metadata().is_ok_and(|m| m.file_attributes() & HIDDEN != 0);
            Some(Entry { is_dir: kind.is_dir() || kind.is_symlink_dir(), is_link: kind.is_symlink(), name, hidden })
        })
        .collect()
}

struct Folder {
    path: PathBuf,
    id: u32,
    depth: usize,
    /// Its number in the list from last time.
    old: Option<u32>,
    /// What the folders above leave out.
    rules: Arc<Rules>,
}

impl Folder {
    fn rules_inside(&self, marks: u8) -> Arc<Rules> {
        if marks == 0 { self.rules.clone() } else { self.rules.enter(&self.path, rules::names_of(marks)) }
    }
}

/// What is inside one folder.
#[derive(Default)]
struct Inside {
    dirs: Table,
    marks: Vec<u8>,
    files: Table,
    /// Numbers from last time, one for each of `dirs`.
    old: Vec<Option<u32>>,
    /// Which rule files are in here.
    rules: u8,
}

impl Job {
    fn as_last_time(&self, old: &Old, id: u32) -> Inside {
        let ids = old.dirs[id as usize].clone();
        let range = |r: &Range<u32>| r.start as usize..r.end as usize;
        let mut inside = Inside { marks: old.index.marks[range(&ids)].iter().map(|m| m & LINK).collect(), rules: old.rules(id), ..Inside::default() };
        inside.dirs.append(&old.index.dirs, range(&ids), 0);
        inside.files.append(&old.index.files, range(&old.files[id as usize]), 0);
        inside.old = ids.map(Some).collect();
        inside
    }

    fn read_folder(&self, f: &Folder) -> Inside {
        self.read.fetch_add(1, Relaxed);
        let list = entries(&f.path);
        let marks = if self.source.all { 0 } else { list.iter().fold(0, |m, e| m | rules::mark_of(&e.name)) };
        let rules = f.rules_inside(marks);
        // New rules can change every folder below, so then nothing from last time counts.
        let old = self.old.as_ref().zip(f.old).filter(|(o, id)| o.rules(*id) == marks && !rules::changed_since(&f.path, marks, o.since()));
        let known: HashMap<&str, u32> = old.map(|(o, id)| o.dirs[id as usize].clone().map(|i| (o.index.dirs.name(i as usize), i)).collect()).unwrap_or_default();
        let mut inside = Inside { rules: marks, ..Inside::default() };
        for e in &list {
            let path = f.path.join(&e.name);
            let left_out = if self.source.all {
                e.name == ".git"
            } else {
                rules.leaves_out(&path, e.is_dir, e.hidden) || (e.is_dir && self.skip.contains(&e.name))
            };
            if left_out || self.source.roots.contains(&path) {
                continue;
            }
            if e.is_dir {
                inside.dirs.push(&e.name, 0);
                inside.marks.push(if e.is_link { LINK } else { 0 });
                inside.old.push(known.get(e.name.as_str()).copied());
            } else {
                inside.files.push(&e.name, 0);
            }
        }
        inside
    }

    fn visit(self: Arc<Job>, out: Sender<Batch>, f: Folder) {
        if !(self.alive)() {
            return;
        }
        let inside = match self.old.as_ref().zip(f.old).filter(|(old, id)| old.is_same(*id, &f.path)) {
            Some((old, id)) => self.as_last_time(old, id),
            None => self.read_folder(&f),
        };
        let rules = f.rules_inside(inside.rules);
        let first_child = self.ids.fetch_add(inside.dirs.len() as u32, Relaxed);
        let deeper = f.depth + 1 < self.source.depth;
        let below: Vec<Folder> = (0..inside.dirs.len())
            .filter(|&k| deeper && inside.marks[k] & LINK == 0)
            .map(|k| Folder { path: f.path.join(inside.dirs.name(k)), id: first_child + k as u32, depth: f.depth + 1, old: inside.old[k], rules: rules.clone() })
            .collect();
        let Inside { dirs, marks, files, rules, .. } = inside;
        if out.send(Batch { parent: f.id, first_child, marks_of_parent: rules, dirs, marks, files }).is_err() {
            return;
        }
        for folder in below {
            let (job, out) = (self.clone(), out.clone());
            self.pool.spawn_fifo(move || job.visit(out, folder));
        }
    }
}

/// Puts batches together as they arrive; `partial` gets what is known so far, less and less often.
fn collect(mut index: Index, batches: Receiver<Batch>, mut partial: impl FnMut(&Index)) -> Index {
    let mut place: Vec<u32> = (0..index.dirs.len() as u32).collect();
    let mut wait = Duration::from_millis(80);
    let mut next = Instant::now() + wait;
    loop {
        match batches.recv_timeout(next.saturating_duration_since(Instant::now())) {
            Ok(b) => {
                let parent = place[b.parent as usize];
                let first = index.add_children(parent, &b.dirs, &b.marks, &b.files);
                index.marks.edit()[parent as usize] |= b.marks_of_parent;
                let end = b.first_child as usize + b.dirs.len();
                if place.len() < end {
                    place.resize(end, NONE);
                }
                for k in 0..b.dirs.len() {
                    place[b.first_child as usize + k] = first + k as u32;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return index,
        }
        if Instant::now() >= next {
            partial(&index);
            wait *= 2;
            next = Instant::now() + wait;
        }
    }
}

/// `None` when `alive` said to stop.
pub fn scan(source: &Source, skip: &[String], old: Option<Old>, alive: impl Fn() -> bool + Send + Sync + 'static, partial: impl FnMut(&Index)) -> Option<Done> {
    let mut index = old.as_ref().map(|o| Index::like(&o.index)).unwrap_or_default();
    for r in &source.roots {
        index.add_root(&r.to_string_lossy());
    }
    let pool = pool(source.roots.iter().any(|r| sys::is_network(r)));
    let ids = AtomicU32::new(source.roots.len() as u32);
    let job = Arc::new(Job { source: source.clone(), skip: skip.to_vec(), old, ids, read: AtomicU32::new(0), pool, alive: Box::new(alive) });
    let (out, batches) = channel();
    for (id, root) in (0u32..).zip(&source.roots) {
        let (job, out, path) = (job.clone(), out.clone(), root.clone());
        pool.spawn_fifo(move || {
            let rules = Rules::above(&path);
            let old = job.old.as_ref().map(|_| id);
            job.visit(out, Folder { path, id, depth: 0, old, rules });
        });
    }
    drop(out);
    let index = collect(index, batches, partial);
    (job.alive)().then(|| Done { index, read: job.read.load(Relaxed) })
}

#[cfg(test)]
mod tests {
    use std::os::windows::fs::OpenOptionsExt;

    use super::*;
    use crate::index::tests::all_paths;

    fn make(root: &Path, files: &[(&str, &str)]) {
        for (path, text) in files {
            let p = root.join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
    }

    fn names(ix: &Index) -> Vec<String> {
        let root = ix.dirs.name(0).len();
        all_paths(ix).iter().filter(|p| p.len() > root).map(|p| p[root + 1..].to_string()).collect()
    }

    fn found(source: Source) -> Vec<String> {
        names(&scan(&source, &["node_modules".into()], None, || true, |_| {}).unwrap().index)
    }

    #[test]
    fn reads_only_what_changed() {
        let root = std::env::temp_dir().join(format!("vefind-again-{}", std::process::id()));
        make(&root, &[("a\\same\\1.txt", ""), ("a\\other\\2.txt", ""), ("repo\\.ignore", "*.log\n"), ("repo\\deep\\x.log", ""), ("repo\\deep\\x.txt", "")]);
        let source = Source { roots: vec![root.clone()], all: false, depth: usize::MAX };
        let day = Duration::from_secs(24 * 3600);
        let long_ago = std::time::SystemTime::now() - day;
        let set_back = |p: &str| std::fs::File::options().access_mode(0x100).custom_flags(0x0200_0000).open(root.join(p)).unwrap().set_modified(long_ago).unwrap();
        let all = ["", "a", "a\\same", "a\\other", "repo", "repo\\.ignore", "repo\\deep"];
        all.iter().for_each(|p| set_back(p));

        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
        let about = Saved { complete: true, took: Duration::ZERO, began: now, all_read: now };
        let first = scan(&source, &[], None, || true, |_| {}).unwrap();
        let again = |ix: &Index| scan(&source, &[], Old::new(ix.clone(), about, now), || true, |_| {}).unwrap();
        let second = again(&first.index);
        assert_eq!((first.read, second.read), (6, 0));
        assert_eq!(names(&first.index), names(&second.index));

        std::fs::write(root.join("a\\other\\new.txt"), "").unwrap();
        std::fs::create_dir(root.join("a\\fresh")).unwrap();
        let third = again(&second.index);
        assert_eq!(third.read, 3, "a, other and the new folder");
        assert!(names(&third.index).contains(&"a\\other\\new.txt".into()) && names(&third.index).contains(&"a\\fresh".into()));

        std::fs::write(root.join("repo\\.ignore"), "*.txt\n").unwrap();
        let fourth = names(&again(&second.index).index);
        std::fs::remove_dir_all(&root).unwrap();
        assert!(fourth.contains(&"repo\\deep\\x.log".into()) && !fourth.contains(&"repo\\deep\\x.txt".into()));
        assert!(Old::new(second.index, about, now + day * 2).is_none());
    }

    #[test]
    fn follows_ignore_rules_and_depth() {
        let root = std::env::temp_dir().join(format!("vefind-scan-{}", std::process::id()));
        make(
            &root,
            &[
                ("repo\\.git\\info\\exclude", "secret.txt\n"),
                ("repo\\.gitignore", "build/\n*.log\n!keep.log\n"),
                ("repo\\build\\out.js", ""),
                ("repo\\src\\main.ts", ""),
                ("repo\\src\\a.log", ""),
                ("repo\\src\\keep.log", ""),
                ("repo\\secret.txt", ""),
                ("repo\\node_modules\\x\\i.js", ""),
                ("plain\\.gitignore", "*.txt\n"),
                ("plain\\note.txt", ""),
                ("plain\\.hidden\\x", ""),
            ],
        );
        let source = |all, depth| Source { roots: vec![root.clone()], all, depth };
        let normal = found(source(false, usize::MAX));
        let shallow = found(source(false, 1));
        let everything = found(source(true, usize::MAX));
        let inside = found(Source { roots: vec![root.join("repo\\src")], all: false, depth: usize::MAX });
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(normal, ["plain", "plain\\note.txt", "repo", "repo\\src", "repo\\src\\keep.log", "repo\\src\\main.ts"]);
        assert_eq!(shallow, ["plain", "repo"]);
        assert!(everything.contains(&"repo\\build\\out.js".to_string()) && everything.contains(&"plain\\.hidden\\x".to_string()));
        assert_eq!(inside, ["keep.log", "main.ts"]);
    }

    #[test]
    fn stops_when_told() {
        let source = Source { roots: vec![std::env::temp_dir()], all: true, depth: usize::MAX };
        assert!(scan(&source, &[], None, || false, |_| {}).is_none());
    }
}
