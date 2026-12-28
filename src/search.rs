//! Finds and orders entries for what was typed.
//!
//! Only names that match are found, not everything inside a matching folder; `rocket\` finds that.
//! The order: exact name, start of a word, middle of a word, name + parent, letters in order.
//! Within one group: the current folder, then often used, then fewer folders deep, then shorter names.
//! Files turn that around: every file of the current folder that matches well comes first.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use memchr::memmem::Finder;
use rayon::ThreadPool;
use rayon::prelude::*;

use crate::fold::{bit, each_byte, fold};
use crate::index::{Index, Item, NONE, Table};
use crate::sys;

/// Nobody scrolls further, and ordering rows is what takes the time. Inside one folder all are shown.
const ROWS: usize = 1_000;
const ROWS_INSIDE: usize = 50_000;
const MAX_LETTERS: usize = 64;
/// Names one thread looks at before it takes more.
const PIECE: usize = 16_384;

const EXACT: u64 = 0;
const WORD: u64 = 1;
const INSIDE: u64 = 2;
const WITH_PARENT: u64 = 3;
const LETTERS: u64 = 4;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Files,
    Folders,
    Both,
}

/// How often each entry was picked before (empty = nothing known).
#[derive(Default)]
struct Used {
    dirs: Vec<u16>,
    files: Vec<u16>,
}

/// One list, and what is known about its entries.
#[derive(Default)]
struct Part {
    index: Arc<Index>,
    used: Used,
    /// For every folder: is it the current one, or below it? Empty when it is not in this list.
    below: Vec<bool>,
}

/// The big list, and one of the current folder when the big one does not have it or may be old.
#[derive(Default)]
pub struct Lists {
    all: Part,
    here: Option<Part>,
}

impl Lists {
    pub fn set_all(&mut self, index: Arc<Index>, here: &[PathBuf], picked: &[(String, u16)]) {
        self.all = Part { below: index.below(here), used: used_in(&index, picked), index };
    }

    pub fn set_here(&mut self, index: Option<Arc<Index>>, picked: &[(String, u16)]) {
        self.here = index.map(|index| Part { below: vec![true; index.dirs.len()], used: used_in(&index, picked), index });
    }

    /// Does the big list have the current folder?
    pub fn has_here(&self) -> bool {
        !self.all.below.is_empty()
    }

    fn part(&self, item: Item) -> &Part {
        if item.is_of_here() { self.here.as_ref().unwrap_or(&self.all) } else { &self.all }
    }

    pub fn name(&self, item: Item) -> &str {
        self.part(item).index.name(item)
    }

    pub fn path(&self, item: Item) -> String {
        self.part(item).index.path(item)
    }

    pub fn is_here(&self, item: Item) -> bool {
        self.part(item).is_below(item)
    }

    fn flat(&self, item: Item) -> &[u8] {
        self.part(item).index.flat(item)
    }
}

impl Part {
    fn table(&self, is_file: bool) -> &Table {
        if is_file { &self.index.files } else { &self.index.dirs }
    }

    /// Below the current folder; that folder itself is not.
    fn is_below(&self, item: Item) -> bool {
        let up = self.table(item.is_file()).parent[item.id() as usize];
        self.below.get(up as usize).is_some_and(|b| *b)
    }
}

struct Term {
    flat: Vec<u8>,
    mask: u64,
    finder: Finder<'static>,
}

impl Term {
    fn new(flat: Vec<u8>) -> Term {
        Term { mask: mask_of(&flat), finder: Finder::new(&flat).into_owned(), flat }
    }

    /// Where the term is in `flat`, a start of a word if possible.
    fn find(&self, flat: &[u8], starts: u64) -> Option<(usize, bool)> {
        let mut first = None;
        for at in self.finder.find_iter(flat) {
            if at < 64 && starts >> at & 1 == 1 {
                return Some((at, true));
            }
            first = first.or(Some((at, false)));
        }
        first
    }
}

fn mask_of(flat: &[u8]) -> u64 {
    flat.iter().fold(0, |m, b| m | bit(*b))
}

