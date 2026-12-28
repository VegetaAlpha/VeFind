//! vefind: a fast file and folder finder in the terminal.

mod app;
mod claude;
mod column;
mod command_list;
mod config;
mod fold;
mod highlight;
mod history;
mod index;
mod json;
mod keys;
mod lists;
mod preview;
mod recent;
mod rules;
mod scan;
mod search;
mod session;
mod shell;
mod sys;
mod terminal;
mod ui;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use ratatui::backend::{CrosstermBackend, TestBackend};

use app::{App, Outcome, Target};
use claude::Connected;
use command_list::Picked;
use config::Config;
use history::History;
use index::{Index, Item};
use keys::LAUNCH;
use search::{Kind, Lists, Query, Scope, search};

const HELP: &str = "\
vefind: find files and folders fast

  vefind folders           find a folder (this is what `vefind` alone does)
  vefind files             find a file
  vefind history [WORDS]   find a command that was typed in PowerShell
  vefind claude FILE       find a folder or file and add @path to FILE; Claude Code starts this with Ctrl+G
  vefind find WHAT WORDS   print the best matches, without the screen
  vefind list WHAT         print everything it knows, one path per line
  vefind read [DRIVE]      bring the saved list up to date; vefind starts this itself
  vefind setup [SCRIPT]    write the PowerShell and AutoHotkey files, connect Claude Code
  vefind bench [WORDS]     measure how fast it is on this computer

  --insert                 always give the path back, never go to the folder
  --claude                 copy @path instead, for the pane in Claude / Codex
  --pane AUTOHOTKEY        with setup: also the pane below Claude / Codex, with SCRIPT or the one of vefind
  --history FILE           where PowerShell keeps the commands
  --cwd FOLDER             use this folder as \"here\"
  --only-here              nothing outside that folder
  --all                    with read, list, bench: also hidden and git-ignored names
  --again                  with read: every folder, also those that did not change
  --snapshot WxH           draw one frame as text (for tests)
  --keys TEXT              with --snapshot: press these first, e.g. \"rocket<down>\"";

#[derive(Default)]
struct Args {
    words: Vec<String>,
    insert: bool,
    claude: bool,
    all: bool,
    again: bool,
    only_here: bool,
    cwd: Option<PathBuf>,
    history: Option<PathBuf>,
    pane: Option<PathBuf>,
    snapshot: Option<(u16, u16)>,
    keys: String,
}

fn parse_args() -> Result<Args> {
    let mut a = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{HELP}");
                std::process::exit(0);
            }
            "-V" | "--version" => {
                println!("vefind {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "--insert" => a.insert = true,
            "--claude" => a.claude = true,
            "--all" => a.all = true,
            "--again" => a.again = true,
            "--only-here" => a.only_here = true,
            "--history" => a.history = Some(PathBuf::from(it.next().context("--history needs a file")?)),
            "--pane" => a.pane = Some(PathBuf::from(it.next().context("--pane needs AutoHotkey64.exe")?)),
            "--cwd" => a.cwd = Some(PathBuf::from(it.next().context("--cwd needs a folder")?)),
            "--keys" => a.keys = it.next().context("--keys needs a text")?,
            "--snapshot" => {
                let v = it.next().context("--snapshot needs WxH")?;
                let (w, h) = v.split_once('x').context("--snapshot needs WxH")?;
                a.snapshot = Some((w.parse()?, h.parse()?));
            }
            s if s.starts_with("--") => bail!("unknown option {s}\n\n{HELP}"),
            _ => a.words.push(arg),
        }
    }
    Ok(a)
}

/// `true` for files.
fn wants_files(word: Option<&String>) -> Result<bool> {
    match word.map(String::as_str) {
        None | Some("folders") => Ok(false),
        Some("files") => Ok(true),
        Some(w) => bail!("unknown: {w}. Use files or folders"),
    }
}

