//! Turns a name into the form it is searched in: lower case, no accents, no separators.
//! `Rocket-Tower` → `rockettower`, `Tài liệu` → `tailieu`.

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

/// Calls `out(byte, position in name, starts a word)` for every byte kept.
pub fn each_byte(name: &str, mut out: impl FnMut(u8, usize, bool)) {
    let mut word = true;
    let mut after_lower = false;
    for (at, c) in name.char_indices() {
        if c.is_ascii() {
            let b = c as u8;
            if !b.is_ascii_alphanumeric() {
                word = true;
                after_lower = false;
                continue;
            }
            let camel = b.is_ascii_uppercase() && after_lower;
            out(b.to_ascii_lowercase(), at, word || camel);
            word = false;
            after_lower = b.is_ascii_lowercase();
            continue;
        }
        for d in std::iter::once(c).nfd().filter(|d| !is_combining_mark(*d)) {
            let d = if matches!(d, 'đ' | 'Đ') { 'd' } else { d };
            let mut buf = [0u8; 4];
            for l in d.to_lowercase() {
                for b in l.encode_utf8(&mut buf).bytes() {
                    out(b, at, word);
                    word = false;
                }
            }
        }
        after_lower = c.is_lowercase();
    }
}

/// One bit per kind of byte: a name can only match a query whose bits it has.
pub fn bit(b: u8) -> u64 {
    match b {
        b'a'..=b'z' => 1 << (b - b'a'),
        b'0'..=b'9' => 1 << (26 + b - b'0'),
        _ => 1 << (36 + b % 28),
    }
}

pub struct Folded {
    pub mask: u64,
    pub starts: u64,
}

/// Appends the folded name to `flat`; `starts` marks which of its first 64 bytes start a word.
pub fn fold_into(name: &str, flat: &mut Vec<u8>) -> Folded {
    let from = flat.len();
    let mut f = Folded { mask: 0, starts: 0 };
    each_byte(name, |b, _, word| {
        let at = flat.len() - from;
        if word && at < 64 {
            f.starts |= 1 << at;
        }
        f.mask |= bit(b);
        flat.push(b);
    });
    f
}

pub fn fold(name: &str) -> Vec<u8> {
    let mut flat = Vec::new();
    fold_into(name, &mut flat);
    flat
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_case_accents_and_separators() {
        assert_eq!(fold("Rocket-Tower"), b"rockettower");
        assert_eq!(fold("Tài liệu Đỏ"), b"tailieudo");
        assert_eq!(fold("main.rs"), b"mainrs");
    }

    #[test]
    fn marks_word_starts() {
        let mut v = Vec::new();
        assert_eq!(fold_into("web-RocketTower", &mut v).starts, 1 | 1 << 3 | 1 << 9);
    }
}