pub struct Query {
    /// Words looked for in the name, or in a folder above it.
    words: Vec<Term>,
    /// Words before a `\`: only in a folder above.
    above: Vec<Term>,
    /// `.ts`: the name must end with it.
    ext: Option<Vec<u8>>,
    /// Ends with a `\`: also what is only inside a folder with these words.
    inside: bool,
    /// All words together, so `rocket tower` finds `rocket-tower` and `RocketTower`.
    joined: Term,
}

impl Query {
    pub fn new(text: &str) -> Query {
        let (mut words, mut above, mut ext) = (vec![], vec![], None);
        for part in text.split_whitespace() {
            let pieces: Vec<&str> = part.split(['\\', '/']).collect();
            let (name, parents) = pieces.split_last().expect("split gives at least one");
            above.extend(parents.iter().filter(|p| !p.ends_with(':')).map(|p| fold(p)).filter(|f| !f.is_empty()).map(Term::new));
            let flat = fold(name);
            if flat.is_empty() {
                continue;
            }
            if name.starts_with('.') && !name[1..].contains('.') {
                ext = Some(flat);
            } else {
                words.push(Term::new(flat));
            }
        }
        words.truncate(16);
        above.truncate(16);
        let joined = Term::new(words.iter().flat_map(|w| w.flat.iter().copied()).collect());
        Query { words, above, ext, inside: text.trim_end().ends_with(['\\', '/']), joined }
    }

    /// In a command `\` and `.` are nothing special.
    pub fn for_command(text: &str) -> Query {
        let words: Vec<Term> = text.split_whitespace().map(fold).filter(|f| !f.is_empty()).take(16).map(Term::new).collect();
        let joined = Term::new(words.iter().flat_map(|w| w.flat.iter().copied()).collect());
        Query { words, above: vec![], ext: None, inside: false, joined }
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty() && self.above.is_empty() && self.ext.is_none()
    }

    fn all_words(&self) -> u32 {
        (1 << self.words.len()) - 1
    }

    fn all_bits(&self) -> u32 {
        self.all_words() | ((1 << self.above.len()) - 1) << 16
    }

    fn terms(&self) -> impl Iterator<Item = (u32, &Term)> {
        let words = self.words.iter().enumerate().map(|(i, t)| (1 << i, t));
        words.chain(self.above.iter().enumerate().map(|(i, t)| (1 << (16 + i), t)))
    }

    /// Terms found in the name of a folder above. One letter alone would match nearly everything.
    fn bits_in(&self, flat: &[u8], mask: u64) -> u32 {
        let fits = |t: &Term| t.flat.len() > 1 && t.mask & !mask == 0 && t.finder.find(flat).is_some();
        self.terms().filter(|(_, t)| fits(t)).fold(0, |b, (bit, _)| b | bit)
    }

    /// `C:\Users\me` is above everything: a word must be exactly `me`, only `me\…` may be a part.
    fn bits_in_root(&self, path: &str) -> u32 {
        let parts: Vec<Vec<u8>> = path.split('\\').map(fold).collect();
        let words = self.words.iter().enumerate().filter(|(_, w)| parts.contains(&w.flat)).fold(0, |b, (i, _)| b | 1 << i);
        parts.iter().fold(words, |b, p| b | (self.bits_in(p, !0) & !self.all_words()))
    }

    /// The list of the current folder starts there, but the folders above it count as usual.
    fn bits_in_path(&self, path: &str) -> u32 {
        path.split('\\').fold(0, |b, p| b | self.bits_in(&fold(p), !0))
    }

    /// For every folder: which terms are in its name or in a folder above it.
    fn bits_of_dirs(&self, ix: &Index, root: impl Fn(&str) -> u32) -> Vec<u32> {
        let t = &ix.dirs;
        let mut bits: Vec<u32> = pool().install(|| (0..t.len()).into_par_iter().with_min_len(PIECE).map(|i| self.bits_in(t.flat(i), t.mask[i])).collect());
        for i in 0..bits.len() {
            match t.parent[i] {
                NONE => bits[i] = root(t.name(i)),
                up => bits[i] |= bits[up as usize],
            }
        }
        bits
    }

    /// A quick look at the letters alone: `false` means `rank` would say no too.
    fn may_match(&self, mask: u64, above: u32) -> bool {
        let here_or_above = |(i, w): (usize, &Term)| above >> i & 1 == 1 || w.mask & !mask == 0;
        self.joined.mask & !mask == 0 || (above != 0 && self.words.iter().enumerate().all(here_or_above))
    }

