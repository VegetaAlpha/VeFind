# vefind

A fast file and folder finder for the Windows terminal. Press a key, type part of a name,
press Enter. [Install it](#install) with one line.

| Key | Finds |
|---|---|
| `Ctrl+T` | a file |
| `Ctrl+G` | a folder |
| `Ctrl+R` | a command you typed in PowerShell before |

Files and folders are searched everywhere, and what is in the current folder comes first. Inside vefind
these two keys switch between files and folders. `Ctrl+G` also works [inside Claude Code](#inside-claude-code).

## Search somewhere else

The places are at the top right: `everywhere`, `only here`, then every drive. What you typed stays when
you change the place.

| Press or type | Searches |
|---|---|
| `Ctrl+D` | only the current folder and everything below it; again: everywhere |
| `m: rocket`, or click `M:` | only drive M; `Ctrl+D` goes back to everywhere |
| `.\ main` | only the current folder and everything below it |
| `Backspace` in the empty box | everywhere again |

`Ctrl+A` adds [hidden and git-ignored names](#hidden-and-git-ignored-names) in any of these places.

Often you don't need any of this. When no name matches, vefind looks further by itself and says where it
found the name:

1. hidden and git-ignored names in the current folder,
2. the other drives; a drive has a saved list after you searched it once,
3. hidden and git-ignored names in the other usual folders.

"Everywhere" is the list `roots` in the config: your home folder and `C:\projects`. When the current
folder is on a drive that is not in the list (a network drive such as `M:`), it means that drive.

## What you can do with a result

| You want to | Key |
|---|---|
| go to the folder, or put the file path on the command line | `Enter` |
| put the path on the command line, also for a folder | `Ctrl+Y` |
| open it: a folder in Explorer, a text file in the editor, a picture or PDF in its own app | `Ctrl+O` |
| open it the other way: a folder in the editor (VS Code), a file shown in its folder in Explorer | `Ctrl+L` |
| copy the path | `Ctrl+C` |
| select several rows | `Tab` (and go down), `Shift+Tab` (and go up), or click the `○` |
| look inside the folder / go up one folder / back to the list | `→` / `←` / `Ctrl+G` or `Ctrl+T` |
| scroll the preview | `Shift+PgUp` / `Shift+PgDn`, or the wheel |

Selected rows stay when you search something else, so files and folders from different places can be
taken together. They are listed under `Selected`; click one there to take it out. Then `Enter`, `Ctrl+O`,
`Ctrl+L` and `Ctrl+C` work with all of them. `Esc` unselects everything, `Esc` again closes vefind.

Press `Ctrl+X`, then one letter, for the rest:

| Letter | Does |
|---|---|
| `V` | show or hide the preview |
| `R` | read the disk again |
| `K` | change keys |

The mouse works too: click, double click = Enter, wheel, the tabs, the places and the hints at the bottom.
Programs (`.exe`, `.msi`, `.lnk`…) are never started, only shown in Explorer.

## Commands you typed before

`Ctrl+R` lists the commands from the history file of PowerShell, the newest first and each one once. What
is already on the command line is searched at once. `Enter` puts the command there without running it, so
you can still change it; `Ctrl+C` copies it. `Ctrl+R` again goes to the next older one.

The list fills the window; after closing it the window is as it was. A command of several lines is shown
in one row, with `↵` where a new line starts. The wheel and a double click work too. `Ctrl+G` or `Ctrl+T`
closes the list and looks for a folder or a file instead.

The words can be in any order: `main push` finds `git push origin main`. vefind only reads the history
file and keeps no copy. In Claude, `Ctrl+R` stays the key of Claude.

## Hidden and git-ignored names

They are left out of the normal list, and so is `node_modules` (`skip` in the config). When no other name
matches they are searched anyway, see above. To list all of them, press `Ctrl+A` or click
`Hidden` at the top; again hides them. Only what is inside `.git` never shows.

They have a list of their own, which is about eight times as big as the normal one. vefind reads it once in
the background. A search that finds nothing reads it again only when it is older than an hour;
switching `Hidden` on always brings it up to date.

If something is already typed at the prompt (`code `), Enter adds the path instead of leaving the folder.

## What to type

| Typed | Finds |
|---|---|
| `rocket tower` | `rocket-tower`, `RocketTower`, `web_rocket_tower`: space, `-`, `_` and capitals are the same |
| `wrt` | `web-rocket-tower`, from the first letters |
| `rocketower` | `rocket-tower`, a letter is missing |
| `demo assets` | `assets` somewhere inside a folder with `demo` in its name |
| `demo\assets` | the same, but `demo` must be a folder above |
| `demo\` | everything inside the folders with `demo` in their name |
| `main .ts` | files with `main` in the name that end in `.ts` |
| `bao cao` | `Báo cáo.docx`: accents don't matter |

Only names that match are listed, not what is inside a matching folder. To see that, press `→` on the
folder or type a `\` after its name.

The order of the folders:

1. The name is exactly what was typed, wherever it is.
2. The name contains it at the start of a word, then in the middle of a word.
3. A part is in the name and the rest in a folder above.
4. The letters are in the name in this order.

When two match equally well, the one in the current folder comes first, then what you pick often, then
the one fewer folders deep. For files, everything that matches well in the current folder comes before
the rest.

## Install

**Windows**, in PowerShell:

```powershell
irm https://raw.githubusercontent.com/VegetaAlpha/VeFind/main/install.ps1 | iex
```

Then open a new PowerShell and press `Ctrl+T`, `Ctrl+G` or `Ctrl+R`. The same line updates vefind later.

It downloads the newest release, checks its checksum, puts `vefind.exe` in
`%LOCALAPPDATA%\Programs\vefind`, writes the files in `%APPDATA%\vefind`, adds one line to your
PowerShell profile and sets vefind as the editor of Claude Code. No admin rights are needed. With Claude
Code it also asks whether to add AutoHotkey, for [a pane below the conversation](#in-a-pane-below-claude--codex).
`$env:VEFIND_VERSION = 'v0.1.0'` picks a version.

**Manual**: download
[vefind-windows-x64.zip](https://github.com/VegetaAlpha/VeFind/releases/latest/download/vefind-windows-x64.zip),
unpack it, run `vefind.exe setup` and add this line to your PowerShell profile:

```powershell
. "$env:APPDATA\vefind\vefind.ps1"
```

**From the code** (needs [Rust](https://rustup.rs)):

```powershell
git clone https://github.com/VegetaAlpha/VeFind.git
cd VeFind
powershell -ExecutionPolicy Bypass -File install.ps1
```

There is no version for macOS yet.

VS Code keeps `Ctrl+G` for itself in its terminal. To let it through, add this to its `settings.json`:

```json
"terminal.integrated.commandsToSkipShell": ["-workbench.action.terminal.goToRecentDirectory"]
```

### Inside Claude Code

Press `Ctrl+G` in the prompt. vefind opens in the same window, and what is in the folder of that session
comes first. `Enter` puts `@path` behind what you typed, `Esc` changes nothing. For a file, press `Ctrl+T`
once vefind is open; `Ctrl+T` in the prompt stays the key of Claude.

`Ctrl+G` is the key of Claude for "open the prompt in an editor". `vefind setup`, which the installer runs,
makes vefind that editor in `~/.claude/settings.json` and keeps the file from before as
`settings.json.bak-vefind`. Only Claude sees this setting:

```json
"env": { "VISUAL": "\"C:\\Users\\you\\AppData\\Local\\Programs\\vefind\\vefind.exe\" claude" }
```

- Open Claude again after installing.
- An editor you chose before (`VISUAL` or `EDITOR`) stays, and `Ctrl+G` keeps opening that one.
- Take the line out to write long prompts in a text editor again, or before you delete vefind.
- For another key, run `/keybindings` in Claude and change `chat:externalEditor`.

### In a pane below Claude / Codex

In Windows Terminal vefind can open in a pane below the conversation instead, and then `Ctrl+T` works in the
prompt too. This needs [AutoHotkey](https://www.autohotkey.com), a small program that watches the keyboard. In
Claude / Codex it turns these two keys into a hidden key for Windows Terminal, which opens the pane. vefind
copies `@path` and AutoHotkey pastes it.

The installer asks before it adds this (`$env:VEFIND_PANE = 'yes'` or `'no'` answers already):

- AutoHotkey 2.0.35 from its own GitHub page, checked, in `%LOCALAPPDATA%\Programs\vefind\AutoHotkey`. Nobody
  else uses this copy, so removing another AutoHotkey does no harm.
- the script `%APPDATA%\vefind\vefind-keys.ahk`, and `vefind keys` in `shell:startup` to start it with Windows,
- the two hidden keys in the `settings.json` of Windows Terminal; the file from before stays as
  `settings.json.bak-vefind`.

When AutoHotkey is not running, `Ctrl+G` in Claude opens vefind in the whole window, as described above, and
starts AutoHotkey again. When it was deleted, run the install line again.

To take it out: right-click the AutoHotkey icon near the clock and choose Exit, then delete `vefind keys` from
`shell:startup` and the folder `AutoHotkey`.

**With an AutoHotkey script of your own**, load the keys with `#Include *i %A_AppData%\vefind\vefind.ahk`. The
script needs two functions: `InAI()` says whether Claude or Codex is in front, `OpenPicker(key)` sends the hidden
key and pastes the answer. The installer finds your script in `shell:startup` or next to your PowerShell profile
and uses it instead of its own.

| Hidden key | Command in Windows Terminal's `settings.json` |
|---|---|
| `ctrl+alt+shift+t` | `vefind.exe files --claude` |
| `ctrl+shift+g` | `vefind.exe folders --claude` |

## Change a key

Press `Ctrl+X`, then `K`, choose a line, press Enter, press the new key. It works at once in PowerShell, and
after about two seconds inside Claude / Codex (with AutoHotkey). `Del` gives the default key back.

Everything else is in `%APPDATA%\vefind\config.toml`: the folders to search, names to leave out, the editor.
`vefind.ps1` and `vefind.ahk` are written again when a key changes, so don't edit them.

## How it is fast

1. **The list is kept on disk, ready to use.** vefind maps the file into memory instead of reading it, so
   opening takes a few milliseconds and a few MB, also for millions of names.
2. **A second process brings the list up to date**, and goes on when vefind is closed. It asks each folder
   for its date and only reads the folders that changed. Once a day it reads all of them.
3. **Names are ready to compare.** They are stored in lower case without accents and separators, next to
   a 64-bit mask of their letters. A name without the typed letters is skipped after comparing one number.
4. **Only the best thousand results are put in order.** The number on the right still counts all of them.
5. **No other program is started** for the preview or for moving around.

`vefind bench` shows the numbers on your computer.

## The code

| File | Does |
|---|---|
| `scan.rs`, `rules.rs` | read the disk; what to leave out |
| `index.rs`, `column.rs`, `fold.rs` | the list of names and its file; the form names are compared in |
| `lists.rs` | which list to use, and the process that brings it up to date |
| `search.rs` | finds and orders the results |
| `history.rs`, `command_list.rs` | the commands typed in PowerShell; the list for `Ctrl+R` |
| `app.rs`, `ui.rs` | what each key does; draws the screen |
| `preview.rs`, `highlight.rs` | the right side |
| `keys.rs`, `config.rs`, `recent.rs` | keys; `config.toml`; what was picked before |
| `claude.rs`, `terminal.rs`, `json.rs` | `Ctrl+G` in Claude Code; the pane in Windows Terminal; changing their settings |
| `shell.rs`, `session.rs`, `sys.rs` | PowerShell and AutoHotkey files; the folder of a Claude session; Windows |

Pushing a tag like `v0.1.0` builds vefind and publishes it (`.github/workflows/release.yml`).

`cargo test` runs the tests. `vefind files --snapshot 120x30 --keys "main<down>"` prints one frame
without a terminal.
