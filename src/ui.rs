//! Draws one frame.

use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::{App, Capture, Click, Page, title, where_label};
use crate::keys::{ACTIONS, Action, Before};
use crate::search::lit_in_name;
use crate::sys;

const BORDER: Color = Color::Rgb(0x5f, 0x66, 0x73);
const GREEN: Color = Color::Rgb(0x7e, 0xc6, 0x99);
pub const DIM: Color = Color::Rgb(0x8f, 0x95, 0xa1);
const FAINT: Color = Color::Rgb(0x6e, 0x74, 0x80);
pub const FG: Color = Color::Rgb(0xd4, 0xd7, 0xdd);
const INK: Color = Color::Rgb(0x12, 0x13, 0x16);
const BRIGHT: Color = Color::Rgb(0xf2, 0xf4, 0xf8);
pub const BLUE: Color = Color::Rgb(0x61, 0xaf, 0xef);
const YELLOW: Color = Color::Rgb(0xe5, 0xc0, 0x7b);
const BAR_BG: Color = Color::Rgb(0x22, 0x24, 0x2a);
const POP_BG: Color = Color::Rgb(0x20, 0x22, 0x27);
const INPUT_BG: Color = Color::Rgb(0x2a, 0x2d, 0x34);
const SEL_BG: Color = Color::Rgb(0x2f, 0x41, 0x70);

fn st(c: Color) -> Style {
    Style::new().fg(c)
}

fn bold(c: Color) -> Style {
    st(c).add_modifier(Modifier::BOLD)
}

fn put(f: &mut Frame, x: u16, y: u16, room: u16, spans: Vec<Span>) -> u16 {
    f.buffer_mut().set_line(x, y, &Line::from(spans), room).0
}

fn fill(f: &mut Frame, r: Rect, bg: Color) {
    f.buffer_mut().set_style(r, Style::new().bg(bg));
}

fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Keeps the end of a path: `…\web-projects`.
fn fit_end(s: &str, room: usize) -> String {
    if s.width() <= room {
        return s.to_string();
    }
    let mut w = 1;
    let kept: Vec<char> = s.chars().rev().take_while(|c| {
        w += c.width().unwrap_or(0);
        w <= room
    }).collect();
    std::iter::once('…').chain(kept.into_iter().rev()).collect()
}

fn panel(f: &mut Frame, area: Rect, border: Color, title: Vec<Span<'static>>, footer: String) -> Rect {
    let block = Block::bordered().border_type(BorderType::Rounded).border_style(st(border)).title(Line::from(title)).title_bottom(Line::from(Span::styled(footer, st(DIM))).right_aligned());
    let inner = block.inner(area);
    f.render_widget(block, area);
    inner
}

pub fn draw(f: &mut Frame, app: &mut App) {
    app.clicks.clear();
    let a = f.area();
    if a.height < 6 || a.width < 30 {
        put(f, 0, 0, a.width, vec![Span::styled("Make the window bigger", st(YELLOW))]);
        return;
    }
    draw_tabs(f, app, Rect { height: 1, ..a });
    draw_input(f, app, Rect { y: 1, height: 1, ..a });
    let body = Rect { y: 2, height: a.height - 3, ..a };
    let with_preview = app.show_preview && a.width >= 80;
    let list_w = if with_preview { a.width * 11 / 20 } else { a.width };
    draw_list(f, app, Rect { width: list_w, ..body });
    app.preview_area = Rect::default();
    if with_preview {
        draw_preview(f, app, Rect { x: list_w, width: a.width - list_w, ..body });
    }
    draw_keybar(f, app, Rect { y: a.height - 1, height: 1, ..a });
    match app.page {
        Some(Page::Keys(_)) => draw_keys_page(f, app, a),
        Some(Page::Menu) => draw_menu(f, app, a),
        Some(Page::Places(sel)) => draw_places(f, app, a, sel),
        None => {}
    }
}

