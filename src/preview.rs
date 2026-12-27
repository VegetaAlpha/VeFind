//! What the right side shows: the inside of a folder, or the first lines of a file.

use std::io::Read;
use std::path::Path;

use crate::highlight::{Line, colour};
use crate::ui::{BLUE, DIM, FG};

const MAX_BYTES: u64 = 256 * 1024;
const MAX_LINES: usize = 400;
const MAX_WIDTH: usize = 400;
const MAX_ENTRIES: usize = 500;

#[derive(Clone, Default)]
pub struct Preview {
    pub lines: Vec<Line>,
    pub info: String,
    pub is_code: bool,
}

pub fn size(n: u64) -> String {
    match n {
        0..1024 => format!("{n} B"),
        1024..1_048_576 => format!("{:.1} KB", n as f64 / 1024.0),
        1_048_576..1_073_741_824 => format!("{:.1} MB", n as f64 / 1_048_576.0),
        _ => format!("{:.1} GB", n as f64 / 1_073_741_824.0),
    }
}

fn note(text: &str) -> Vec<Line> {
    vec![vec![(DIM, text.to_string())]]
}

fn folder(path: &Path) -> Preview {
    let list = match std::fs::read_dir(path) {
        Ok(l) => l,
        Err(e) => return Preview { lines: note(&format!("Can't read this folder: {e}")), ..Default::default() },
    };
    let mut all: Vec<(bool, String)> = list.flatten().map(|e| (e.path().is_dir(), e.file_name().to_string_lossy().into_owned())).collect();
    all.sort_by_cached_key(|(dir, name)| (!dir, name.to_lowercase()));
    let dirs = all.iter().filter(|e| e.0).count();
    let count = |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
    let info = format!("{} · {}", count(dirs, "folder"), count(all.len() - dirs, "file"));
    let mut lines: Vec<Line> = all.iter().take(MAX_ENTRIES).map(|(dir, name)| vec![if *dir { (BLUE, format!("{name}\\")) } else { (FG, name.clone()) }]).collect();
    if all.is_empty() {
        lines = note("Empty folder");
    } else if all.len() > MAX_ENTRIES {
        lines.extend(note(&format!("… {} more", all.len() - MAX_ENTRIES)));
    }
    Preview { lines, info, is_code: false }
}

fn clean(line: &str) -> String {
    line.replace('\t', "    ").chars().filter(|c| !c.is_control()).take(MAX_WIDTH).collect()
}

fn decode(head: &[u8]) -> Option<String> {
    if let Some(wide) = head.strip_prefix(&[0xFF, 0xFE]) {
        return Some(String::from_utf16_lossy(&wide.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b)).collect::<Vec<_>>()));
    }
    (!head.iter().take(8192).any(|b| *b == 0)).then(|| String::from_utf8_lossy(head.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(head)).into_owned())
}

fn file(path: &Path) -> Preview {
    let mut head = Vec::new();
    let read = std::fs::File::open(path).and_then(|f| {
        let len = f.metadata()?.len();
        f.take(MAX_BYTES).read_to_end(&mut head)?;
        Ok(len)
    });
    let info = match read {
        Ok(n) => size(n),
        Err(e) => return Preview { lines: note(&format!("Can't read this file: {e}")), ..Default::default() },
    };
    let Some(text) = decode(&head) else {
        return Preview { lines: note("Not a text file"), info, is_code: false };
    };
    let lines: Vec<Line> = text.lines().take(MAX_LINES).map(|l| vec![(FG, clean(l))]).collect();
    if lines.is_empty() {
        return Preview { lines: note("Empty file"), info, is_code: false };
    }
    Preview { lines, info, is_code: true }
}

/// Calls `show` with the plain text at once, then again with colours.
pub fn make(path: &Path, mut show: impl FnMut(Preview)) {
    if path.is_dir() {
        return show(folder(path));
    }
    let p = file(path);
    show(p.clone());
    if p.is_code {
        let plain: Vec<String> = p.lines.iter().map(|l| l.iter().map(|r| r.1.as_str()).collect()).collect();
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if let Some(lines) = colour(&name, &plain) {
            show(Preview { lines, ..p });
        }
    }
}
