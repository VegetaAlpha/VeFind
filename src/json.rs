//! Changes the settings file of another program and keeps everything else in it.

use std::path::Path;

use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::ser::{PrettyFormatter, Serializer};
use serde_json::{Map, Value};

pub type Settings = Map<String, Value>;

pub fn read(file: &Path) -> Result<Settings> {
    let text = if file.exists() { std::fs::read_to_string(file)? } else { String::new() };
    let text = text.trim_start_matches('\u{feff}');
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    serde_json::from_str(text).with_context(|| format!("left alone, it can't be read: {}", file.display()))
}

/// The file from before stays next to it, with `.bak-vefind` at the end.
pub fn write(file: &Path, settings: &Settings, indent: &str) -> Result<()> {
    // A link to a file in another folder has to stay a link.
    let file = &std::fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
    if file.exists() {
        std::fs::copy(file, file.with_extension("json.bak-vefind"))?;
    }
    let mut text = Vec::new();
    settings.serialize(&mut Serializer::with_formatter(&mut text, PrettyFormatter::with_indent(indent.as_bytes())))?;
    text.push(b'\n');
    let new = file.with_extension("json.new-vefind");
    std::fs::write(&new, text)?;
    std::fs::rename(&new, file).with_context(|| format!("can't write {}", file.display()))
}