    fn rank(&self, name: &Name, above: u32) -> Option<Rank> {
        if let Some(e) = &self.ext {
            let at = name.flat.len().checked_sub(e.len())?;
            if !name.flat.ends_with(e) || (at < 64 && name.starts >> at & 1 == 0) {
                return None;
            }
        }
        let parents_ok = above >> 16 == self.all_bits() >> 16;
        if self.words.is_empty() {
            return parents_ok.then(|| Rank::new(WORD, 0, name.flat.len()));
        }
        if !parents_ok {
            return None;
        }
        let extra = name.flat.len().saturating_sub(self.joined.flat.len());
        if self.joined.mask & !name.mask == 0
            && let Some((at, word)) = self.joined.find(name.flat, name.starts)
        {
            let whole = at == 0 && (extra == 0 || name.stem_len() == Some(self.joined.flat.len()));
            return Some(Rank::new(if whole { EXACT } else if word { WORD } else { INSIDE }, 0, extra));
        }
        let (mut found, mut at_word, mut len) = (0u32, true, 0);
        for (i, w) in self.words.iter().enumerate().filter(|(_, w)| w.mask & !name.mask == 0) {
            if let Some((_, word)) = w.find(name.flat, name.starts) {
                found |= 1 << i;
                at_word &= word;
                len += w.flat.len();
            }
        }
        let all = self.all_words();
        if found == all {
            return Some(Rank::new(if at_word { WORD } else { INSIDE }, 0, extra));
        }
        if found != 0 && (found | above) & all == all {
            let whole = len == name.flat.len() || name.stem_len() == Some(len);
            let fit = if whole { 0 } else if at_word { 1 } else { 2 };
            return Some(Rank::new(WITH_PARENT, fit, name.flat.len() - len.min(name.flat.len())));
        }
        if self.inside && above & all == all {
            return Some(Rank::new(WITH_PARENT, 3, name.flat.len()));
        }
        if self.joined.mask & !name.mask != 0 {
            return None;
        }
        letters(name.flat, name.starts, &self.joined.flat).map(|(cost, _)| Rank::new(LETTERS, u64::from(cost > 0), cost))
    }
}

struct Name<'a> {
    table: &'a Table,
    id: usize,
    flat: &'a [u8],
    mask: u64,
    starts: u64,
    is_file: bool,
}

impl Name<'_> {
    /// Length of the folded name without its extension.
    fn stem_len(&self) -> Option<usize> {
        let (stem, _) = self.table.name(self.id).rsplit_once('.').filter(|_| self.is_file)?;
        let mut n = 0;
        each_byte(stem, |_, _, _| n += 1);
        Some(n)
    }
}

struct Rank {
    group: u64,
    fit: u64,
    extra: u64,
}

impl Rank {
    fn new(group: u64, fit: u64, extra: usize) -> Rank {
        Rank { group, fit, extra: extra.min(255) as u64 }
    }
}

/// Position in the name of each typed letter. Not a `Vec`: this runs for very many names, and
/// asking for memory makes the threads wait for each other.
type Places = [u16; MAX_LETTERS];

/// The first letters of words in a row: `wrt` → `web-rocket-tower`.
fn first_letters(flat: &[u8], starts: u64, q: &[u8]) -> Option<Places> {
    let mut words = starts;
    while words.count_ones() as usize >= q.len() {
        let mut places = [0; MAX_LETTERS];
        let mut rest = words;
        let fits = q.iter().zip(&mut places).all(|(letter, place)| {
            let at = rest.trailing_zeros() as usize;
            rest &= rest - 1;
            *place = at as u16;
            flat[at] == *letter
        });
        if fits {
            return Some(places);
        }
        words &= words - 1;
    }
    None
}

