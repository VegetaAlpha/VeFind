//! Windows helpers: the console, folders for settings, opening files, the clipboard.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use ratatui::crossterm::cursor::{SetCursorStyle, Show};
use ratatui::crossterm::event::{DisableMouseCapture, EnableMouseCapture};
use ratatui::crossterm::execute;
use ratatui::crossterm::style::Print;
use ratatui::crossterm::terminal::{EnterAlternateScreen, LeaveAlternateScreen, SetTitle, enable_raw_mode};
use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetFileAttributesExW, GetFileExInfoStandard, GetLogicalDrives, WIN32_FILE_ATTRIBUTE_DATA};
use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows_sys::Win32::System::Console::{GetConsoleMode, GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetConsoleMode, WriteConsoleW};
use windows_sys::Win32::System::Threading::{BELOW_NORMAL_PRIORITY_CLASS, GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST};
use windows_sys::Win32::UI::Shell::{ILCreateFromPathW, ILFree, SHOpenFolderAndSelectItems, ShellExecuteW};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn folder(var: &str, sub: &str) -> PathBuf {
    match std::env::var_os("VEFIND_HOME") {
        Some(h) => PathBuf::from(h).join(sub),
        None => PathBuf::from(std::env::var_os(var).unwrap_or_default()).join("vefind"),
    }
}

pub fn config_dir() -> PathBuf {
    folder("APPDATA", "config")
}

pub fn cache_dir() -> PathBuf {
    folder("LOCALAPPDATA", "cache")
}

/// Where PowerShell keeps the typed commands, if it was not told otherwise.
pub fn history_file() -> PathBuf {
    PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("Microsoft\\Windows\\PowerShell\\PSReadLine\\ConsoleHost_history.txt")
}

pub fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default())
}

/// `C:\Users\me\Downloads` → `~\Downloads`.
pub fn short(path: &str) -> String {
    let home = home().to_string_lossy().into_owned();
    match path.get(..home.len()) {
        Some(start) if !home.is_empty() && start.eq_ignore_ascii_case(&home) && matches!(path.as_bytes().get(home.len()), None | Some(b'\\')) => format!("~{}", &path[home.len()..]),
        _ => path.to_string(),
    }
}

fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}

pub struct Drive {
    pub path: PathBuf,
    pub letter: char,
}

pub fn drives() -> Vec<Drive> {
    let there = unsafe { GetLogicalDrives() };
    let one = |letter: char| Drive { path: PathBuf::from(format!("{letter}:\\")), letter };
    ('A'..='Z').enumerate().filter(|(i, _)| there >> i & 1 == 1).map(|(_, c)| one(c)).collect()
}

fn drive_type(root: &Path) -> u32 {
    unsafe { GetDriveTypeW(wide(root).as_ptr()) }
}

pub fn drive_of(path: &Path) -> PathBuf {
    path.ancestors().last().unwrap_or(path).to_path_buf()
}

pub fn is_drive(path: &Path) -> bool {
    path.has_root() && path.parent().is_none()
}

pub fn is_network(path: &Path) -> bool {
    path.to_string_lossy().starts_with("\\\\") || drive_type(&drive_of(path)) == 4
}

/// When a file, or the names inside a folder, last changed (since 1970). It asks the folder itself:
/// the date that Windows gives while listing the folder above can be an old one.
pub fn written(path: &Path) -> Option<Duration> {
    let mut data: WIN32_FILE_ATTRIBUTE_DATA = unsafe { std::mem::zeroed() };
    if unsafe { GetFileAttributesExW(wide(path).as_ptr(), GetFileExInfoStandard, (&raw mut data).cast()) } == 0 {
        return None;
    }
    let since_1601 = u64::from(data.ftLastWriteTime.dwHighDateTime) << 32 | u64::from(data.ftLastWriteTime.dwLowDateTime);
    Some(Duration::from_micros((since_1601 / 10).saturating_sub(11_644_473_600_000_000)))
}

/// This thread draws or searches: on a busy computer it must not wait behind other programs.
pub fn go_first() {
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
}

/// Starts vefind once more, on its own. It must not hold on to our output: PowerShell waits
/// until everybody has closed it.
pub fn start_self(args: &[&OsStr], quietly: bool) -> Result<Child> {
    for id in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        unsafe { SetHandleInformation(GetStdHandle(id), HANDLE_FLAG_INHERIT, 0) };
    }
    let exe = std::env::current_exe().context("where is vefind.exe?")?;
    let mut command = Command::new(exe);
    let priority = if quietly { BELOW_NORMAL_PRIORITY_CLASS } else { 0 };
    command.args(args).creation_flags(CREATE_NO_WINDOW | priority).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    command.spawn().context("can't start vefind")
}

/// Writes to the real console even when stdout is captured by PowerShell.
pub struct Console {
    out: File,
    text: Vec<u8>,
}

impl Write for Console {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.text.extend_from_slice(b);
        Ok(b.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let wide: Vec<u16> = String::from_utf8_lossy(&self.text).encode_utf16().collect();
        self.text.clear();
        let mut rest = wide.as_slice();
        while !rest.is_empty() {
            let mut n = rest.len().min(8192);
            if n < rest.len() && (0xD800..0xDC00).contains(&rest[n - 1]) {
                n -= 1;
            }
            let mut done = 0;
            if unsafe { WriteConsoleW(self.out.as_raw_handle(), rest.as_ptr(), n as u32, &mut done, std::ptr::null()) } == 0 {
                return Err(std::io::Error::last_os_error());
            }
            rest = &rest[(done as usize).max(1)..];
        }
        Ok(())
    }
}

