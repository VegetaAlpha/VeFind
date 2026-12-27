//! The list of every folder and file: names in flat arrays, each entry points to its parent folder.
//! The saved file is these arrays one after the other, so it is used as it is.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use memmap2::Mmap;

use crate::column::Column;
use crate::fold::fold_into;

pub const NONE: u32 = u32::MAX;
const VERSION: u64 = 3;
const FILE_BIT: u32 = 1 << 31;
const HERE_BIT: u32 = 1 << 30;

/// Mark of a folder that is a link: nobody looks inside. The other marks are in `rules.rs`.
pub const LINK: u8 = 1;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Item(u32);

impl Item {
    pub fn dir(id: u32) -> Self {
        Item(id)
    }
    pub fn file(id: u32) -> Self {
        Item(id | FILE_BIT)
    }
    /// The same entry, of the list of the current folder.
    pub fn of_here(self) -> Self {
        Item(self.0 | HERE_BIT)
    }
    pub fn is_file(self) -> bool {
        self.0 & FILE_BIT != 0
    }
    pub fn is_of_here(self) -> bool {
        self.0 & HERE_BIT != 0
    }
    pub fn id(self) -> u32 {
        self.0 & !(FILE_BIT | HERE_BIT)
    }
}

#[derive(Clone, Default)]
pub struct Table {
    text: Column<u8>,
    ends: Column<u32>,
    flat: Column<u8>,
    flat_ends: Column<u32>,
    pub mask: Column<u64>,
    pub starts: Column<u64>,
    pub parent: Column<u32>,
}

fn part<'a>(all: &'a [u8], ends: &[u32], i: usize) -> &'a [u8] {
    let from = if i == 0 { 0 } else { ends[i - 1] as usize };
    all.get(from..ends[i] as usize).unwrap_or_default()
}

impl Table {
    pub fn len(&self) -> usize {
        self.ends.len()
    }

    /// `searched` is the part of the name that queries look at.
    fn push_as(&mut self, name: &str, searched: &str, parent: u32) {
        let f = fold_into(searched, self.flat.edit());
        self.text.edit().extend_from_slice(name.as_bytes());
        self.ends.edit().push(self.text.len() as u32);
        self.flat_ends.edit().push(self.flat.len() as u32);
        self.mask.edit().push(f.mask);
        self.starts.edit().push(f.starts);
        self.parent.edit().push(parent);
    }

    pub fn push(&mut self, name: &str, parent: u32) {
        self.push_as(name, name, parent);
    }

    /// Adds some entries of another table, below `parent`.
    pub fn append(&mut self, other: &Table, which: Range<usize>, parent: u32) {
        if which.is_empty() {
            return;
        }
        let bytes = |ends: &[u32]| if which.start == 0 { 0 } else { ends[which.start - 1] }..ends[which.end - 1];
        let (text, flat) = (bytes(&other.ends), bytes(&other.flat_ends));
        let (to_text, to_flat) = (self.text.len() as u32, self.flat.len() as u32);
        self.text.edit().extend_from_slice(&other.text[text.start as usize..text.end as usize]);
        self.flat.edit().extend_from_slice(&other.flat[flat.start as usize..flat.end as usize]);
        self.ends.edit().extend(other.ends[which.clone()].iter().map(|e| e - text.start + to_text));
        self.flat_ends.edit().extend(other.flat_ends[which.clone()].iter().map(|e| e - flat.start + to_flat));
        self.mask.edit().extend_from_slice(&other.mask[which.clone()]);
        self.starts.edit().extend_from_slice(&other.starts[which]);
        let n = self.ends.len();
        self.parent.edit().resize(n, parent);
    }

    pub fn name(&self, i: usize) -> &str {
        std::str::from_utf8(part(&self.text, &self.ends, i)).unwrap_or_default()
    }

    pub fn flat(&self, i: usize) -> &[u8] {
        part(&self.flat, &self.flat_ends, i)
    }