/// Draws `spans` at `x`, makes them clickable, and gives where they end.
fn button(f: &mut Frame, app: &mut App, x: u16, r: Rect, spans: Vec<Span>, click: Click) -> u16 {
    let end = if x < r.right() { put(f, x, r.y, r.right() - x, spans) } else { x };
    app.clicks.push((Rect { x, y: r.y, width: end - x, height: 1 }, click));
    end
}

fn tab(text: String, on: bool) -> Span<'static> {
    Span::styled(format!(" {text} "), if on { bold(INK).bg(GREEN) } else { st(FG) })
}

/// `C:` for a drive, else a short name.
fn place_name(app: &App, row: usize) -> String {
    match row {
        0 => "everywhere".into(),
        1 => ".\\ only here".into(),
        _ => format!("{}:", app.drives[row - 2].letter),
    }
}

fn draw_tabs(f: &mut Frame, app: &mut App, r: Rect) {
    fill(f, r, BAR_BG);
    let mut x = put(f, r.x, r.y, r.width, vec![Span::styled(" vefind ", bold(INK).bg(BLUE))]) + 1;
    for (action, name, on) in [(Action::Folders, "Folders", !app.files), (Action::Files, "Files", app.files)] {
        let key = Span::styled(format!("{} ", app.cfg.label(action)), if on { st(INK).bg(GREEN) } else { st(BLUE) });
        x = button(f, app, x, r, vec![tab(name.into(), on), key], Click::Do(action)) + 1;
    }
    let head = vec![Span::styled("Search ", st(DIM)), Span::styled(app.cfg.label(Action::Place), st(BLUE))];
    let names: Vec<String> = (0..app.places()).map(|row| place_name(app, row)).collect();
    let width = head.iter().map(|s| s.width()).sum::<usize>() + names.iter().map(|n| n.len() + 2).sum::<usize>() + 2;
    let Some(start) = r.right().checked_sub(width as u16).filter(|s| *s > x) else { return };
    x = button(f, app, start, r, head, Click::Do(Action::Place)) + 1;
    for (row, name) in names.into_iter().enumerate() {
        let on = app.place_of(row) == app.place;
        x = button(f, app, x, r, vec![tab(name, on)], Click::Place(row));
    }
}

fn draw_input(f: &mut Frame, app: &mut App, r: Rect) {
    fill(f, r, INPUT_BG);
    let unit = if app.inside.is_some() { "item" } else if app.files { "file" } else { "folder" };
    let mut info = format!("{} {unit}{}", thousands(app.found.total), if app.found.total == 1 { "" } else { "s" });
    if app.is_loading() {
        info += " · updating…";
    }
    if app.show_all {
        info = format!("hidden too · {info}");
    }
    let info_w = info.width() as u16 + 1;
    let room = r.width.saturating_sub(info_w + 10);
    let mut x = put(f, r.x + 1, r.y, 2, vec![Span::styled("❯ ", bold(GREEN))]);
    let row = (1..app.places()).find(|row| app.place_of(*row) == app.place).filter(|_| app.inside.is_none());
    if let Some(row) = row {
        let name = if row == 1 { ".\\".into() } else { place_name(app, row) };
        x = put(f, x, r.y, 4, vec![Span::styled(format!(" {name} "), bold(INK).bg(BLUE))]) + 1;
    }
    let shown = fit_end(&app.input, usize::from(room));
    let end = if app.input.is_empty() {
        let other = app.drives.iter().find(|d| !app.here.iter().any(|h| h.starts_with(&d.path)));
        let hint = other.filter(|_| row.is_none()).map_or(String::new(), |d| format!("   .\\ only here   {}: only drive {}", d.letter.to_ascii_lowercase(), d.letter));
        put(f, x, r.y, room, vec![Span::styled(format!("Type part of the name{hint}"), st(FAINT))]);
        x
    } else {
        put(f, x, r.y, room, vec![Span::styled(shown, bold(BRIGHT))])
    };
    if r.width > info_w + 30 {
        put(f, r.right() - info_w, r.y, info_w, vec![Span::styled(info, st(if app.is_loading() { YELLOW } else { DIM }))]);
    }
    if app.page.is_none() {
        f.set_cursor_position(Position::new(end.min(r.right() - 1), r.y));
    }
}

