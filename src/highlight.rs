//! Syntax colours for the file preview.

use std::sync::OnceLock;

use ratatui::style::Color;
use syntect::easy::HighlightLines;
use syntect::highlighting::{Theme, ThemeSet};
use syntect::parsing::{SyntaxReference, SyntaxSet};

pub type Line = Vec<(Color, String)>;

struct Assets {
    syntaxes: SyntaxSet,
    theme: Theme,
}

fn assets() -> &'static Assets {
    static ASSETS: OnceLock<Assets> = OnceLock::new();
    ASSETS.get_or_init(|| {
        let mut themes = ThemeSet::load_defaults();
        let theme = themes.themes.remove("base16-ocean.dark").unwrap_or_default();
        Assets { syntaxes: SyntaxSet::load_defaults_newlines(), theme }
    })
}

fn syntax_for(set: &SyntaxSet, name: &str) -> Option<&'static str> {
    let ext = name.rsplit('.').next().unwrap_or("").to_lowercase();
    let near = match ext.as_str() {
        "ts" | "tsx" | "mts" | "cts" | "jsx" | "mjs" | "cjs" => "js",
        "scene" | "prefab" | "meta" | "anim" | "atlas" | "jsonc" => "json",
        "vue" | "svelte" => "html",
        "kt" | "kts" => "java",
        "shader" | "hlsl" | "glsl" | "effect" | "chunk" => "c",
        "csproj" | "xaml" | "props" => "xml",
        "zsh" | "fish" => "sh",
        _ => "",
    };
    (!near.is_empty() && set.find_syntax_by_extension(near).is_some()).then_some(near)
}

/// `None` when the language is unknown.
pub fn colour(name: &str, lines: &[String]) -> Option<Vec<Line>> {
    let a = assets();
    let ext = name.rsplit('.').next().unwrap_or("");
    let syntax: &SyntaxReference = a
        .syntaxes
        .find_syntax_by_extension(ext)
        .or_else(|| a.syntaxes.find_syntax_by_extension(name))
        .or_else(|| syntax_for(&a.syntaxes, name).and_then(|e| a.syntaxes.find_syntax_by_extension(e)))?;
    if syntax.name == "Plain Text" {
        return None;
    }
    let mut h = HighlightLines::new(syntax, &a.theme);
    let line = |l: &String| {
        let text = format!("{l}\n");
        let runs = h.highlight_line(&text, &a.syntaxes).ok()?;
        Some(runs.into_iter().map(|(s, t)| (Color::Rgb(s.foreground.r, s.foreground.g, s.foreground.b), t.trim_end_matches('\n').to_string())).filter(|r| !r.1.is_empty()).collect())
    };
    lines.iter().map(line).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_code_and_keeps_the_text() {
        let lines = vec!["const x = 1; // hi".to_string()];
        for name in ["a.rs", "a.ts", "a.cs"] {
            let v = colour(name, &lines).unwrap();
            assert_eq!(v[0].iter().map(|r| r.1.as_str()).collect::<String>(), lines[0], "{name}");
            assert!(v[0].len() > 1, "{name}");
        }
        assert!(colour("a.nothing", &lines).is_none());
    }
}