    /// Where the children of each of `folders` folders are.
    pub fn children(&self, folders: usize) -> Vec<Range<u32>> {
        let mut found = vec![0..0; folders];
        let mut from = 0;
        for same in self.parent.chunk_by(|a, b| a == b) {
            let to = from + same.len() as u32;
            if let Some(range) = found.get_mut(same[0] as usize) {
                *range = from..to;
            }
            from = to;
        }
        found
    }

    /// Makes room for as much as `other` holds, so growing never needs double the memory.
    fn make_room(&mut self, other: &Table) {
        let more = |n: usize| n + n / 32;
        self.text.edit().reserve_exact(more(other.text.len()));
        self.flat.edit().reserve_exact(more(other.flat.len()));
        [&mut self.ends, &mut self.flat_ends, &mut self.parent].into_iter().for_each(|c| c.edit().reserve_exact(more(other.len())));
        [&mut self.mask, &mut self.starts].into_iter().for_each(|c| c.edit().reserve_exact(more(other.len())));
    }

    fn write(&self, out: &mut impl Write) -> std::io::Result<()> {
        [&self.text, &self.flat].into_iter().try_for_each(|c| c.write(out))?;
        [&self.ends, &self.flat_ends, &self.parent].into_iter().try_for_each(|c| c.write(out))?;
        [&self.mask, &self.starts].into_iter().try_for_each(|c| c.write(out))
    }

    fn read(file: &Arc<Mmap>, at: &mut usize) -> Option<Table> {
        let (text, flat) = (Column::read(file, at)?, Column::read(file, at)?);
        let (ends, flat_ends, parent) = (Column::<u32>::read(file, at)?, Column::<u32>::read(file, at)?, Column::<u32>::read(file, at)?);
        let (mask, starts) = (Column::<u64>::read(file, at)?, Column::<u64>::read(file, at)?);
        let n = ends.len();
        let same = [flat_ends.len(), parent.len(), mask.len(), starts.len()].iter().all(|l| *l == n);
        same.then_some(Table { text, ends, flat, flat_ends, mask, starts, parent })
    }
}

/// What the saved file says about itself.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Saved {
    /// `false`: the reading was still going on.
    pub complete: bool,
    pub took: Duration,
    /// When this reading began, and when every folder was last read; since 1970.
    pub began: Duration,
    pub all_read: Duration,
}

#[derive(Clone, Default)]
pub struct Index {
    /// A parent always comes before its children, and children of one folder are together.
    pub dirs: Table,
    pub files: Table,
    pub marks: Column<u8>,
    pub depth: Vec<u16>,
}

fn last_part(path: &str) -> &str {
    path.trim_end_matches('\\').rsplit('\\').next().unwrap_or(path)
}

impl Index {
    /// Empty, with room for as much as `other`.
    pub fn like(other: &Index) -> Index {
        let mut ix = Index::default();
        ix.dirs.make_room(&other.dirs);
        ix.files.make_room(&other.files);
        ix
    }

    pub fn add_root(&mut self, path: &str) -> u32 {
        self.dirs.push_as(path, last_part(path), NONE);
        self.marks.edit().push(0);
        self.depth.push(0);
        self.dirs.len() as u32 - 1
    }

    /// Adds what is inside folder `parent`; returns the number given to the first new folder.
    pub fn add_children(&mut self, parent: u32, dirs: &Table, marks: &[u8], files: &Table) -> u32 {
        let first = self.dirs.len() as u32;
        self.dirs.append(dirs, 0..dirs.len(), parent);
        self.marks.edit().extend_from_slice(marks);
        self.depth.resize(self.dirs.len(), self.depth[parent as usize] + 1);
        self.files.append(files, 0..files.len(), parent);
        first
    }

    fn table(&self, item: Item) -> &Table {
        if item.is_file() { &self.files } else { &self.dirs }
    }

    pub fn name(&self, item: Item) -> &str {
        last_part(self.table(item).name(item.id() as usize))
    }

    pub fn flat(&self, item: Item) -> &[u8] {
        self.table(item).flat(item.id() as usize)
    }