fn draw_list(f: &mut Frame, app: &mut App, area: Rect) {
    let mut head = vec![Span::styled(format!(" {} ", title(app)), bold(GREEN))];
    let place = where_label(app);
    if !place.is_empty() {
        head.push(Span::styled(format!("{} ", fit_end(&place, usize::from(area.width).saturating_sub(title(app).len() + 8))), st(DIM)));
    }
    let n = app.found.hits.len();
    let mut foot = if n == 0 { String::new() } else { format!(" {}/{} ", app.sel + 1, thousands(app.found.total)) };
    if !app.marks.is_empty() {
        foot = format!(" {} selected ·{foot}", app.marks.len());
    }
    let inner = panel(f, area, GREEN, head, foot);
    app.list_area = inner;
    let rows = usize::from(inner.height);
    if app.sel >= app.top + rows {
        app.top = app.sel + 1 - rows;
    }
    app.top = app.top.min(app.sel).min(n.saturating_sub(rows));

    if n == 0 {
        let text = if app.is_loading() { "Reading the disk…" } else { "Nothing found" };
        put(f, inner.x + 1, inner.y, inner.width, vec![Span::styled(text, st(DIM))]);
        return;
    }
    let shown: Vec<_> = app.found.hits[app.top..].iter().take(rows).map(|h| h.item).collect();
    let widest = shown.iter().map(|i| app.lists.name(*i).width() + 1).max().unwrap_or(0);
    let name_w = if app.inside.is_some() { usize::from(inner.width) } else { widest.clamp(12, usize::from(inner.width) * 11 / 20) };
    let base = app.here.first().filter(|_| app.here.len() == 1).map(|h| h.to_string_lossy().trim_end_matches('\\').len());
    for (k, item) in shown.into_iter().enumerate() {
        let y = inner.y + k as u16;
        let selected = app.top + k == app.sel;
        if selected {
            fill(f, Rect { y, height: 1, ..inner }, SEL_BG);
        }
        let path = app.lists.path(item);
        let marked = app.marks.contains(&path);
        put(f, inner.x, y, 1, vec![Span::styled(if marked { "●" } else { " " }, st(YELLOW))]);
        let name = app.lists.name(item);
        let lit = lit_in_name(&app.query, name);
        let normal = if selected { bold(BRIGHT) } else if item.is_file() { st(FG) } else { st(BLUE) };
        let mut spans: Vec<Span> = name.char_indices().map(|(i, c)| Span::styled(c.to_string(), if lit.contains(&i) { bold(YELLOW) } else { normal })).collect();
        if !item.is_file() {
            spans.push(Span::styled("\\", normal));
        }
        let x = inner.x + 2;
        let room = (name_w as u16).min(inner.right().saturating_sub(x));
        put(f, x, y, room, spans);
        if name.width() + 1 > usize::from(room) && room > 0 {
            put(f, x + room - 1, y, 1, vec![Span::styled("…", normal)]);
        }
        if app.inside.is_none() {
            let px = x + room + 2;
            let parent = path.rsplit_once('\\').filter(|p| !p.1.is_empty()).map_or("", |p| p.0);
            let is_here = app.lists.is_here(item);
            let parent = match base {
                Some(b) if is_here => format!(".{}", parent.get(b..).unwrap_or_default()),
                _ if parent.ends_with(':') => format!("{parent}\\"),
                _ => sys::short(parent),
            };
            let room = inner.right().saturating_sub(px + 1);
            put(f, px, y, room, vec![Span::styled(fit_end(&parent, usize::from(room)), st(if selected { FG } else if is_here { GREEN } else { DIM }))]);
        }
    }
}