/// The letters of `q` in order inside `flat` (`wrt` → `web-rocket-tower`, `rocketower` → `rocket-tower`).
/// Gives how scattered they are and where; `None` when too scattered to mean anything.
fn letters(flat: &[u8], starts: u64, q: &[u8]) -> Option<(usize, Places)> {
    if q.len() < 2 || q.len() > MAX_LETTERS {
        return None;
    }
    if let Some(places) = first_letters(flat, starts, q) {
        return Some((0, places));
    }
    if q.len() < 3 {
        return None;
    }
    let mut found = 0;
    let end = flat.iter().position(|b| {
        found += usize::from(*b == q[found]);
        found == q.len()
    })?;
    let mut places = [0; MAX_LETTERS];
    let mut left = q.len();
    let mut at = end + 1;
    while left > 0 {
        at -= 1;
        if flat[at] == q[left - 1] {
            left -= 1;
            places[left] = at as u16;
        }
    }
    let used = &places[..q.len()];
    let is_start = |at: u16| at < 64 && starts >> at & 1 == 1;
    let loose = (0..used.len()).filter(|&k| (k == 0 || used[k - 1] + 1 != used[k]) && !is_start(used[k])).count();
    let gaps = end - at + 1 - q.len();
    (loose <= (q.len() / 2).max(1) && gaps <= q.len() * 2).then_some((loose * 16 + gaps, places))
}

#[derive(Clone, Copy, Debug)]
pub struct Hit {
    key: u64,
    pub item: Item,
}

#[derive(Default)]
pub struct Found {
    /// Best first, not all of them.
    pub hits: Vec<Hit>,
    pub total: usize,
}

/// How well the best result matches.
#[derive(Clone, Copy, PartialEq, PartialOrd, Debug)]
pub enum Fit {
    Name,
    FirstLetters,
    Scattered,
    Nothing,
}