fn setup(args: &Args) -> Result<()> {
    config::create_if_missing()?;
    let cfg = Config::load();
    shell::write_files(&cfg)?;
    println!("Settings    {}", config::file().display());
    println!("PowerShell  {}", shell::powershell_file().display());
    println!("AutoHotkey  {}", shell::autohotkey_file().display());
    let settings = claude::settings_file();
    match claude::connect() {
        Ok(Connected::Yes) => println!("Claude      {}: open Claude again, then press Ctrl+G", settings.display()),
        Ok(Connected::NoClaude) => println!("Claude      not found; run `vefind setup` again when it is installed"),
        Ok(Connected::OtherEditor(e)) => println!("Claude      Ctrl+G keeps opening your editor: {e}"),
        Err(e) => println!("Claude      {e:#}"),
    }
    for action in LAUNCH.into_iter().filter(|a| cfg.key(*a).is_some()) {
        println!("  {:<10} {}", cfg.label(action), keys::describe(action));
    }
    cfg.problems.iter().for_each(|p| println!("{p}"));
    if let Some(autohotkey) = &args.pane {
        let script = shell::use_script(autohotkey, args.words.get(1).map(Path::new))?;
        println!("Pane        {}", script.display());
        match terminal::add_panes() {
            Ok(files) => files.iter().for_each(|f| println!("            {}", f.display())),
            Err(e) => println!("            {e:#}"),
        }
    }
    Ok(())
}

fn find(cfg: Config, args: &Args, here: PathBuf) -> Result<()> {
    let mut app = App::new(cfg, wants_files(args.words.get(1))?, vec![here], Target::Shell { insert: true });
    app.only_here(args.only_here);
    app.ask(args.words[2.min(args.words.len())..].join(" "));
    app.settle();
    let mut out = std::io::stdout().lock();
    for h in app.found.hits.iter().take(20) {
        writeln!(out, "{}", app.lists().path(h.item))?;
    }
    Ok(())
}

/// The list of the usual folders, or of the drive that `here` is on; read now when there is none yet.
fn list_for(cfg: &Config, here: &Path, all: bool) -> Result<Index> {
    let source = lists::everywhere(cfg, lists::other_drive(cfg, here).as_deref(), all);
    if lists::saved(&source, &cfg.skip).is_none_or(|s| !s.1.complete) {
        lists::read(&source, &cfg.skip, false, |_| {})?;
    }
    Ok(lists::saved(&source, &cfg.skip).context("the list could not be read")?.0)
}

fn list(cfg: &Config, args: &Args, here: &Path) -> Result<()> {
    let files = wants_files(args.words.get(1))?;
    let ix = list_for(cfg, here, args.all)?;
    let below = ix.below(&[here.to_path_buf()]);
    let table = if files { &ix.files } else { &ix.dirs };
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    for i in 0..table.len() {
        let is_here = below.get(table.parent[i] as usize).is_some_and(|b| *b);
        if is_here || !args.only_here {
            writeln!(out, "{}", ix.path(if files { Item::file(i as u32) } else { Item::dir(i as u32) }))?;
        }
    }
    Ok(())
}

fn bench(cfg: &Config, words: &[String], here: &Path, all: bool) -> Result<()> {
    let t = Instant::now();
    let ix = list_for(cfg, here, all)?;
    println!("{:7.1} ms  open the list: {} folders, {} files", t.elapsed().as_secs_f64() * 1000.0, ix.dirs.len(), ix.files.len());
    println!("Search, best and usual time:");
    let mut lists = Lists::default();
    lists.set_all(Arc::new(ix), &[here.to_path_buf()], &[]);
    let default = ["r", "ro", "rocket", "rocket tower", "demo assets", ".ts", ""].map(String::from).to_vec();
    for w in if words.is_empty() { &default } else { words } {
        for (kind, what) in [(Kind::Folders, "folders"), (Kind::Files, "files")] {
            let q = Query::new(w);
            let mut total = 0;
            let mut times: Vec<f64> = (0..21)
                .map(|_| {
                    let t = Instant::now();
                    total = search(&lists, &Scope { kind, roots: true, only_here: false }, &q).total;
                    t.elapsed().as_secs_f64() * 1000.0
                })
                .collect();
            times.sort_by(f64::total_cmp);
            println!("{:7.2} {:7.2} ms  {what} for {w:?}: {total}", times[0], times[times.len() / 2]);
        }
    }
    Ok(())
}

fn snapshot(app: &mut App, (w, h): (u16, u16), keys: &str) -> Result<()> {
    let mut term = ratatui::Terminal::new(TestBackend::new(w, h))?;
    app.settle();
    term.draw(|f| ui::draw(f, app))?;
    app.type_keys(keys);
    app.settle();
    term.draw(|f| ui::draw(f, app))?;
    let buf = term.backend().buffer().clone();
    let mut out = std::io::stdout().lock();
    for y in 0..h {
        let line: String = (0..w).map(|x| buf[(x, y)].symbol()).collect();
        writeln!(out, "{}", line.trim_end())?;
    }
    if let Some(o) = &app.outcome {
        writeln!(out, "{o:?}")?;
    }
    Ok(())
}