fn draw_preview(f: &mut Frame, app: &mut App, area: Rect) {
    let ready = app.preview.as_ref().filter(|(p, _)| app.selected().as_ref() == Some(p));
    let Some((path, p)) = ready else {
        app.preview_area = panel(f, area, BORDER, vec![], String::new());
        return;
    };
    let head = vec![Span::styled(format!(" {} ", fit_end(&sys::short(path), usize::from(area.width).saturating_sub(6))), bold(FG))];
    let foot = if p.info.is_empty() { String::new() } else { format!(" {} ", p.info) };
    let inner = panel(f, area, BORDER, head, foot);
    let digits = if p.is_code { p.lines.len().to_string().len() } else { 0 };
    for (k, line) in p.lines.iter().enumerate().skip(app.preview_top).take(usize::from(inner.height)) {
        let y = inner.y + (k - app.preview_top) as u16;
        let mut spans = vec![Span::raw(" ")];
        if p.is_code {
            spans.push(Span::styled(format!("{:>digits$} ", k + 1), st(FAINT)));
        }
        spans.extend(line.iter().map(|(c, t)| Span::styled(t.as_str(), st(*c))));
        f.buffer_mut().set_line(inner.x, y, &Line::from(spans), inner.width);
    }
    app.preview_area = inner;
}

fn draw_keybar(f: &mut Frame, app: &mut App, r: Rect) {
    fill(f, r, BAR_BG);
    if !app.toast.is_empty() {
        put(f, r.x + 1, r.y, r.width - 1, vec![Span::styled(app.toast.clone(), bold(YELLOW))]);
        return;
    }
    let file = app.selected_item().is_some_and(|i| i.is_file());
    let mut hints = vec![(Action::Accept, if file { "insert path" } else { "go there" }), (Action::Open, "open")];
    if !file {
        hints.push((Action::Into, "look inside"));
    }
    hints.extend([(Action::Back, "up"), (Action::Mark, "select more"), (Action::Place, "where")]);
    if app.inside.is_some() {
        hints.insert(0, (Action::Start, "back to the list"));
    }
    let keys = format!("{} more", app.cfg.label(Action::Menu));
    let end = r.right().saturating_sub(keys.width() as u16 + 1);
    put(f, end, r.y, r.width, vec![Span::styled(keys, bold(YELLOW))]);
    app.clicks.push((Rect { x: end, y: r.y, width: r.right() - end, height: 1 }, Click::Do(Action::Menu)));
    let mut x = r.x + 1;
    for (a, text) in hints {
        let key = app.cfg.label(a);
        let w = (key.width() + 1 + text.len()) as u16;
        if x + w + 2 > end {
            break;
        }
        put(f, x, r.y, w, vec![Span::styled(key, bold(BLUE)), Span::styled(format!(" {text}"), st(DIM))]);
        app.clicks.push((Rect { x, y: r.y, width: w, height: 1 }, Click::Do(a)));
        x += w + 3;
    }
}

/// An empty window over the list.
fn window(f: &mut Frame, area: Rect, title: &str, footer: String) -> Rect {
    f.render_widget(Clear, area);
    fill(f, area, POP_BG);
    panel(f, area, GREEN, vec![Span::styled(format!(" {title} "), bold(GREEN))], footer)
}

fn draw_menu(f: &mut Frame, app: &mut App, screen: Rect) {
    let rows: Vec<_> = ACTIONS.iter().filter_map(|a| Some((a.0, app.cfg.key(a.0).filter(|c| c.before == Before::Menu)?.label(), a.3))).collect();
    let h = (rows.len() as u16 + 2).min(screen.height - 2);
    let w = 50.min(screen.width);
    let inner = window(f, Rect { x: screen.width - w, y: screen.height - 1 - h, width: w, height: h }, "More: press a letter", " Esc close ".into());
    app.clicks.clear();
    for (k, (action, key, what)) in rows.into_iter().take(usize::from(inner.height)).enumerate() {
        let r = Rect { y: inner.y + k as u16, height: 1, ..inner };
        put(f, r.x + 2, r.y, 4, vec![Span::styled(key, bold(BLUE))]);
        put(f, r.x + 6, r.y, r.width.saturating_sub(7), vec![Span::styled(what, st(FG))]);
        app.clicks.push((r, Click::Do(action)));
    }
}