    pub fn path(&self, item: Item) -> String {
        let t = self.table(item);
        let mut parts = vec![t.name(item.id() as usize)];
        let mut up = t.parent[item.id() as usize];
        while up != NONE {
            parts.push(self.dirs.name(up as usize));
            up = self.dirs.parent[up as usize];
        }
        let mut path = String::with_capacity(parts.iter().map(|p| p.len() + 1).sum());
        for p in parts.iter().rev() {
            if !path.is_empty() && !path.ends_with('\\') {
                path.push('\\');
            }
            path.push_str(p);
        }
        path
    }

    fn find_dir(&self, path: &str) -> Option<u32> {
        let path = path.trim_end_matches('\\').to_lowercase();
        (0..self.dirs.len()).filter(|&i| self.dirs.parent[i] == NONE).find_map(|root| {
            let base = self.dirs.name(root).trim_end_matches('\\').to_lowercase();
            let rest = path.strip_prefix(&base)?;
            if !rest.is_empty() && !rest.starts_with('\\') {
                return None;
            }
            rest.split('\\').filter(|p| !p.is_empty()).try_fold(root as u32, |at, part| {
                (0..self.dirs.len()).find(|&i| self.dirs.parent[i] == at && self.dirs.name(i).to_lowercase() == part).map(|i| i as u32)
            })
        })
    }

    /// For every folder: is it one of `folders`, or below one? Empty when none of them is here.
    pub fn below(&self, folders: &[PathBuf]) -> Vec<bool> {
        let ids: Vec<u32> = folders.iter().filter_map(|f| self.find_dir(&f.to_string_lossy())).collect();
        let Some(first) = ids.iter().min() else { return vec![] };
        let mut below = vec![false; self.dirs.len()];
        for i in *first as usize..below.len() {
            let up = self.dirs.parent[i];
            below[i] = ids.contains(&(i as u32)) || (up != NONE && below[up as usize]);
        }
        below
    }

    /// `file` must be a new one: Windows does not replace a file that a finder still reads from.
    pub fn save(&self, file: &Path, about: Saved) -> std::io::Result<()> {
        let tmp = file.with_extension("tmp");
        let write = || {
            let mut out = BufWriter::with_capacity(1 << 20, File::create(&tmp)?);
            let millis = |d: Duration| d.as_millis() as u64;
            for n in [VERSION, about.complete.into(), millis(about.took), millis(about.began), millis(about.all_read)] {
                out.write_all(&n.to_le_bytes())?;
            }
            self.dirs.write(&mut out)?;
            self.marks.write(&mut out)?;
            self.files.write(&mut out)?;
            out.flush()
        };
        write().and_then(|()| std::fs::rename(&tmp, file)).inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
    }

