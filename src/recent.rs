//! Remembers what was picked, so it comes first next time.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::sys;

const KEEP: usize = 300;

struct Pick {
    count: u32,
    last: u64,
    path: String,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn read() -> Vec<Pick> {
    let text = std::fs::read_to_string(sys::config_dir().join("recent.txt")).unwrap_or_default();
    text.lines()
        .filter_map(|l| {
            let mut f = l.splitn(3, '\t');
            Some(Pick { count: f.next()?.parse().ok()?, last: f.next()?.parse().ok()?, path: f.next()?.to_string() })
        })
        .collect()
}

fn score(p: &Pick, now: u64) -> u16 {
    const HOUR: u64 = 3600;
    let weight = match now.saturating_sub(p.last) {
        age if age < HOUR => 16,
        age if age < 24 * HOUR => 8,
        age if age < 7 * 24 * HOUR => 2,
        _ => 1,
    };
    (p.count.min(1000) * weight) as u16
}

/// Picked paths with a score: often and lately = high.
pub fn scores() -> Vec<(String, u16)> {
    let now = now();
    read().into_iter().map(|p| (score(&p, now), p)).map(|(s, p)| (p.path, s)).collect()
}

pub fn remember(paths: &[String]) {
    let (mut all, now) = (read(), now());
    for path in paths {
        match all.iter_mut().find(|p| p.path.eq_ignore_ascii_case(path)) {
            Some(p) => {
                p.count += 1;
                p.last = now;
            }
            None => all.push(Pick { count: 1, last: now, path: path.clone() }),
        }
    }
    all.sort_by_key(|p| std::cmp::Reverse((score(p, now), p.last)));
    all.truncate(KEEP);
    let text: String = all.iter().map(|p| format!("{}\t{}\t{}\n", p.count, p.last, p.path)).collect();
    let _ = std::fs::create_dir_all(sys::config_dir());
    let _ = std::fs::write(sys::config_dir().join("recent.txt"), text);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lately_beats_long_ago() {
        let now = 100 * 24 * 3600;
        let pick = |count, last| Pick { count, last, path: String::new() };
        assert!(score(&pick(2, now - 60), now) > score(&pick(10, 0), now));
        assert!(score(&pick(9, now - 60), now) > score(&pick(2, now - 60), now));
    }
}