impl Found {
    pub fn fit(&self) -> Fit {
        match self.hits.first().map(|h| (h.key >> 60 & 7, h.key >> 58 & 3)) {
            None => Fit::Nothing,
            Some((LETTERS, 0)) => Fit::FirstLetters,
            Some((LETTERS, _)) => Fit::Scattered,
            Some(_) => Fit::Name,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Scope {
    pub kind: Kind,
    /// The searched folders themselves can be picked too.
    pub roots: bool,
    pub only_here: bool,
}

/// Few threads: on a busy computer the last of many threads is the one everybody waits for.
fn pool() -> &'static ThreadPool {
    static POOL: OnceLock<ThreadPool> = OnceLock::new();
    POOL.get_or_init(|| {
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        rayon::ThreadPoolBuilder::new().num_threads((cores / 2).clamp(1, 6)).start_handler(|_| sys::go_first()).build().expect("search threads")
    })
}

/// The best rows so far, and how many there were in all.
struct Best {
    hits: Vec<Hit>,
    total: usize,
    rows: usize,
}

impl Best {
    fn of(kind: Kind) -> Best {
        Best { hits: vec![], total: 0, rows: if kind == Kind::Both { ROWS_INSIDE } else { ROWS } }
    }

    fn add(&mut self, more: impl Iterator<Item = Hit>) {
        let before = self.hits.len();
        self.hits.extend(more);
        self.total += self.hits.len() - before;
        if self.hits.len() > self.rows * 8 {
            self.cut();
        }
    }

    fn join(mut self, other: Best) -> Best {
        self.total += other.total;
        self.hits.extend(other.hits);
        self.cut();
        self
    }

    fn cut(&mut self) {
        if self.hits.len() > self.rows {
            self.hits.select_nth_unstable_by_key(self.rows, |h| h.key);
            self.hits.truncate(self.rows);
        }
    }
}

/// Smaller is better, from the highest bit down. The current folder only counts for a good match:
/// scattered letters in it are no better than elsewhere.
fn key(rank: Rank, here: bool, is_file: bool, blank: bool, used: u16, depth: u16) -> u64 {
    let first = here && rank.group <= WITH_PARENT;
    let not = |yes: bool| u64::from(!yes);
    not(!is_file || first) << 63
        | rank.group << 60
        | rank.fit << 58
        | not(first || blank) << 57
        | u64::from(!used) << 40
        | not(here || !blank) << 39
        | u64::from(depth.min(127)) << 32
        | u64::from(is_file) << 31
        | rank.extra
}

pub fn search(lists: &Lists, scope: &Scope, q: &Query) -> Found {
    let mut best = search_part(&lists.all, false, lists.here.is_some(), scope, q);
    if let Some(here) = &lists.here {
        best = best.join(search_part(here, true, false, scope, q));
    }
    best.cut();
    Found { hits: in_order(lists, best.hits), total: best.total }
}

/// The best match first; the first one in `lines` when they match equally well.
pub fn search_commands(lines: &Table, q: &Query) -> Found {
    let one = |i: usize| {
        let rank = if q.is_empty() {
            Rank::new(0, 0, 0)
        } else if q.may_match(lines.mask[i], 0) {
            q.rank(&Name { table: lines, id: i, flat: lines.flat(i), mask: lines.mask[i], starts: lines.starts[i], is_file: false }, 0)?
        } else {
            return None;
        };
        Some(Hit { key: rank.group << 60 | rank.fit << 58 | i as u64, item: Item::file(i as u32) })
    };
    let mut hits: Vec<Hit> = (0..lines.len()).filter_map(one).collect();
    hits.sort_unstable_by_key(|h| h.key);
    Found { total: hits.len(), hits }
}

/// `skip_here`: the other list has the current folder.
fn search_part(part: &Part, is_here: bool, skip_here: bool, scope: &Scope, q: &Query) -> Best {
    let ix = &*part.index;
    let blank = q.is_empty();
    // One word is in the name itself: the folders above only matter for more.
    let bits = match (q.words.len() < 2 && q.above.is_empty(), is_here, scope.roots) {
        (true, ..) => vec![],
        (_, true, _) => q.bits_of_dirs(ix, |path| q.bits_in_path(path)),
        (_, _, true) => q.bits_of_dirs(ix, |path| q.bits_in_root(path)),
        _ => q.bits_of_dirs(ix, |_| 0),
    };
    let one = |t: &Table, used: &[u16], is_file: bool, i: usize| -> Option<Hit> {
        let up = t.parent[i];
        let here = part.below.get(up as usize).is_some_and(|b| *b);
        if (up == NONE && (is_here || !scope.roots)) || (here && skip_here) || (!here && scope.only_here) {
            return None;
        }
        let rank = if blank {
            Rank::new(0, 0, 0)
        } else {
            let mask = t.mask[i];
            let above = bits.get(up as usize).copied().unwrap_or(0);
            if !q.may_match(mask, above) {
                return None;
            }
            q.rank(&Name { table: t, id: i, flat: t.flat(i), mask, starts: t.starts[i], is_file }, above)?
        };
        let depth = if is_file { ix.depth.get(up as usize).map_or(0, |d| d + 1) } else { ix.depth[i] };
        let item = if is_file { Item::file(i as u32) } else { Item::dir(i as u32) };
        let key = key(rank, here, is_file, blank, used.get(i).copied().unwrap_or(0), depth);
        Some(Hit { key, item: if is_here { item.of_here() } else { item } })
    };
    let empty = || Best::of(scope.kind);
    let mut best = empty();
    let sides = [(&ix.dirs, &part.used.dirs, false), (&ix.files, &part.used.files, true)];
    for (table, used, is_file) in sides.into_iter().filter(|s| scope.kind == Kind::Both || s.2 == (scope.kind == Kind::Files)) {
        let n = table.len();
        let look = |mut best: Best, piece: usize| {
            let from = piece * PIECE;
            best.add((from..n.min(from + PIECE)).filter_map(|i| one(table, used, is_file, i)));
            best
        };
        best = best.join(pool().install(|| (0..n.div_ceil(PIECE)).into_par_iter().fold(empty, look).reduce(empty, Best::join)));
    }
    best
}

/// By key, then name, then path. The first letters are kept next to the key: looking up a name for
/// every comparison is what takes the time.
fn in_order(lists: &Lists, hits: Vec<Hit>) -> Vec<Hit> {
    let start = |h: &Hit| {
        let mut letters = [0u8; 8];
        letters.iter_mut().zip(lists.flat(h.item)).for_each(|(to, from)| *to = *from);
        (h.key, letters)
    };
    let mut rows: Vec<((u64, [u8; 8]), Hit)> = hits.into_iter().map(|h| (start(&h), h)).collect();
    rows.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| lists.flat(a.1.item).cmp(lists.flat(b.1.item))));
    for same in rows.chunk_by_mut(|a, b| a.0 == b.0 && lists.flat(a.1.item) == lists.flat(b.1.item)) {
        if same.len() > 1 {
            same.sort_by_cached_key(|r| lists.path(r.1.item).to_lowercase());
        }
    }
    rows.into_iter().map(|r| r.1).collect()
}

