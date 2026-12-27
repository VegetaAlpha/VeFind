//! Which names a scan leaves out: hidden ones and those in `.gitignore` / `.ignore` / `.fdignore`,
//! with the same rules as `fd`.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use ignore::Match;
use ignore::gitignore::{Gitignore, GitignoreBuilder};

use crate::sys;

const FD: usize = 0;
const PLAIN: usize = 1;
const GIT: usize = 2;
const EXCLUDE: usize = 3;
const FILES: [(&str, usize); 3] = [(".fdignore", FD), (".ignore", PLAIN), (".gitignore", GIT)];

pub struct Rules {
    parent: Option<Arc<Rules>>,
    sets: [Option<Gitignore>; 4],
    git_root: bool,
    in_git: bool,
    global: Arc<Gitignore>,
}

fn read_rules(root: &Path, file: &Path) -> Option<Gitignore> {
    let mut b = GitignoreBuilder::new(root);
    b.add(file);
    b.build().ok()
}

/// Marks of a folder: which of these files it holds, `.git` too.
pub const MARKS: u8 = 0b1111_0000;

fn named() -> impl Iterator<Item = (&'static str, u8)> {
    FILES.iter().map(|f| f.0).chain([".git"]).zip([16, 32, 64, 128])
}

/// The mark for a name, 0 for a name that is no rule.
pub fn mark_of(name: &str) -> u8 {
    if name.starts_with('.') { named().find(|n| n.0 == name).map_or(0, |n| n.1) } else { 0 }
}

pub fn names_of(marks: u8) -> impl Iterator<Item = &'static str> {
    named().filter(move |n| marks & n.1 != 0).map(|n| n.0)
}

/// Was one of the rule files written after `since`? `.git` itself changes all the time and does not count.
pub fn changed_since(dir: &Path, marks: u8, since: Duration) -> bool {
    names_of(marks).filter(|n| *n != ".git").any(|n| sys::written(&dir.join(n)).is_none_or(|t| t > since))
}

impl Rules {
    fn top() -> Arc<Rules> {
        let global = Arc::new(GitignoreBuilder::new("").build_global().0);
        Arc::new(Rules { parent: None, sets: Default::default(), git_root: false, in_git: false, global })
    }

    /// The rules that already apply inside `dir` because of the folders above it.
    pub fn above(dir: &Path) -> Arc<Rules> {
        let mut up: Vec<&Path> = dir.ancestors().skip(1).collect();
        up.reverse();
        up.into_iter().fold(Rules::top(), |r, d| {
            Rules::enter(&r, d, named().map(|n| n.0).filter(|n| d.join(n).exists()))
        })
    }

    /// The rules inside `dir`, given the names it holds.
    pub fn enter<'a>(self: &Arc<Rules>, dir: &Path, names: impl Iterator<Item = &'a str>) -> Arc<Rules> {
        let mut sets: [Option<Gitignore>; 4] = Default::default();
        let mut git_root = false;
        for n in names.filter(|n| n.starts_with('.')) {
            if n == ".git" {
                git_root = true;
                let exclude = dir.join(".git\\info\\exclude");
                if exclude.is_file() {
                    sets[EXCLUDE] = read_rules(dir, &exclude);
                }
            } else if let Some((_, kind)) = FILES.iter().find(|f| f.0 == n) {
                sets[*kind] = read_rules(dir, &dir.join(n));
            }
        }
        if !git_root && sets.iter().all(Option::is_none) {
            return self.clone();
        }
        Arc::new(Rules { parent: Some(self.clone()), sets, git_root, in_git: git_root || self.in_git, global: self.global.clone() })
    }

    pub fn leaves_out(&self, path: &Path, is_dir: bool, hidden: bool) -> bool {
        match self.decide(path, is_dir) {
            Some(out) => out,
            None => hidden,
        }
    }

    fn decide(&self, path: &Path, is_dir: bool) -> Option<bool> {
        for kind in [FD, PLAIN, GIT, EXCLUDE] {
            let from_git = kind == GIT || kind == EXCLUDE;
            if from_git && !self.in_git {
                continue;
            }
            let mut at = Some(self);
            while let Some(r) = at {
                if let Some(answer) = r.sets[kind].as_ref().and_then(|s| verdict(s.matched(path, is_dir))) {
                    return Some(answer);
                }
                if from_git && r.git_root {
                    break;
                }
                at = r.parent.as_deref();
            }
        }
        if self.in_git { verdict(self.global.matched(path, is_dir)) } else { None }
    }
}

fn verdict<T>(m: Match<T>) -> Option<bool> {
    match m {
        Match::None => None,
        Match::Ignore(_) => Some(true),
        Match::Whitelist(_) => Some(false),
    }
}