fn finish(outcome: Outcome, claude: bool) -> Result<()> {
    let (what, paths) = match outcome {
        Outcome::Nothing => return Ok(()),
        Outcome::Go(p) => ("cd", vec![p]),
        Outcome::Insert(p) => ("insert", p),
    };
    if claude {
        let text = paths.join(" ");
        return sys::copy(&format!("{text} ")).with_context(|| format!("Picked, but not copied: {text}"));
    }
    let mut out = std::io::stdout().lock();
    writeln!(out, "{what}")?;
    paths.iter().try_for_each(|p| writeln!(out, "{p}"))?;
    Ok(())
}

fn run_app(app: &mut App, title: Option<&str>) -> Result<Outcome> {
    let (screen, writer) = sys::Screen::open(title)?;
    sys::go_first();
    let result = ratatui::Terminal::new(CrosstermBackend::new(writer)).map_err(Into::into).and_then(|mut t| app.run(&mut t));
    drop(screen);
    result
}

/// Claude waits until vefind is closed, then reads the prompt again from the file.
fn claude_prompt(cfg: Config, args: &Args, here: PathBuf) -> Result<()> {
    let file = Path::new(args.words.get(1).context("vefind claude needs the file with the prompt")?);
    if !claude::is_prompt(file) {
        return claude::open_in_notepad(file);
    }
    let mut app = App::new(cfg, false, vec![here], Target::Claude);
    if let Outcome::Insert(paths) = run_app(&mut app, None)? {
        claude::add_to_prompt(file, &paths)?;
    }
    // With AutoHotkey the key does not get here, except in other terminals than Windows Terminal.
    shell::wake_script()?;
    std::process::exit(0);
}

/// The words come from the command line, or from PowerShell what is typed there already.
fn history(cfg: Config, args: &Args) -> Result<()> {
    let words = std::env::var("VEFIND_LINE").unwrap_or_else(|_| args.words[1..].join(" "));
    let file = args.history.clone().unwrap_or_else(sys::history_file);
    let (what, text) = match command_list::run(cfg, History::load(&file), words)? {
        Picked::Nothing => return Ok(()),
        Picked::Command(command) => ("command", command),
        Picked::Other(action) => ("open", action.name().to_string()),
    };
    println!("{what}\n{text}");
    Ok(())
}

/// `vefind list … | head` closes the pipe early: that is not an error.
fn ignore_closed_pipe(r: Result<()>) -> Result<()> {
    match r {
        Err(e) if e.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == std::io::ErrorKind::BrokenPipe) => Ok(()),
        r => r,
    }
}

fn main() -> Result<()> {
    let args = parse_args()?;
    let cfg = Config::load();
    let here = match &args.cwd {
        Some(d) => std::path::absolute(d)?,
        None => std::env::current_dir()?,
    };
    match args.words.first().map(String::as_str) {
        Some("setup") => return setup(&args),
        Some("find") => return ignore_closed_pipe(find(cfg, &args, here)),
        Some("list") => return ignore_closed_pipe(list(&cfg, &args, &here)),
        Some("read") => {
            let drive = args.words.get(1).map(|d| std::path::absolute(d.trim_end_matches('\\').to_string() + "\\").map(|p| sys::drive_of(&p))).transpose()?;
            return lists::read(&lists::everywhere(&cfg, drive.as_deref(), args.all), &cfg.skip, args.again, |line| println!("{line}"));
        }
        Some("history") => return history(cfg, &args),
        Some("claude") => return claude_prompt(cfg, &args, here),
        Some("bench") => return bench(&cfg, &args.words[1..], &here, args.all),
        _ => {}
    }
    let files = wants_files(args.words.first())?;
    let here = if args.claude && args.cwd.is_none() { session::folders() } else { vec![here] };
    let target = if args.claude { Target::Claude } else { Target::Shell { insert: args.insert } };
    let mut app = App::new(cfg, files, here, target);
    app.only_here(args.only_here);
    if let Some(size) = args.snapshot {
        return snapshot(&mut app, size, &args.keys);
    }
    let outcome = run_app(&mut app, args.claude.then_some("vefind"))?;
    finish(outcome, args.claude)?;
    std::process::exit(if app.keys_changed && !args.claude { 3 } else { 0 });
}