fn draw_places(f: &mut Frame, app: &mut App, screen: Rect, sel: usize) {
    let folders = |v: &[std::path::PathBuf]| v.iter().map(|p| sys::short(&p.to_string_lossy())).collect::<Vec<_>>().join(" + ");
    let mut rows = vec![(app.cfg.label(Action::Place), "Everywhere, here first".to_string()), (".".into(), format!("Only here: {}", fit_end(&folders(&app.here), 32)))];
    rows.extend(app.drives.iter().map(|d| (d.letter.to_string(), format!("Drive {}:  {}", d.letter, d.what))));
    let h = (rows.len() as u16 + 2).min(screen.height - 2);
    let w = 56.min(screen.width);
    let inner = window(f, Rect { x: screen.width - w, y: 1, width: w, height: h }, "Search where?", " press the key, or ↑ ↓ Enter ".into());
    app.clicks.clear();
    for (row, (key, what)) in rows.into_iter().take(usize::from(inner.height)).enumerate() {
        let r = Rect { y: inner.y + row as u16, height: 1, ..inner };
        if row == sel {
            fill(f, r, SEL_BG);
        }
        put(f, r.x + 2, r.y, 8, vec![Span::styled(key, bold(BLUE))]);
        put(f, r.x + 11, r.y, r.width.saturating_sub(12), vec![Span::styled(what, st(FG))]);
        app.clicks.push((r, Click::Place(row)));
    }
}

fn draw_keys_page(f: &mut Frame, app: &mut App, screen: Rect) {
    let Some(Page::Keys(page)) = &app.page else { return };
    let w = screen.width.saturating_sub(4).min(84);
    let h = (ACTIONS.len() as u16 + 4).min(screen.height - 2);
    let area = Rect { x: (screen.width - w) / 2, y: (screen.height - h) / 2, width: w, height: h };
    let inner = window(f, area, "Keys", format!(" {} ", crate::config::file().display()));
    let rows = usize::from(inner.height - 2);
    let top = (page.sel + 1).saturating_sub(rows);
    let mut clicks = vec![];
    for (k, (a, _, default, what)) in ACTIONS.iter().enumerate().skip(top).take(rows) {
        let y = inner.y + (k - top) as u16;
        let selected = k == page.sel;
        if selected {
            fill(f, Rect { y, height: 1, ..inner }, SEL_BG);
        }
        let menu = app.cfg.label(Action::Menu);
        let key = match page.capture {
            Capture::Waiting if selected => "press a key…".to_string(),
            Capture::After(before) if selected => format!("{}, then…", if before == Before::Menu { &menu } else { "Esc" }),
            _ if app.cfg.key(*a).is_none() => "no key".to_string(),
            _ => app.cfg.label(*a),
        };
        let changed = app.cfg.key(*a).map(|c| c.config()).unwrap_or_default() != *default;
        let main = matches!(a, Action::Files | Action::Folders | Action::Place | Action::Menu);
        put(f, inner.x + 2, y, 14, vec![Span::styled(key, bold(if changed { YELLOW } else { BLUE }))]);
        put(f, inner.x + 17, y, inner.width.saturating_sub(18), vec![Span::styled(*what, if main { bold(FG) } else { st(FG) })]);
        clicks.push((Rect { y, height: 1, ..inner }, Click::KeyRow(k)));
    }
    let help = match page.capture {
        Capture::No if !app.toast.is_empty() => app.toast.clone(),
        Capture::No => "Enter change · Del back to default · Esc close".into(),
        _ => format!("Press the new key; {} then a letter also works · Esc Esc cancel", app.cfg.label(Action::Menu)),
    };
    put(f, inner.x + 2, inner.bottom() - 1, inner.width - 3, vec![Span::styled(help, st(if app.toast.is_empty() { DIM } else { YELLOW }))]);
    app.clicks = clicks;
}