/// Byte positions of `name` to light up.
pub fn lit_in_name(q: &Query, name: &str) -> Vec<usize> {
    let (mut flat, mut from, mut starts) = (vec![], vec![], 0u64);
    each_byte(name, |b, at, word| {
        if word && flat.len() < 64 {
            starts |= 1 << flat.len();
        }
        flat.push(b);
        from.push(at);
    });
    let run = |t: &Term| t.find(&flat, starts).map(|(at, _)| (at..at + t.flat.len()).collect::<Vec<_>>());
    let mut lit: Vec<usize> = if q.words.is_empty() {
        vec![]
    } else if let Some(all) = run(&q.joined) {
        all
    } else {
        let each: Vec<usize> = q.words.iter().filter_map(run).flatten().collect();
        if each.is_empty() { letters(&flat, starts, &q.joined.flat).map(|l| l.1[..q.joined.flat.len()].iter().map(|at| usize::from(*at)).collect()).unwrap_or_default() } else { each }
    };
    if let Some(e) = &q.ext
        && flat.ends_with(e)
    {
        lit.extend(flat.len() - e.len()..flat.len());
    }
    lit.into_iter().map(|i| from[i]).collect()
}

/// Gives every entry in `picked` (path, score) its score in this index.
fn used_in(ix: &Index, picked: &[(String, u16)]) -> Used {
    let mut used = Used { dirs: vec![0; ix.dirs.len()], files: vec![0; ix.files.len()] };
    if picked.is_empty() {
        return used;
    }
    let wanted: HashMap<String, u16> = picked.iter().map(|(p, s)| (p.to_lowercase(), *s)).collect();
    let names: HashSet<Vec<u8>> = picked.iter().map(|(p, _)| fold(p.trim_end_matches('\\').rsplit('\\').next().unwrap_or(p))).collect();
    let masks: HashSet<u64> = names.iter().map(|n| mask_of(n)).collect();
    let score = |t: &Table, item: Item| {
        let i = item.id() as usize;
        let maybe = masks.contains(&t.mask[i]) && names.contains(t.flat(i));
        if maybe { wanted.get(&ix.path(item).to_lowercase()).map(|s| (i, *s)) } else { None }
    };
    let scores = |t: &Table, item: fn(u32) -> Item| -> Vec<(usize, u16)> {
        pool().install(|| (0..t.len() as u32).into_par_iter().with_min_len(PIECE).filter_map(|i| score(t, item(i))).collect())
    };
    scores(&ix.dirs, Item::dir).into_iter().for_each(|(i, s)| used.dirs[i] = s);
    scores(&ix.files, Item::file).into_iter().for_each(|(i, s)| used.files[i] = s);
    used
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::tests::index_of;

    fn ask(ix: &Index, kind: Kind, text: &str) -> Vec<String> {
        ask_used(ix, kind, text, &[])
    }

    fn ask_used(ix: &Index, kind: Kind, text: &str, picked: &[(String, u16)]) -> Vec<String> {
        let mut lists = Lists::default();
        lists.set_all(Arc::new(ix.clone()), &[], picked);
        answers(&lists, kind, text, false)
    }

    fn answers(lists: &Lists, kind: Kind, text: &str, only_here: bool) -> Vec<String> {
        let found = search(lists, &Scope { kind, roots: false, only_here }, &Query::new(text));
        found.hits.iter().map(|h| lists.path(h.item)[3..].to_string()).collect()
    }

    fn folders() -> Index {
        index_of(
            "C:\\",
            &[
                "rocketower\\abc\\def\\",
                "xyz\\deep\\deeper\\rocketower\\abc\\",
                "ddd\\rocketower\\assets\\",
                "demo\\web-rocket-tower\\docs\\sources\\rocket-tower-gdd\\",
                "demo\\web-rocket-tower\\assets\\",
                "mini\\mini-rocket-tower\\src\\",
                "other\\skytower\\",
            ],
        )
    }

    #[test]
    fn same_name_comes_first_wherever_it_is() {
        let got = ask(&folders(), Kind::Folders, "rocketower");
        assert_eq!(got[..3], ["rocketower", "ddd\\rocketower", "xyz\\deep\\deeper\\rocketower"]);
    }

    #[test]
    fn what_is_inside_needs_a_backslash() {
        let ix = folders();
        assert_eq!(ask(&ix, Kind::Folders, "skytower"), ["other\\skytower"]);
        assert!(ask(&ix, Kind::Folders, "rocketower").iter().all(|p| p.rsplit('\\').next().unwrap().contains("rocket")));
        assert_eq!(ask(&ix, Kind::Folders, "ddd\\"), ["ddd\\rocketower", "ddd\\rocketower\\assets"]);
        assert_eq!(ask(&ix, Kind::Folders, "mini rocket tower\\"), ["mini\\mini-rocket-tower\\src"]);
        assert_eq!(ask(&ix, Kind::Folders, "docs web\\")[0], "demo\\web-rocket-tower\\docs");
    }

    #[test]
    fn tells_how_well_the_best_one_matches() {
        let mut lists = Lists::default();
        lists.set_all(Arc::new(folders()), &[], &[]);
        let fit = |q: &str| search(&lists, &Scope { kind: Kind::Folders, roots: false, only_here: false }, &Query::new(q)).fit();
        let got = ["", "tower", "demo assets", "wrt", "rocktower", "zzz"].map(fit);
        assert_eq!(got, [Fit::Name, Fit::Name, Fit::Name, Fit::FirstLetters, Fit::Scattered, Fit::Nothing]);
    }

    #[test]
    fn space_dash_and_camel_case_are_the_same() {
        let ix = folders();
        let want = ["demo\\web-rocket-tower", "mini\\mini-rocket-tower", "demo\\web-rocket-tower\\docs\\sources\\rocket-tower-gdd"];
        for q in ["rocket tower", "rocket-tower", "rockettower", "Rocket Tower"] {
            assert_eq!(ask(&ix, Kind::Folders, q)[..3], want, "{q}");
        }
    }

    #[test]
    fn names_with_a_parent_and_paths() {
        let ix = folders();
        assert_eq!(ask(&ix, Kind::Folders, "demo assets")[0], "demo\\web-rocket-tower\\assets");
        assert_eq!(ask(&ix, Kind::Folders, "ddd\\assets"), ["ddd\\rocketower\\assets"]);
        assert_eq!(ask(&ix, Kind::Folders, "C:\\mini\\src"), ["mini\\mini-rocket-tower\\src"]);
        assert_eq!(ask(&ix, Kind::Folders, "mini\\"), ["mini\\mini-rocket-tower", "mini\\mini-rocket-tower\\src"]);
    }

    #[test]
    fn letters_in_order_and_initials() {
        let ix = folders();
        assert_eq!(ask(&ix, Kind::Folders, "wrt"), ["demo\\web-rocket-tower"]);
        assert!(ask(&ix, Kind::Folders, "rocktower").contains(&"demo\\web-rocket-tower".to_string()));
        assert!(ask(&ix, Kind::Folders, "zzz").is_empty());
    }

    #[test]
    fn the_searched_folder_itself_does_not_match_everything() {
        let ix = index_of("C:\\Users\\me", &["src\\", "docs\\"]);
        let total = |q: &str| {
            let mut lists = Lists::default();
            lists.set_all(Arc::new(ix.clone()), &[], &[]);
            search(&lists, &Scope { kind: Kind::Folders, roots: true, only_here: false }, &Query::new(q)).total
        };
        assert_eq!((total("s"), total("user"), total("me"), total("me\\src"), total("C:\\Users\\me\\docs")), (2, 0, 1, 1, 1));
    }

    #[test]
    fn files_by_name_stem_and_extension() {
        let ix = index_of("C:\\", &["src\\main.rs", "src\\domain.rs", "src\\main_menu.ts", "docs\\main\\readme.md", "Báo cáo.docx", "cursors.txt"]);
        assert_eq!(ask(&ix, Kind::Files, "main"), ["src\\main.rs", "src\\main_menu.ts", "src\\domain.rs"]);
        assert_eq!(ask(&ix, Kind::Files, ".rs"), ["src\\main.rs", "src\\domain.rs"]);
        assert_eq!(ask(&ix, Kind::Files, "main .ts"), ["src\\main_menu.ts"]);
        assert_eq!(ask(&ix, Kind::Files, "main.rs")[0], "src\\main.rs");
        assert_eq!(ask(&ix, Kind::Files, "bao cao"), ["Báo cáo.docx"]);
        assert_eq!(ask(&ix, Kind::Files, "báo"), ["Báo cáo.docx"]);
    }

    #[test]
    fn often_used_wins_only_inside_its_group() {
        let ix = folders();
        let used = [("c:\\mini\\mini-rocket-tower".into(), 5), ("C:\\ddd\\rocketower\\assets".into(), 9), ("C:\\gone".into(), 1)];
        assert_eq!(ask_used(&ix, Kind::Folders, "rocket tower", &used)[0], "mini\\mini-rocket-tower");
        assert_eq!(ask_used(&ix, Kind::Folders, "rocketower", &used)[0], "rocketower");
        assert_eq!(ask_used(&ix, Kind::Folders, "", &used)[..2], ["ddd\\rocketower\\assets", "mini\\mini-rocket-tower"]);
    }

    /// Standing in `web`: its files, then the same names elsewhere.
    fn standing_in_web(own_list: bool) -> Lists {
        let web = ["src\\main.ts", "src\\remains.ts", "assets\\icons\\"];
        let mut paths = vec!["main.ts", "tool\\main.rs", "assets\\", "web\\old\\main.ts"];
        let inside: Vec<String> = web.iter().map(|p| format!("web\\{p}")).collect();
        paths.extend(inside.iter().map(String::as_str).filter(|_| !own_list));
        let (mut lists, here) = (Lists::default(), [PathBuf::from("c:\\WEB")]);
        lists.set_all(Arc::new(index_of("C:\\", &paths)), &here, &[]);
        lists.set_here(own_list.then(|| Arc::new(index_of("C:\\web", &web))), &[]);
        lists
    }

    #[test]
    fn the_current_folder_comes_first() {
        let same = standing_in_web(false);
        let files = ["web\\old\\main.ts", "web\\src\\main.ts", "web\\src\\remains.ts", "main.ts", "tool\\main.rs"];
        assert_eq!(answers(&same, Kind::Files, "main", false), files);
        assert_eq!(answers(&same, Kind::Files, "main", true), files[..3]);
        assert_eq!(answers(&same, Kind::Folders, "assets", false), ["web\\assets", "assets"]);
        assert_eq!(answers(&same, Kind::Folders, "web assets", false)[0], "web\\assets");
    }

    #[test]
    fn first_letters_beat_scattered_ones_in_the_current_folder() {
        let mut lists = Lists::default();
        let ix = index_of("C:\\", &["web\\west-carton\\", "a\\b\\c\\web-rocket-tower\\"]);
        lists.set_all(Arc::new(ix), &["C:\\web".into()], &[]);
        assert_eq!(answers(&lists, Kind::Folders, "wrt", false), ["a\\b\\c\\web-rocket-tower", "web\\west-carton"]);
    }

    #[test]
    fn its_own_list_replaces_that_part_of_the_big_one() {
        let two = standing_in_web(true);
        assert_eq!(answers(&two, Kind::Files, "main", false), ["web\\src\\main.ts", "web\\src\\remains.ts", "main.ts", "tool\\main.rs"]);
        assert_eq!(answers(&two, Kind::Folders, "web assets", false)[0], "web\\assets");
        assert_eq!(answers(&two, Kind::Folders, "web", false)[0], "web");
        assert_eq!(answers(&two, Kind::Folders, "", true), ["web\\assets", "web\\src", "web\\assets\\icons"]);
    }

    #[test]
    fn lights_up_what_matched() {
        let lit = |q: &str, n: &str| lit_in_name(&Query::new(q), n).into_iter().map(|i| n[i..].chars().next().unwrap()).collect::<String>();
        assert_eq!(lit("rocket tower", "web-Rocket-tower"), "Rockettower");
        assert_eq!(lit("wrt", "web-rocket-tower"), "wrt");
        assert_eq!(lit("main .ts", "main_menu.ts"), "maints");
        assert_eq!(lit("cao", "Báo cáo.docx"), "cáo");
    }
}
