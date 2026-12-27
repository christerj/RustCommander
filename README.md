<p align="center">
  <img src="assets/app_preview.png" alt="Rust Commander icon" width="96">
</p>

<h1 align="center">Rust Commander</h1>

<p align="center">
  A fast, lightweight dual-pane file manager inspired by Total Commander, written in pure Rust with <code>eframe</code> / <code>egui</code>.
</p>

## Features

- **Dual-pane browsing with tabs:** Independent tab bars on both sides (`Ctrl+T` new tab, `Ctrl+W` close tab, `Ctrl+Tab` / `Ctrl+Shift+Tab` switch tabs, middle-click to close).
- **Menu bar and context menus:** every common action is available from the menus. Right-click a file, a folder or the empty area below the files. `Shift`+right-click opens the classic Windows menu, with entries from other programs. (Use `Ctrl`+click or `Space` to select.)
- **Clipboard:** `Ctrl+C`, `Ctrl+X` and `Ctrl+V` copy, cut and paste files, also to and from Explorer.
- **Keyboard-first navigation:** `Tab` / `Shift+Tab` switches cleanly between Left and Right panes without losing focus; arrows, `PageUp`/`PageDown`, `Home`/`End`, `Enter`, `Backspace`.
- **Type-ahead quick search:** Start typing directly in the file list to jump to matching entries; repeat a single letter to cycle through matches.
- **Smart filtering:** Supports substrings, wildcards (`*.rs`, `img_??.png`), extension filters (`ext:jpg,png`), and exclusions (`-ext:lnk`).
- **Natural sorting & local timestamps:** `file2.txt` sorts before `file10.txt`; Size and Modified start descending (largest/newest first); dates display in local time.
- **Background Fast Copy / Move (`F5` / `F6`):** Multi-threaded parallel copy engine with live progress bar, speed (MB/s), cancel button, atomic replace, and conflict handling (**Replace**, **Skip**, or **Keep both**). Moves on the same drive use instant rename and merge into existing folders. Dates, attributes and alternate data streams are kept.
- **Instant Name Index Search (`Ctrl+F` / `Alt+F7`):** Compact string-interned background file index of local drives (cached to disk, refreshed in the background when over an hour old) with instant filtering (`*.pdf`, `ext:rs,toml`, `-ext:tmp`) that jumps directly to the selected file.
- **Safe Delete (`F8` / `Shift+F8`):** `F8` sends files to the Windows Recycle Bin (using a fast NTFS `$Recycle.Bin` path with `SHFileOperationW` fallback and cloud-file protection). On drives without a Recycle Bin (network shares, USB sticks) `F8` refuses instead of deleting. `Shift+F8` (or the dialog checkbox) deletes permanently.
- **Smart F3 Viewer & F4 Editor:** `F3` previews UTF-8, UTF-16 (LE/BE, with or without BOM), and binary files as hex; `F4` opens files in Notepad.
- **Favorites (`Ctrl+D`):** Save folders and jump to them from the list, with keys `1`-`9`, or from the **★ Favorites** dropdown.
- **Drive and network buttons:** One button per drive in each pane. The `+` button connects or disconnects Windows network drives, or adds any folder (such as `\\server\share`) as a button of its own. Right-click such a button to remove it.
- **Compare files (`Shift+F3`):** Compares two selected files, or one or more files with their namesakes in the other pane. Text files show their differences side by side.
- **Rename several (`Ctrl+M`):** Rename files and folders from a pattern with name, counter, date and parent folder, find and replace, and letter case. Shows a live preview, checks for clashes first, and can be undone from the Tools menu.
- **Drive info:** Drive selector buttons display volume label and free/total disk space on hover.
- **Bilingual UI (EN / SV):** English by default, switchable live to Swedish from the top bar.

## Keyboard Shortcuts

| Shortcut | Action |
|---|---|
| `Tab` / `Shift+Tab` | Switch active pane (Left ↔ Right) |
| `Ctrl+T` / `Ctrl+W` | New tab / Close tab |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Next / previous tab |
| `Space` / `Insert` | Toggle selection and move cursor down |
| `Ctrl+A` / `Ctrl+Shift+A` | Select all / Clear selection |
| `Ctrl+D` | Favorites |
| `Ctrl+M` | Rename several files and folders |
| `Shift+F3` | Compare files |
| `Ctrl+C` / `Ctrl+X` / `Ctrl+V` | Copy / cut / paste files |
| `F2` | Rename |
| `F3` | View file (UTF-8 / UTF-16 / Hex) |
| `F4` | Edit file in Notepad |
| `F5` / `F6` | Fast Copy / Move (background) |
| `F7` | New folder |
| `F8` / `Shift+F8` | Move to Recycle Bin / Delete permanently |
| `Ctrl+F` / `Alt+F7` | Instant file search (Name Index) |
| `Ctrl+R` | Refresh all tabs & drives |
| `Ctrl+U` | Swap left and right panes (including tabs) |
| `Esc` | Clear quick search / filter / selection, or close dialog |

## Building on Windows

Requires Rust (`rustup`) and **Visual Studio 2022 Build Tools** (MSVC linker + `rc.exe` for embedding `assets/app.ico`).

```powershell
# Load Visual Studio environment if not already in Developer Command Prompt:
call "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat"

# Run tests
cargo test

# Run in debug mode
cargo run

# Build optimized release binary (hides console window)
cargo build --release
```

The release executable is output to `target\release\rust-commander.exe`.

## Project Structure

- `src/main.rs` – Window startup and embedded app icon
- `src/app.rs` – Dual-pane UI, shortcuts, dialogs, progress bar, and search window
- `src/pane.rs` – Pure pane/tab state, natural sorting, filtering, selection, quick search
- `src/filter.rs` – Substring, wildcard (`*`/`?`), and `ext:` / `-ext:` filter parser
- `src/file_ops.rs` – Win32 drives, local timestamps, UTF-8/UTF-16 preview, Recycle Bin (`fast_recycle` + `SHFileOperationW`)
- `src/fast_copy.rs` – Parallel background copy/move engine with conflict resolution and live progress
- `src/name_index.rs` – String-interned parallel file name index with disk cache and instant search
- `src/i18n.rs` – Compile-time checked English and Swedish translations
- `build.rs` & `assets/` – Embedded multi-resolution Windows icon (`app.ico`) and window icon (`icon_64.rgba`)

## Inspiration & Credits

Several performance and Windows UX ideas (natural sorting, `ext:` filtering, UTF-16 text detection, fast NTFS Recycle Bin path, parallel copy design, and string-interned name indexing) were inspired by [rustyfiles](https://github.com/gelenmedya/rustyfiles) (MIT License).
