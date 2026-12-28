//! Draws one frame.

use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::{App, Capture, Click, Elsewhere, Page, Place, What, title, where_label};
use crate::keys::{ACTIONS, Action, Before};
use crate::search::{Query, lit_in_name};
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
    let mut list = Rect { width: list_w, ..body };
    let mut preview = Rect { x: list_w, width: a.width - list_w, ..body };
    if !app.marks.is_empty() && body.height >= 7 {
        let height = (app.marks.len() as u16).min(body.height / 3) + 2;
        if with_preview {
            draw_marks(f, app, Rect { height, ..preview });
            preview.y += height;
            preview.height -= height;
        } else {
            list.height -= height;
            draw_marks(f, app, Rect { y: list.bottom(), height, ..list });
        }
    }
    draw_list(f, app, list);
    app.preview_area = Rect::default();
    if with_preview {
        draw_preview(f, app, preview);
    }
    draw_keybar(f, app, Rect { y: a.height - 1, height: 1, ..a });
    match app.page {
        Some(Page::Keys(_)) => draw_keys_page(f, app, a),
        Some(Page::Menu) => draw_menu(f, app, a),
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

/// The name was not in the chosen place, but it is here.
fn found_tab(text: String) -> Span<'static> {
    Span::styled(format!(" {text} "), bold(YELLOW))
}

fn draw_tabs(f: &mut Frame, app: &mut App, r: Rect) {
    fill(f, r, BAR_BG);
    let mut tabs = vec![(Action::Folders, "Folders", What::Folders), (Action::Files, "Files", What::Files), (Action::History, "History", What::Commands)];
    let places = app.places();
    let names: Vec<String> = places.iter().map(|p| app.place_name(p)).collect();
    let app_name = " vefind ";
    let search = "Search ";
    let place_key = app.cfg.label(Action::Place);
    let hidden = "Hidden";

    let width = usize::from(r.width);
    let places_w = names.iter().map(|n| n.len() + 2).sum::<usize>() + hidden.len() + 4;
    let width_of = |(a, name, _): &(Action, &str, What)| name.len() + app.cfg.label(*a).width() + 4;
    let mut tabs_w: usize = tabs.iter().map(width_of).sum();
    // The places are more useful than one more tab.
    if !app.has_history() || (!app.is_history() && tabs_w + places_w > width) {
        tabs_w -= tabs.pop().map_or(0, |t| width_of(&t));
    }
    let with_name = tabs_w + places_w + app_name.len() < width;
    let head_w = search.len() + place_key.width() + 1;
    let with_head = with_name && tabs_w + places_w + app_name.len() + 1 + head_w < width;

    let mut x = r.x;
    if with_name || tabs_w + places_w > width {
        x = put(f, x, r.y, r.width, vec![Span::styled(app_name, bold(INK).bg(BLUE))]) + 1;
    }
    for (action, name, what) in tabs {
        let on = app.what == what;
        let key = Span::styled(format!("{} ", app.cfg.label(action)), if on { st(INK).bg(GREEN) } else { st(BLUE) });
        x = button(f, app, x, r, vec![tab(name.into(), on), key], Click::Do(action)) + 1;
    }
    if app.is_history() {
        return;
    }
    let needed = places_w + if with_head { head_w } else { 0 };
    let Some(start) = r.right().checked_sub(needed as u16).filter(|s| *s + 1 >= x) else { return };
    x = start;
    if with_head {
        let head = vec![Span::styled(search, st(DIM)), Span::styled(place_key, st(BLUE))];
        x = button(f, app, x, r, head, Click::Do(Action::Place)) + 1;
    }
    for (i, name) in names.into_iter().enumerate() {
        let has_it = matches!(app.found_on, Some(Elsewhere::Drive(letter)) if name.starts_with(letter));
        let label = if has_it { found_tab(name) } else { tab(name, places[i] == app.place) };
        x = button(f, app, x, r, vec![label], Click::Place(i));
    }
    let label = if app.found_on == Some(Elsewhere::Hidden) { found_tab(hidden.into()) } else { tab(hidden.into(), app.show_all) };
    button(f, app, x + 1, r, vec![label], Click::Do(Action::ShowAll));
}

