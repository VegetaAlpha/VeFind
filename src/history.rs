//! The commands that were typed in PowerShell, newest first. PSReadLine keeps them in one text file;
//! a line that ends with a backtick goes on in the next line.

use std::collections::HashSet;
use std::path::Path;

use crate::index::{NONE, Table};
use crate::search::{Found, Query, search_commands};

#[derive(Default)]
pub struct History {
    commands: Vec<String>,
    /// The same commands, each in one line.
    lines: Table,
}

fn one_line(command: &str) -> String {
    command.replace('\n', " ↵ ").replace('\t', "    ").chars().filter(|c| !c.is_control()).collect()
}

impl History {
    pub fn load(file: &Path) -> History {
        History::parse(&String::from_utf8_lossy(&std::fs::read(file).unwrap_or_default()))
    }

    pub fn parse(text: &str) -> History {
        let (mut all, mut command) = (vec![], String::new());
        for line in text.lines() {
            match line.strip_suffix('`') {
                Some(part) => command = command + part + "\n",
                None => all.push(std::mem::take(&mut command) + line),
            }
        }
        all.push(command);
        let mut seen = HashSet::new();
        let newest_first = all.iter().rev().map(|c| c.trim_end()).filter(|c| !c.is_empty() && seen.insert(*c));
        let mut history = History::default();
        for command in newest_first {
            history.commands.push(command.to_string());
            history.lines.push(&one_line(command), NONE);
        }
        history
    }

    pub fn command(&self, i: usize) -> &str {
        &self.commands[i]
    }

    pub fn line(&self, i: usize) -> &str {
        self.lines.name(i)
    }

    pub fn search(&self, query: &Query) -> Found {
        search_commands(&self.lines, query)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(h: &History, words: &str) -> Vec<String> {
        h.search(&Query::for_command(words)).hits.iter().map(|hit| h.command(hit.item.id() as usize).to_string()).collect()
    }

    #[test]
    fn reads_long_commands_and_shows_each_once() {
        let h = History::parse("git status\r\nforeach ($a in 1..3) {`\r\n  $a`\r\n}\r\n\r\ngit status \r\ncargo test\r\n");
        assert_eq!(found(&h, ""), ["cargo test", "git status", "foreach ($a in 1..3) {\n  $a\n}"]);
        assert_eq!(h.line(2), "foreach ($a in 1..3) { ↵   $a ↵ }");
        assert!(found(&History::parse(""), "x").is_empty());
    }

    #[test]
    fn newest_first_among_equally_good() {
        let h = History::parse("git push\ngit push origin main\nnpm run digits\ncd C:\\work\\git-tools\ngit push --force origin main\n");
        assert_eq!(found(&h, "git push"), ["git push", "git push --force origin main", "git push origin main"]);
        assert_eq!(found(&h, "main push"), ["git push --force origin main", "git push origin main"]);
        assert_eq!(found(&h, "git"), ["git push --force origin main", "cd C:\\work\\git-tools", "git push origin main", "git push", "npm run digits"]);
        assert_eq!(found(&h, "work\\git"), ["cd C:\\work\\git-tools"]);
    }
}