    pub fn load(file: &Path) -> Option<(Index, Saved)> {
        let file = File::open(file).ok()?;
        // SAFETY: vefind never changes a saved list, it writes a new file each time.
        let file = Arc::new(unsafe { Mmap::map(&file) }.ok()?);
        let number = |i: usize| Some(u64::from_le_bytes(file.get(i * 8..i * 8 + 8)?.try_into().ok()?));
        if number(0)? != VERSION {
            return None;
        }
        let time = |i| number(i).map(Duration::from_millis);
        let about = Saved { complete: number(1)? == 1, took: time(2)?, began: time(3)?, all_read: time(4)? };
        let mut at = 40;
        let (dirs, marks, files) = (Table::read(&file, &mut at)?, Column::read(&file, &mut at)?, Table::read(&file, &mut at)?);
        let mut depth: Vec<u16> = Vec::with_capacity(dirs.len());
        for (i, &p) in dirs.parent.iter().enumerate() {
            match p {
                NONE => depth.push(0),
                p if (p as usize) < i => depth.push(depth[p as usize] + 1),
                _ => return None,
            }
        }
        (marks.len() == dirs.len()).then_some((Index { dirs, files, marks, depth }, about))
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Builds an index from paths below one root; a trailing `\` means folder.
    pub fn index_of(root: &str, paths: &[&str]) -> Index {
        let mut ix = Index::default();
        ix.add_root(root);
        for p in paths {
            let (is_dir, p) = (p.ends_with('\\'), p.trim_end_matches('\\'));
            let parts: Vec<&str> = p.split('\\').collect();
            let mut at = 0;
            for (k, part) in parts.iter().enumerate() {
                let last = k + 1 == parts.len();
                if last && !is_dir {
                    ix.files.push(part, at);
                } else {
                    let known = (0..ix.dirs.len()).find(|&i| ix.dirs.parent[i] == at && ix.dirs.name(i) == *part);
                    at = known.unwrap_or_else(|| {
                        ix.dirs.push(part, at);
                        ix.marks.edit().push(0);
                        ix.depth.push(ix.depth[at as usize] + 1);
                        ix.dirs.len() - 1
                    }) as u32;
                }
            }
        }
        ix
    }

    pub fn all_paths(ix: &Index) -> Vec<String> {
        let items = (0..ix.dirs.len() as u32).map(Item::dir).chain((0..ix.files.len() as u32).map(Item::file));
        let mut v: Vec<String> = items.map(|i| ix.path(i)).collect();
        v.sort();
        v
    }

    #[test]
    fn saves_and_loads_the_same_list() {
        let ix = index_of("C:\\x", &["a\\b\\", "a\\c.txt", "Tài liệu\\d.md"]);
        let file = std::env::temp_dir().join(format!("vefind-test-{}.bin", std::process::id()));
        let about = Saved { complete: true, took: Duration::from_secs(7), began: Duration::from_millis(12), all_read: Duration::from_millis(5) };
        ix.save(&file, about).unwrap();
        let (back, said) = Index::load(&file).unwrap();
        assert_eq!(all_paths(&ix), all_paths(&back));
        assert_eq!((&ix.depth, about), (&back.depth, said));
        drop(back);
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn a_broken_file_is_not_loaded() {
        let ix = index_of("C:\\x", &["a\\b\\", "a\\c.txt"]);
        let file = std::env::temp_dir().join(format!("vefind-broken-{}.bin", std::process::id()));
        ix.save(&file, Saved::default()).unwrap();
        let whole = std::fs::read(&file).unwrap();
        for cut in 0..whole.len() {
            std::fs::write(&file, &whole[..cut]).unwrap();
            assert!(Index::load(&file).is_none(), "cut at {cut}");
        }
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn knows_what_is_below_a_folder() {
        let ix = index_of("C:\\x", &["a\\b\\c.txt", "a\\d.txt", "e\\f.txt"]);
        let below = |p: &str| -> Vec<String> { ix.below(&[p.into()]).iter().enumerate().filter(|b| *b.1).map(|(i, _)| ix.path(Item::dir(i as u32))).collect() };
        assert_eq!(below("c:\\X\\A\\"), ["C:\\x\\a", "C:\\x\\a\\b"]);
        assert!(below("C:\\x\\missing").is_empty() && below("C:\\xy").is_empty());
    }

    #[test]
    fn copies_a_part_of_another_list() {
        let ix = index_of("C:\\x", &["a\\1.txt", "b\\2.txt", "b\\Đá.txt", "c\\4.txt"]);
        let ranges = ix.files.children(ix.dirs.len());
        assert_eq!(ranges, [0..0, 0..1, 1..3, 3..4]);
        let mut to = Table::default();
        to.push("0.txt", 9);
        to.append(&ix.files, 1..3, 5);
        assert_eq!((to.name(1), to.name(2), to.flat(2), &to.parent[..]), ("2.txt", "Đá.txt", &b"datxt"[..], &[9, 5, 5][..]));
    }

    #[test]
    fn a_drive_root_has_one_backslash() {
        let ix = index_of("M:\\", &["a\\b.txt"]);
        assert_eq!(ix.path(Item::file(0)), "M:\\a\\b.txt");
    }
}