/// The console while vefind draws in it; it is put back exactly as it was, also after a crash.
pub struct Screen {
    modes: (u32, u32),
    whole_window: bool,
}

fn console(name: &str) -> Result<File> {
    OpenOptions::new().read(true).write(true).open(name).context("vefind needs a terminal")
}

fn restore(modes: (u32, u32), whole_window: bool) {
    let (Ok(input), Ok(out)) = (console("CONIN$"), console("CONOUT$")) else { return };
    let handle = out.as_raw_handle();
    if let Ok(out) = out.try_clone() {
        let mut writer = Console { out, text: Vec::new() };
        let _ = execute!(writer, SetCursorStyle::DefaultUserShape, Show);
        if whole_window {
            let _ = execute!(writer, DisableMouseCapture, LeaveAlternateScreen);
        }
    }
    unsafe {
        SetConsoleMode(input.as_raw_handle(), modes.0);
        SetConsoleMode(handle, modes.1);
    }
}

impl Screen {
    fn start(whole_window: bool) -> Result<(Screen, Console)> {
        let (input, out) = (console("CONIN$")?, console("CONOUT$")?);
        let mut modes = (0, 0);
        unsafe {
            GetConsoleMode(input.as_raw_handle(), &mut modes.0);
            GetConsoleMode(out.as_raw_handle(), &mut modes.1);
        }
        let show_panic = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore(modes, whole_window);
            show_panic(info);
        }));
        let screen = Screen { modes, whole_window };
        enable_raw_mode()?;
        Ok((screen, Console { out, text: Vec::new() }))
    }

    /// `title`: how AutoHotkey knows this window.
    pub fn open(title: Option<&str>) -> Result<(Screen, Console)> {
        let (screen, mut writer) = Screen::start(true)?;
        execute!(writer, EnterAlternateScreen, EnableMouseCapture, SetCursorStyle::BlinkingBar)?;
        if let Some(t) = title {
            execute!(writer, SetTitle(t))?;
        }
        Ok((screen, writer))
    }

    /// Draws from the next row on, and tells in which column the cursor was.
    pub fn below() -> Result<(Screen, Console, u16)> {
        let (screen, mut writer) = Screen::start(false)?;
        let column = ratatui::crossterm::cursor::position()?.0;
        execute!(writer, Print("\r\n"), SetCursorStyle::BlinkingBar)?;
        Ok((screen, writer, column))
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        restore(self.modes, self.whole_window);
    }
}

/// Another program can hold the clipboard for a moment, so it tries for one second.
pub fn copy(text: &str) -> Result<()> {
    let end = Instant::now() + Duration::from_secs(1);
    loop {
        match arboard::Clipboard::new().and_then(|mut c| c.set_text(text)) {
            Err(_) if Instant::now() < end => std::thread::sleep(Duration::from_millis(50)),
            result => return result.context("Windows did not let vefind use the clipboard"),
        }
    }
}

fn find_program(name: &str) -> Option<PathBuf> {
    if name.contains('\\') {
        return Some(PathBuf::from(name)).filter(|p| p.is_file());
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).find_map(|d| ["exe", "cmd", "bat"].iter().map(|e| d.join(format!("{name}.{e}"))).find(|p| p.is_file()))
}

pub fn edit(editor: &str, path: &str) -> Result<()> {
    let program = find_program(editor).with_context(|| format!("can't find the editor {editor}: change `editor` in {}", crate::config::file().display()))?;
    Command::new(program).arg(path).creation_flags(CREATE_NO_WINDOW).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().context("can't start the editor")?;
    Ok(())
}

pub fn reveal(path: &str) -> Result<()> {
    let code = unsafe {
        CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let item = ILCreateFromPathW(wide(path).as_ptr());
        if item.is_null() {
            bail!("it is gone: {path}");
        }
        let code = SHOpenFolderAndSelectItems(item, 0, std::ptr::null(), 0);
        ILFree(item);
        code
    };
    if code < 0 { bail!("can't start Explorer") } else { Ok(()) }
}

fn is_text(path: &Path) -> bool {
    let mut head = [0u8; 8192];
    let n = File::open(path).and_then(|mut f| std::io::Read::read(&mut f, &mut head)).unwrap_or(0);
    head[..n].starts_with(&[0xFF, 0xFE]) || !head[..n].contains(&0)
}

/// A folder opens in Explorer, text in the editor, anything else in its own app.
/// Programs are only shown in Explorer, never started.
pub fn open(editor: &str, path: &str) -> Result<()> {
    let p = Path::new(path);
    if p.is_dir() {
        Command::new("explorer.exe").raw_arg(format!("\"{path}\"")).spawn().context("can't start Explorer")?;
        return Ok(());
    }
    if !p.exists() {
        bail!("it is gone: {path}");
    }
    let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if ["exe", "com", "msi", "scr", "lnk", "dll", "cpl", "msc", "appx", "msix"].contains(&ext.as_str()) {
        return reveal(path);
    }
    if is_text(p) {
        return edit(editor, path);
    }
    let (verb, file) = (wide("open"), wide(p));
    let code = unsafe { ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), file.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL) };
    if code as usize <= 32 { reveal(path) } else { Ok(()) }
}