fn draw_input(f: &mut Frame, app: &mut App, r: Rect) {
    fill(f, r, INPUT_BG);
    let unit = match app.what {
        _ if app.inside.is_some() => "item",
        What::Folders => "folder",
        What::Files => "file",
        What::Commands => "command",
    };
    let mut info = format!("{} {unit}{}", thousands(app.found.total), if app.found.total == 1 { "" } else { "s" });
    if app.is_loading() || app.is_looking_elsewhere() {
        info += " · updating…";
    }
    if app.show_all && !app.is_history() {
        info = format!("hidden too · {info}");
    }
    let info_w = info.width() as u16 + 1;
    let room = r.width.saturating_sub(info_w + 10);
    let mut x = put(f, r.x + 1, r.y, 2, vec![Span::styled("❯ ", bold(GREEN))]);
    if app.place != Place::Everywhere && app.inside.is_none() && !app.is_history() {
        x = put(f, x, r.y, 12, vec![Span::styled(format!(" {} ", app.place_name(&app.place)), bold(INK).bg(BLUE))]) + 1;
    }
    let shown = fit_end(&app.input, usize::from(room));
    let end = if app.input.is_empty() {
        put(f, x, r.y, room, vec![Span::styled(if app.is_history() { "Type part of the command" } else { "Type part of the name" }, st(FAINT))]);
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

/// The letters that match are yellow; a name that is too long ends with `…`.
fn put_name(f: &mut Frame, r: Rect, query: &Query, name: &str, normal: Style, after: &'static str) {
    let lit = lit_in_name(query, name);
    let mut spans: Vec<Span> = name.char_indices().map(|(i, c)| Span::styled(c.to_string(), if lit.contains(&i) { bold(YELLOW) } else { normal })).collect();
    spans.push(Span::styled(after, normal));
    put(f, r.x, r.y, r.width, spans);
    if name.width() + after.len() > usize::from(r.width) && r.width > 0 {
        put(f, r.right() - 1, r.y, 1, vec![Span::styled("…", normal)]);
    }
}

fn draw_list(f: &mut Frame, app: &mut App, area: Rect) {
    let mut head = vec![Span::styled(format!(" {} ", title(app)), bold(GREEN))];
    let place = where_label(app);
    if !place.is_empty() {
        head.push(Span::styled(format!("{} ", fit_end(&place, usize::from(area.width).saturating_sub(title(app).len() + 8))), st(if app.found_on.is_some() { YELLOW } else { DIM })));
    }
    let n = app.found.hits.len();
    let foot = if n == 0 { String::new() } else { format!(" {}/{} ", app.sel + 1, thousands(app.found.total)) };
    let inner = panel(f, area, GREEN, head, foot);
    app.list_area = inner;
    let rows = usize::from(inner.height);
    if app.sel >= app.top + rows {
        app.top = app.sel + 1 - rows;
    }
    app.top = app.top.min(app.sel).min(n.saturating_sub(rows));

    if n == 0 {
        let text = if app.is_loading() { "Reading the disk…".into() } else { format!("Nothing found{}", app.also_searched()) };
        put(f, inner.x + 1, inner.y, inner.width, vec![Span::styled(text, st(DIM))]);
        if app.inside.is_none() && app.place != Place::Everywhere && !app.is_history() {
            let hint = vec![Span::styled(app.cfg.label(Action::Place), st(BLUE)), Span::styled(" look in the next place", st(FAINT))];
            put(f, inner.x + 1, inner.y + 1, inner.width, hint);
        }
        return;
    }
    let shown: Vec<_> = app.found.hits[app.top..].iter().take(rows).map(|h| h.item).collect();
    if app.is_history() {
        for (y, item) in (inner.y..).zip(shown) {
            let selected = usize::from(y - inner.y) + app.top == app.sel;
            if selected {
                fill(f, Rect { y, height: 1, ..inner }, SEL_BG);
            }
            let line = app.command_line(item);
            let room = Rect { x: inner.x + 1, y, width: inner.width.saturating_sub(2), height: 1 };
            put_name(f, room, &app.query, line, if selected { bold(BRIGHT) } else { st(FG) }, "");
        }
        return;
    }
    let widest = shown.iter().map(|i| app.lists().name(*i).width() + 1).max().unwrap_or(0);
    let name_w = if app.inside.is_some() { usize::from(inner.width) } else { widest.clamp(12, usize::from(inner.width) * 11 / 20) };
    let base = app.here.first().filter(|_| app.here.len() == 1).map(|h| h.to_string_lossy().trim_end_matches('\\').len());
    for (k, item) in shown.into_iter().enumerate() {
        let y = inner.y + k as u16;
        let selected = app.top + k == app.sel;
        if selected {
            fill(f, Rect { y, height: 1, ..inner }, SEL_BG);
        }
        let path = app.lists().path(item);
        let marked = app.marks.iter().any(|m| m.path == path);
        put(f, inner.x, y, 1, vec![if marked { Span::styled("●", st(YELLOW)) } else { Span::styled("○", st(BORDER)) }]);
        app.clicks.push((Rect { x: inner.x, y, width: 2, height: 1 }, Click::Mark(app.top + k)));
        let name = app.lists().name(item);
        let normal = if selected { bold(BRIGHT) } else if item.is_file() { st(FG) } else { st(BLUE) };
        let x = inner.x + 2;
        let room = (name_w as u16).min(inner.right().saturating_sub(x));
        put_name(f, Rect { x, y, width: room, height: 1 }, &app.query, name, normal, if item.is_file() { "" } else { "\\" });
        if app.inside.is_none() {
            let px = x + room + 2;
            let parent = path.rsplit_once('\\').filter(|p| !p.1.is_empty()).map_or("", |p| p.0);
            let is_here = app.lists().is_here(item);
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

/// The selected rows, also those of other searches.
fn draw_marks(f: &mut Frame, app: &mut App, area: Rect) {
    let n = app.marks.len();
    let rows = usize::from(area.height) - 2;
    let foot = if n > rows { format!(" {} more ", n - rows) } else { String::new() };
    let inner = panel(f, area, YELLOW, vec![Span::styled(format!(" Selected ({n}) "), bold(YELLOW))], foot);
    for (y, i) in (inner.y..).zip(n - rows.min(n)..n) {
        let path = fit_end(&sys::short(&app.marks[i].path), usize::from(inner.width).saturating_sub(3));
        put(f, inner.x, y, inner.width, vec![Span::styled("● ", st(YELLOW)), Span::styled(path, st(FG))]);
        app.clicks.push((Rect { y, height: 1, ..inner }, Click::Unmark(i)));
    }
}

/// The command as it was typed; long lines go on in the next row.
fn draw_command(f: &mut Frame, app: &mut App, area: Rect) {
    let inner = panel(f, area, BORDER, vec![Span::styled(" The whole command ", bold(FG))], String::new());
    let width = usize::from(inner.width).saturating_sub(2).max(1);
    let command = app.selected().unwrap_or_default().replace('\t', "    ");
    let mut rows: Vec<String> = vec![];
    for line in command.lines() {
        let mut row = String::new();
        for c in line.chars().filter(|c| !c.is_control()) {
            if row.width() + c.width().unwrap_or(0) > width {
                rows.push(std::mem::take(&mut row));
            }
            row.push(c);
        }
        rows.push(row);
    }
    app.preview_top = app.preview_top.min(rows.len().saturating_sub(usize::from(inner.height)));
    for (y, row) in (inner.y..inner.bottom()).zip(rows.into_iter().skip(app.preview_top)) {
        put(f, inner.x + 1, y, inner.width - 1, vec![Span::styled(row, st(FG))]);
    }
    app.preview_area = inner;
}

fn draw_preview(f: &mut Frame, app: &mut App, area: Rect) {
    if app.is_history() {
        return draw_command(f, app, area);
    }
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

/// What `Action::OpenOther` does with the picked rows.
fn other_way(app: &App) -> String {
    let program = std::path::Path::new(&app.cfg.editor).file_stem().unwrap_or_default().to_string_lossy();
    let editor = if program == "code" { "VS Code" } else { &program };
    let picked = app.picked();
    match (picked.iter().any(|m| m.is_file), picked.iter().any(|m| !m.is_file)) {
        (true, true) => format!("{editor} / Explorer"),
        (true, false) => "show in Explorer".into(),
        _ => editor.into(),
    }
}

fn draw_keybar(f: &mut Frame, app: &mut App, r: Rect) {
    fill(f, r, BAR_BG);
    if !app.toast.is_empty() {
        put(f, r.x + 1, r.y, r.width - 1, vec![Span::styled(app.toast.clone(), bold(YELLOW))]);
        return;
    }
    let other = other_way(app);
    let selected = app.marks.len();
    let enter = if app.goes_there() { "go there" } else if selected > 1 { "insert paths" } else { "insert path" };
    let open = [(Action::Open, "open"), (Action::OpenOther, other.as_str())];
    let mut hints = vec![];
    if app.is_history() {
        if app.selected_item().is_some() {
            hints.extend([(Action::Accept, "put it on the command line"), (Action::Copy, "copy")]);
        }
        hints.extend([(Action::ClearQuery, "clear"), (Action::Quit, "close")]);
    } else if selected > 0 {
        hints.extend([(Action::Accept, enter), (Action::Quit, "unselect")]);
        hints.extend(open);
        hints.extend([(Action::Copy, "copy"), (Action::Mark, "select")]);
    } else if let Some(item) = app.selected_item() {
        hints.push((Action::Accept, enter));
        hints.extend(open);
        hints.extend([(Action::Mark, "select"), (Action::Copy, "copy")]);
        if !item.is_file() {
            hints.push((Action::Into, "look inside"));
        }
        hints.extend([(Action::Back, "up"), (Action::Place, "next place")]);
    } else {
        hints.extend([(Action::Place, "next place"), (Action::ClearQuery, "clear"), (Action::Quit, "close")]);
    }
    if app.inside.is_some() {
        hints.insert(0, (if app.what == What::Files { Action::Files } else { Action::Folders }, "back to the list"));
    }
    let keys = format!("{} more", app.cfg.label(Action::Menu));
    let end = r.right().saturating_sub(keys.width() as u16 + 1);
    put(f, end, r.y, r.width, vec![Span::styled(keys, bold(YELLOW))]);
    app.clicks.push((Rect { x: end, y: r.y, width: r.right() - end, height: 1 }, Click::Do(Action::Menu)));
    let mut x = r.x + 1;
    if selected > 0 {
        x = put(f, x, r.y, r.width - 1, vec![Span::styled(format!("{selected} selected"), bold(YELLOW))]) + 3;
    }
    for (a, text) in hints {
        let key = app.cfg.label(a);
        if key.is_empty() {
            continue;
        }
        let w = (key.width() + 1 + text.width()) as u16;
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
