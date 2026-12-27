use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

/// Represents a file or folder entry inside a pane.
#[derive(Clone, Debug)]
pub struct FileEntry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub is_parent: bool,
    /// A symbolic link or junction (for a folder link, `is_dir` is also true).
    pub is_link: bool,
    pub is_hidden: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

/// Information about a mounted drive.
#[derive(Clone, Debug)]
pub struct DriveInfo {
    pub root: PathBuf,
    pub label: String,
    pub free_bytes: u64,
    pub total_bytes: u64,
    pub is_fixed: bool,
    pub is_remote: bool,
}

impl DriveInfo {
    pub fn short_label(&self) -> String {
        self.root.to_string_lossy().replace('\\', "")
    }
}

/// Lists drive letters and types only, without contacting the drives, so it never stalls.
pub fn list_drives() -> Vec<DriveInfo> {
    #[cfg(windows)]
    {
        win::list_drives()
    }
    #[cfg(not(windows))]
    {
        available_drives()
    }
}

/// Lists drives with volume label and free space. This contacts every drive and can wait a
/// long time for an unreachable network drive, so call it from a background thread.
pub fn available_drives() -> Vec<DriveInfo> {
    #[cfg(windows)]
    {
        win::available_drives()
    }
    #[cfg(not(windows))]
    {
        vec![DriveInfo {
            root: PathBuf::from("/"),
            label: String::new(),
            free_bytes: 0,
            total_bytes: 0,
            is_fixed: true,
            is_remote: false,
        }]
    }
}

/// Reads the contents of a directory and prepends `..` if a parent directory exists.
pub fn read_dir_entries(dir: &Path) -> io::Result<Vec<FileEntry>> {
    let mut entries = Vec::new();

    if let Some(parent) = dir.parent() {
        entries.push(FileEntry {
            name: "..".to_string(),
            path: parent.to_path_buf(),
            is_dir: true,
            is_parent: true,
            is_link: false,
            is_hidden: false,
            size: 0,
            modified: None,
        });
    }

    for item in fs::read_dir(dir)? {
        let item = match item {
            Ok(i) => i,
            Err(_) => continue,
        };
        let path = item.path();
        let name = item.file_name().to_string_lossy().into_owned();
        // On Windows, `DirEntry::metadata()` reuses directory listing data without extra syscalls.
        let metadata = item
            .metadata()
            .or_else(|_| fs::symlink_metadata(&path))
            .ok();
        let is_link = metadata.as_ref().is_some_and(|m| m.is_symlink());
        let is_dir = metadata
            .as_ref()
            .map(|m| m.is_dir() || is_folder_link(m, &path))
            .unwrap_or_else(|| path.is_dir());
        let is_hidden = name.starts_with('.') || metadata.as_ref().is_some_and(has_hidden_flag);
        let size = if is_dir {
            0
        } else {
            metadata.as_ref().map(|m| m.len()).unwrap_or(0)
        };
        let modified = metadata.and_then(|m| m.modified().ok());

        entries.push(FileEntry {
            name,
            path,
            is_dir,
            is_parent: false,
            is_link,
            is_hidden,
            size,
            modified,
        });
    }

    Ok(entries)
}

/// Whether `meta` (read without following links) is a link to a folder. On Windows the link
/// itself records this, so an unreachable target is never contacted.
fn is_folder_link(meta: &fs::Metadata, path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        let _ = path;
        meta.file_type().is_symlink_dir()
    }
    #[cfg(not(windows))]
    {
        meta.is_symlink() && path.is_dir()
    }
}

fn has_hidden_flag(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        meta.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

/// Copies one file, including its dates, attributes and alternate data streams on Windows.
/// `on_progress` receives the total bytes copied so far and returns `false` to cancel.
pub fn copy_file_with_progress(
    src: &Path,
    dst: &Path,
    on_progress: &mut dyn FnMut(u64) -> bool,
) -> io::Result<()> {
    #[cfg(windows)]
    {
        win::copy_file_with_progress(src, dst, on_progress)
    }
    #[cfg(not(windows))]
    {
        use std::io::Write;
        let mut reader = fs::File::open(src)?;
        let mut writer = fs::File::create(dst)?;
        let mut buf = vec![0u8; 1024 * 1024];
        let mut copied = 0u64;
        while on_progress(copied) {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                let meta = reader.metadata()?;
                writer.set_modified(meta.modified()?)?;
                return fs::set_permissions(dst, meta.permissions());
            }
            writer.write_all(&buf[..n])?;
            copied += n as u64;
        }
        Err(io::Error::new(io::ErrorKind::Interrupted, "Cancelled"))
    }
}

/// Formats byte sizes in a compact human-readable form (e.g. `1.4 MB`).
pub fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;

    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MB {
        format!("{:.1} KB", b / KB)
    } else if b < GB {
        format!("{:.1} MB", b / MB)
    } else if b < TB {
        format!("{:.2} GB", b / GB)
    } else {
        format!("{:.2} TB", b / TB)
    }
}

/// Formats a timestamp as `YYYY-MM-DD HH:MM` in the user's **local** time zone on Windows
/// (falling back to UTC on non-Windows).
pub fn format_time(time: Option<SystemTime>) -> String {
    let Some(t) = time else {
        return String::new();
    };
    let secs = match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs(),
        Err(_) => return String::new(),
    };

    #[cfg(windows)]
    if let Some(formatted) = win::format_local_time(secs) {
        return formatted;
    }

    let days = (secs as i64).div_euclid(86_400);
    let secs_of_day = (secs as i64).rem_euclid(86_400);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;

    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}")
}

/// Howard Hinnant's algorithm: converts days since 1970-01-01 to `(year, month, day)`.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

/// Ensures `dst_dir` is not inside `src` (prevents infinite recursive copy/move).
pub fn ensure_not_into_self(src: &Path, dst_dir: &Path) -> io::Result<()> {
    if src.is_dir() {
        let src_canon = fs::canonicalize(src).unwrap_or_else(|_| src.to_path_buf());
        let dst_canon = fs::canonicalize(dst_dir).unwrap_or_else(|_| dst_dir.to_path_buf());
        if dst_canon.starts_with(&src_canon) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Cannot copy or move a folder into itself",
            ));
        }
    }
    Ok(())
}

/// Copies a file or directory recursively into `dst_dir`.
#[cfg(test)]
pub fn copy_recursive(src: &Path, dst_dir: &Path) -> io::Result<PathBuf> {
    ensure_not_into_self(src, dst_dir)?;
    let name = src
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Invalid file name"))?;
    let target = dst_dir.join(name);

    if src == target {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "Source and destination are the same path",
        ));
    }

    copy_path_to(src, &target)?;
    Ok(target)
}

#[cfg(test)]
fn copy_path_to(src: &Path, dst: &Path) -> io::Result<()> {
    if src.is_dir() {
        fs::create_dir_all(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            copy_path_to(&entry.path(), &dst.join(entry.file_name()))?;
        }
    } else {
        fs::copy(src, dst)?;
    }
    Ok(())
}

/// Moves a file or directory into `dst_dir` (used by unit tests; UI uses `fast_copy`).
#[cfg(test)]
pub fn move_entry(src: &Path, dst_dir: &Path) -> io::Result<PathBuf> {
    ensure_not_into_self(src, dst_dir)?;
    let name = src
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Invalid file name"))?;
    let target = dst_dir.join(name);

    if src == target {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "Source and destination are the same path",
        ));
    }

    match fs::rename(src, &target) {
        Ok(()) => Ok(target),
        Err(_) => {
            copy_path_to(src, &target)?;
            remove_entry(src)?;
            Ok(target)
        }
    }
}

/// Creates a new directory under `parent`.
pub fn create_dir(parent: &Path, name: &str) -> io::Result<PathBuf> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Folder name cannot be empty",
        ));
    }
    let path = parent.join(trimmed);
    fs::create_dir(&path)?;
    Ok(path)
}

/// Renames a file or directory within its parent folder.
pub fn rename_entry(src: &Path, new_name: &str) -> io::Result<PathBuf> {
    let trimmed = new_name.trim();
    if trimmed.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Name cannot be empty",
        ));
    }
    // `\\` and `/` would move the item elsewhere; `:` would address a drive or a hidden stream.
    if trimmed.contains(['\\', '/', ':']) || trimmed == "." || trimmed == ".." {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Name cannot contain \\ / or :",
        ));
    }
    let parent = src
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Missing parent folder"))?;
    let dst = parent.join(trimmed);
    rename_no_replace(src, &dst)?;
    Ok(dst)
}

/// Renames `src` to `dst`, failing if another item already has that name.
/// Changing only the upper/lower case of a name still works.
pub fn rename_no_replace(src: &Path, dst: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        win::rename_no_replace(src, dst)
    }
    #[cfg(not(windows))]
    {
        if fs::symlink_metadata(dst).is_ok() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        fs::rename(src, dst)
    }
}

/// Returns `true` if both paths lead to the same existing file or folder, even when they are
/// spelled differently (mapped or `subst` drives, links, upper/lower case).
pub fn is_same_file(a: &Path, b: &Path) -> bool {
    // `b` is usually a destination that does not exist yet, so look at it first.
    let Ok(real_b) = fs::canonicalize(b) else {
        return false;
    };
    let Ok(real_a) = fs::canonicalize(a) else {
        return false;
    };
    if real_a == real_b {
        return true;
    }
    #[cfg(windows)]
    {
        // Catches a local folder that is also reached through a network share.
        matches!((win::file_id(a), win::file_id(b)), (Some(x), Some(y)) if x == y)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Turns the text of a destination box into a full path. Relative text is resolved against
/// `base` (the visible folder), never against the hidden process working directory.
pub fn resolve_destination(input: &str, base: &Path) -> io::Result<PathBuf> {
    let invalid = |msg| Err(io::Error::new(io::ErrorKind::InvalidInput, msg));
    let text = input.trim();
    if text.is_empty() {
        return invalid("Destination cannot be empty");
    }
    // On Windows a bare `D:` means "wherever D: was last", so read it as the drive root.
    let path = if cfg!(windows) && text.len() == 2 && text.ends_with(':') {
        PathBuf::from(format!("{text}\\"))
    } else {
        base.join(text)
    };
    if !path.is_absolute() {
        return invalid("Destination must be a full path");
    }
    std::path::absolute(path)
}

/// Permanently removes a file or directory tree. Links are removed, never followed.
/// `keep_going` is called with each path first; returning `false` stops the deletion.
pub fn remove_tree(path: &Path, keep_going: &dyn Fn(&Path) -> bool) -> io::Result<()> {
    if !keep_going(path) {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "Cancelled"));
    }
    let meta = fs::symlink_metadata(path)?;
    if meta.is_dir() {
        for entry in fs::read_dir(path)? {
            remove_tree(&entry?.path(), keep_going)?;
        }
        // The folder is empty now; unlike `remove_dir` this also handles read-only folders.
        fs::remove_dir_all(path)
    } else if cfg!(windows) && is_folder_link(&meta, path) {
        fs::remove_dir(path)
    } else {
        fs::remove_file(path)
    }
}

#[cfg(any(test, not(windows)))]
pub fn remove_entry(path: &Path) -> io::Result<()> {
    remove_tree(path, &|_| true)
}

/// Moves a file or folder to the Windows Recycle Bin.
/// On fixed NTFS drives, tries a direct `$Recycle.Bin\<SID>` rename first (inspired by
/// `rustyfiles`'s `fastrecycle.rs`, MIT) for millisecond speed on huge folders, and falls
/// back to `SHFileOperationW` for cloud-only files, non-NTFS drives, or errors.
/// Fails without deleting anything on drives that have no Recycle Bin.
pub fn move_to_recycle_bin(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        win::move_to_recycle_bin(path)
    }
    #[cfg(not(windows))]
    {
        remove_entry(path)
    }
}

/// Builds Windows 10/11 Recycle Bin `$I` metadata file (version 2).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn recycle_info_bytes(size: u64, deleted_filetime: u64, original_path: &str) -> Vec<u8> {
    let path_utf16: Vec<u16> = original_path
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut bytes = Vec::with_capacity(28 + path_utf16.len() * 2);
    bytes.extend_from_slice(&2u64.to_le_bytes()); // version 2
    bytes.extend_from_slice(&size.to_le_bytes()); // original size in bytes
    bytes.extend_from_slice(&deleted_filetime.to_le_bytes()); // UTC FILETIME
    bytes.extend_from_slice(&(path_utf16.len() as u32).to_le_bytes()); // UTF-16 code units incl. NUL
    for unit in path_utf16 {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

/// Generates the `$R<six><ext>` and `$I<six><ext>` pair for NTFS Recycle Bin entries.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn recycle_bin_names(item: &Path, six: &str) -> (String, String) {
    let ext = item
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    (format!("$R{six}{ext}"), format!("$I{six}{ext}"))
}

/// Result of reading the start of a file for F3 preview.
pub struct FilePreview {
    pub content: String,
    pub truncated: bool,
    pub is_binary: bool,
    pub encoding: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TextEncoding {
    Utf8,
    Utf16Le,
    Utf16Be,
}

/// Detects UTF-8 BOM, UTF-16 LE/BE BOM, or BOM-less UTF-16 LE/BE.
/// Inspired by `rustyfiles`'s `textload.rs` (MIT).
fn detect_text_encoding(slice: &[u8]) -> Option<(TextEncoding, usize)> {
    if slice.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Some((TextEncoding::Utf8, 3));
    }
    if slice.starts_with(&[0xFF, 0xFE]) {
        return Some((TextEncoding::Utf16Le, 2));
    }
    if slice.starts_with(&[0xFE, 0xFF]) {
        return Some((TextEncoding::Utf16Be, 2));
    }
    // Heuristic for BOM-less UTF-16 (ASCII-heavy text has every other byte equal to 0).
    if slice.len() >= 4 {
        let pairs = slice.len() / 2;
        let odd_zero = slice
            .chunks_exact(2)
            .filter(|p| p[1] == 0 && p[0] != 0)
            .count();
        let even_zero = slice
            .chunks_exact(2)
            .filter(|p| p[0] == 0 && p[1] != 0)
            .count();
        if odd_zero * 10 > pairs * 4 && even_zero * 10 < pairs {
            return Some((TextEncoding::Utf16Le, 0));
        }
        if even_zero * 10 > pairs * 4 && odd_zero * 10 < pairs {
            return Some((TextEncoding::Utf16Be, 0));
        }
    }
    if slice.contains(&0) {
        None
    } else {
        Some((TextEncoding::Utf8, 0))
    }
}

fn decode_utf16(bytes: &[u8], little_endian: bool) -> String {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| {
            if little_endian {
                u16::from_le_bytes([c[0], c[1]])
            } else {
                u16::from_be_bytes([c[0], c[1]])
            }
        })
        .collect();
    String::from_utf16_lossy(&units)
}

/// Reads the start of a file for F3 preview with UTF-8, UTF-16 LE/BE, and hex fallback.
pub fn read_text_preview(path: &Path, max_bytes: usize) -> io::Result<FilePreview> {
    let mut file = fs::File::open(path)?;
    let mut buf = vec![0u8; max_bytes + 1];
    let mut total = 0;

    loop {
        let n = file.read(&mut buf[total..])?;
        if n == 0 {
            break;
        }
        total += n;
        if total > max_bytes {
            break;
        }
    }

    let truncated = total > max_bytes;
    let slice = if truncated {
        &buf[..max_bytes]
    } else {
        &buf[..total]
    };

    match detect_text_encoding(slice) {
        Some((TextEncoding::Utf8, bom)) => Ok(FilePreview {
            content: String::from_utf8_lossy(&slice[bom..]).into_owned(),
            truncated,
            is_binary: false,
            encoding: if bom > 0 { "UTF-8 BOM" } else { "UTF-8" },
        }),
        Some((TextEncoding::Utf16Le, bom)) => Ok(FilePreview {
            content: decode_utf16(&slice[bom..], true),
            truncated,
            is_binary: false,
            encoding: "UTF-16 LE",
        }),
        Some((TextEncoding::Utf16Be, bom)) => Ok(FilePreview {
            content: decode_utf16(&slice[bom..], false),
            truncated,
            is_binary: false,
            encoding: "UTF-16 BE",
        }),
        None => Ok(FilePreview {
            content: hex_preview(slice.len().min(512), slice),
            truncated,
            is_binary: true,
            encoding: "HEX",
        }),
    }
}

fn hex_preview(limit: usize, data: &[u8]) -> String {
    let mut out = String::new();
    for (i, chunk) in data[..limit].chunks(16).enumerate() {
        out.push_str(&format!("{:08X}  ", i * 16));
        for b in chunk {
            out.push_str(&format!("{b:02X} "));
        }
        for _ in chunk.len()..16 {
            out.push_str("   ");
        }
        out.push(' ');
        for &b in chunk {
            let ch = if (0x20..=0x7E).contains(&b) {
                b as char
            } else {
                '.'
            };
            out.push(ch);
        }
        out.push('\n');
    }
    out
}

/// Opens a file with the OS default application.
pub fn open_with_default_app(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        win::shell_open(path)
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open").arg(path).spawn()?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open").arg(path).spawn()?;
        Ok(())
    }
}

/// Opens the "Open with" chooser for a file.
pub fn open_with_dialog(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        win::shell_verb(path, "openas")
    }
    #[cfg(not(windows))]
    {
        open_with_default_app(path)
    }
}

/// Shows the system properties window for a file or folder.
pub fn show_properties(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        win::shell_verb(path, "properties")
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// Opens the folder containing `path` in the system file manager with `path` highlighted.
pub fn show_in_explorer(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Explorer has its own argument syntax. File names cannot contain quotes.
        let mut arg = std::ffi::OsString::from("/select,\"");
        arg.push(path);
        arg.push("\"");
        Command::new("explorer.exe").raw_arg(arg).spawn()?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        open_with_default_app(path.parent().unwrap_or(path))
    }
}

/// Opens a terminal window in `dir`.
pub fn open_terminal(dir: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_CONSOLE: u32 = 0x10;
        Command::new("powershell.exe")
            .current_dir(dir)
            .creation_flags(CREATE_NEW_CONSOLE)
            .spawn()?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        Command::new("x-terminal-emulator").current_dir(dir).spawn()?;
        Ok(())
    }
}

#[cfg(windows)]
pub use win::{is_remote, network_drive_dialog};

#[cfg(not(windows))]
pub fn is_remote(_: &Path) -> bool {
    false
}

#[cfg(not(windows))]
pub fn network_drive_dialog(_: bool) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

/// Files on the clipboard, in the format shared with Explorer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipboardFiles {
    pub paths: Vec<PathBuf>,
    /// `true` if the files were cut, so pasting moves them.
    pub cut: bool,
}

#[cfg(windows)]
pub use win::{
    clear_clipboard, clipboard_files, clipboard_has_files, paste_keys_down, set_clipboard_files,
};

#[cfg(not(windows))]
mod no_file_clipboard {
    use super::*;
    pub fn set_clipboard_files(_: &ClipboardFiles) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
    pub fn clipboard_files() -> Option<ClipboardFiles> {
        None
    }
    pub fn clipboard_has_files() -> bool {
        false
    }
    pub fn clear_clipboard() {}
    pub fn paste_keys_down() -> bool {
        false
    }
}
#[cfg(not(windows))]
pub use no_file_clipboard::*;

/// Opens a file in Notepad (Windows) or the default app elsewhere.
pub fn open_in_editor(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        Command::new("notepad.exe").arg(path).spawn()?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        open_with_default_app(path)
    }
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::MetadataExt;
    use std::ptr;
    use std::sync::atomic::{AtomicU64, Ordering};

    const DRIVE_FIXED: u32 = 3;
    const DRIVE_REMOTE: u32 = 4;
    const RESOURCETYPE_DISK: u32 = 1;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    const FILE_ATTRIBUTE_OFFLINE: u32 = 0x1000;
    const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x40000;
    const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x400000;
    const TOKEN_QUERY: u32 = 0x0008;
    const TOKEN_USER_CLASS: u32 = 1;
    const FO_DELETE: u32 = 0x0003;
    const FOF_SILENT: u16 = 0x0004;
    const FOF_NOCONFIRMATION: u16 = 0x0010;
    const FOF_ALLOWUNDO: u16 = 0x0040;
    const FOF_NOERRORUI: u16 = 0x0400;
    const FOF_WANTNUKEWARNING: u16 = 0x4000;
    const COPY_FILE_ALLOW_DECRYPTED_DESTINATION: u32 = 0x8;
    const PROGRESS_CONTINUE: u32 = 0;
    const PROGRESS_CANCEL: u32 = 1;
    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const COINIT_DISABLE_OLE1DDE: u32 = 0x4;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const SW_SHOWNORMAL: i32 = 1;
    const SEE_MASK_INVOKEIDLIST: u32 = 0xC;
    const CF_HDROP: u32 = 15;
    const GMEM_MOVEABLE: u32 = 0x2;
    const DROPEFFECT_COPY: u32 = 1;
    const DROPEFFECT_MOVE: u32 = 2;
    const VK_CONTROL: i32 = 0x11;
    const VK_MENU: i32 = 0x12;
    const VK_V: i32 = 0x56;
    const EPOCH_DIFF_100NS: u64 = 116_444_736_000_000_000;

    static RECYCLE_COUNTER: AtomicU64 = AtomicU64::new(0);

    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct SystemTimeWin {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }

    #[repr(C)]
    #[derive(Default)]
    struct ByHandleFileInformation {
        attributes: u32,
        creation_time: FileTime,
        last_access_time: FileTime,
        last_write_time: FileTime,
        volume_serial: u32,
        size_high: u32,
        size_low: u32,
        links: u32,
        index_high: u32,
        index_low: u32,
    }

    #[repr(C)]
    struct SidAndAttributes {
        sid: *mut c_void,
        attributes: u32,
    }

    #[repr(C)]
    struct TokenUser {
        user: SidAndAttributes,
    }

    #[cfg_attr(target_pointer_width = "32", repr(C, packed(1)))]
    #[cfg_attr(target_pointer_width = "64", repr(C))]
    struct ShFileOpStructW {
        hwnd: isize,
        w_func: u32,
        p_from: *const u16,
        p_to: *const u16,
        f_flags: u16,
        f_any_operations_aborted: i32,
        h_name_mappings: *mut c_void,
        lpsz_progress_title: *const u16,
    }

    type CopyProgressRoutine = unsafe extern "system" fn(
        total_size: i64,
        total_transferred: i64,
        stream_size: i64,
        stream_transferred: i64,
        stream_number: u32,
        reason: u32,
        src: *mut c_void,
        dst: *mut c_void,
        data: *mut c_void,
    ) -> u32;

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(reserved: *mut c_void, flags: u32) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetLogicalDrives() -> u32;
        fn GetDriveTypeW(root: *const u16) -> u32;
        fn GetVolumeInformationW(
            root: *const u16,
            vol_name: *mut u16,
            vol_name_len: u32,
            serial: *mut u32,
            max_comp: *mut u32,
            fs_flags: *mut u32,
            fs_name: *mut u16,
            fs_name_len: u32,
        ) -> i32;
        fn GetDiskFreeSpaceExW(
            dir: *const u16,
            free_avail: *mut u64,
            total: *mut u64,
            total_free: *mut u64,
        ) -> i32;
        fn FileTimeToSystemTime(ft: *const FileTime, st: *mut SystemTimeWin) -> i32;
        fn SystemTimeToTzSpecificLocalTime(
            tz: *const c_void,
            utc: *const SystemTimeWin,
            local: *mut SystemTimeWin,
        ) -> i32;
        fn GetSystemTimeAsFileTime(ft: *mut FileTime);
        fn GetCurrentProcess() -> isize;
        fn CloseHandle(h: isize) -> i32;
        fn LocalFree(ptr: *mut c_void) -> *mut c_void;
        fn MoveFileExW(src: *const u16, dst: *const u16, flags: u32) -> i32;
        fn GlobalAlloc(flags: u32, bytes: usize) -> *mut c_void;
        fn GlobalFree(mem: *mut c_void) -> *mut c_void;
        fn GlobalLock(mem: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(mem: *mut c_void) -> i32;
        fn GlobalSize(mem: *mut c_void) -> usize;
        fn CopyFileExW(
            src: *const u16,
            dst: *const u16,
            progress: CopyProgressRoutine,
            data: *mut c_void,
            cancel: *mut i32,
            flags: u32,
        ) -> i32;
        fn GetFileInformationByHandle(h: *mut c_void, info: *mut ByHandleFileInformation) -> i32;
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn OpenProcessToken(process: isize, access: u32, token: *mut isize) -> i32;
        fn GetTokenInformation(
            token: isize,
            class: u32,
            info: *mut c_void,
            info_len: u32,
            ret_len: *mut u32,
        ) -> i32;
        fn ConvertSidToStringSidW(sid: *mut c_void, out_str: *mut *mut u16) -> i32;
    }

    #[repr(C)]
    struct ShellExecuteInfoW {
        size: u32,
        mask: u32,
        hwnd: isize,
        verb: *const u16,
        file: *const u16,
        params: *const u16,
        dir: *const u16,
        show: i32,
        inst_app: isize,
        id_list: *mut c_void,
        class: *const u16,
        class_key: isize,
        hot_key: u32,
        icon: isize,
        process: isize,
    }

    /// Header of `CF_HDROP` clipboard data; the file list follows directly after it.
    #[repr(C)]
    struct DropFiles {
        files_offset: u32,
        x: i32,
        y: i32,
        non_client: i32,
        wide: i32,
    }

    #[link(name = "mpr")]
    unsafe extern "system" {
        fn WNetConnectionDialog(owner: isize, resource_type: u32) -> u32;
        fn WNetDisconnectDialog(owner: isize, resource_type: u32) -> u32;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn OpenClipboard(hwnd: isize) -> i32;
        fn CloseClipboard() -> i32;
        fn EmptyClipboard() -> i32;
        fn SetClipboardData(format: u32, data: *mut c_void) -> *mut c_void;
        fn GetClipboardData(format: u32) -> *mut c_void;
        fn IsClipboardFormatAvailable(format: u32) -> i32;
        fn RegisterClipboardFormatW(name: *const u16) -> u32;
        fn GetKeyState(key: i32) -> i16;
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteExW(info: *mut ShellExecuteInfoW) -> i32;
        fn DragQueryFileW(drop: *mut c_void, index: u32, buf: *mut u16, len: u32) -> u32;
        fn SHFileOperationW(op: *mut ShFileOpStructW) -> i32;
        fn ShellExecuteW(
            hwnd: isize,
            verb: *const u16,
            file: *const u16,
            params: *const u16,
            dir: *const u16,
            show: i32,
        ) -> isize;
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn path_to_wide(p: &Path) -> Vec<u16> {
        p.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    /// Absolute path in `\\?\` form when it is too long for the plain Win32 limit.
    fn api_path(p: &Path) -> io::Result<Vec<u16>> {
        let full = std::path::absolute(p)?;
        let text = full.as_os_str();
        if text.encode_wide().count() < 240 || text.to_string_lossy().starts_with(r"\\?\") {
            return Ok(path_to_wide(&full));
        }
        let wide = path_to_wide(&full);
        let (prefix, skip) = if text.to_string_lossy().starts_with(r"\\") {
            (r"\\?\UNC\", 2)
        } else {
            (r"\\?\", 0)
        };
        Ok(prefix.encode_utf16().chain(wide[skip..].iter().copied()).collect())
    }

    unsafe extern "system" fn on_copy_progress(
        _total_size: i64,
        total_transferred: i64,
        _stream_size: i64,
        _stream_transferred: i64,
        _stream_number: u32,
        _reason: u32,
        _src: *mut c_void,
        _dst: *mut c_void,
        data: *mut c_void,
    ) -> u32 {
        // `data` is the callback reference that `copy_file_with_progress` keeps alive.
        let on_progress = unsafe { &mut *data.cast::<&mut dyn FnMut(u64) -> bool>() };
        if on_progress(total_transferred as u64) {
            PROGRESS_CONTINUE
        } else {
            PROGRESS_CANCEL
        }
    }

    pub fn copy_file_with_progress(
        src: &Path,
        dst: &Path,
        mut on_progress: &mut dyn FnMut(u64) -> bool,
    ) -> io::Result<()> {
        let (src_w, dst_w) = (api_path(src)?, api_path(dst)?);
        let data: *mut &mut dyn FnMut(u64) -> bool = &mut on_progress;
        let ok = unsafe {
            CopyFileExW(
                src_w.as_ptr(),
                dst_w.as_ptr(),
                on_copy_progress,
                data.cast(),
                ptr::null_mut(),
                COPY_FILE_ALLOW_DECRYPTED_DESTINATION,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn rename_no_replace(src: &Path, dst: &Path) -> io::Result<()> {
        let (src_w, dst_w) = (api_path(src)?, api_path(dst)?);
        // Flags 0: no MOVEFILE_REPLACE_EXISTING, so an existing file is never overwritten.
        if unsafe { MoveFileExW(src_w.as_ptr(), dst_w.as_ptr(), 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Opens a file the way Explorer does. The path is passed as data and never goes through
    /// `cmd.exe`, where characters such as `&` in a file name would run as commands.
    pub fn shell_open(path: &Path) -> io::Result<()> {
        let full = std::path::absolute(path)?;
        let file = path_to_wide(&full);
        let dir = path_to_wide(full.parent().unwrap_or(&full));
        let code = unsafe {
            ShellExecuteW(
                0,
                ptr::null(),
                file.as_ptr(),
                ptr::null(),
                dir.as_ptr(),
                SW_SHOWNORMAL,
            )
        };
        // Values above 32 mean success; anything else is an error code.
        if code > 32 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    /// Runs a shell command such as "properties" on a file, as its Explorer menu would.
    pub fn shell_verb(path: &Path, verb: &str) -> io::Result<()> {
        let file = path_to_wide(&std::path::absolute(path)?);
        let verb = to_wide(verb);
        let mut info = ShellExecuteInfoW {
            size: size_of::<ShellExecuteInfoW>() as u32,
            mask: SEE_MASK_INVOKEIDLIST,
            hwnd: 0,
            verb: verb.as_ptr(),
            file: file.as_ptr(),
            params: ptr::null(),
            dir: ptr::null(),
            show: SW_SHOWNORMAL,
            inst_app: 0,
            id_list: ptr::null_mut(),
            class: ptr::null(),
            class_key: 0,
            hot_key: 0,
            icon: 0,
            process: 0,
        };
        if unsafe { ShellExecuteExW(&mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Whether `path` is on another computer, which may be slow or unreachable.
    pub fn is_remote(path: &Path) -> bool {
        use std::path::{Component, Prefix};
        let Some(Component::Prefix(prefix)) = path.components().next() else {
            return false;
        };
        match prefix.kind() {
            Prefix::UNC(..) | Prefix::VerbatimUNC(..) => true,
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                let root = to_wide(&format!("{}:\\", letter as char));
                unsafe { GetDriveTypeW(root.as_ptr()) == DRIVE_REMOTE }
            }
            _ => false,
        }
    }

    /// Shows the Windows dialog for connecting or disconnecting a network drive, and waits for
    /// it. Windows handles any sign-in itself.
    pub fn network_drive_dialog(connect: bool) -> io::Result<()> {
        const CANCELLED: u32 = u32::MAX;
        let code = unsafe {
            CoInitializeEx(ptr::null_mut(), COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            if connect {
                WNetConnectionDialog(0, RESOURCETYPE_DISK)
            } else {
                WNetDisconnectDialog(0, RESOURCETYPE_DISK)
            }
        };
        match code {
            0 | CANCELLED => Ok(()),
            code => Err(io::Error::from_raw_os_error(code as i32)),
        }
    }

    /// Whether Ctrl+V is held. The UI library reports a paste only when the clipboard holds
    /// text or an image, so files need this check.
    pub fn paste_keys_down() -> bool {
        let down = |key| unsafe { GetKeyState(key) } < 0;
        down(VK_V) && down(VK_CONTROL) && !down(VK_MENU)
    }

    /// Movable global memory, as the clipboard requires. Freed on drop unless released.
    struct GlobalMem(*mut c_void);

    impl GlobalMem {
        fn new(bytes: &[u8]) -> io::Result<Self> {
            unsafe {
                let mem = Self(GlobalAlloc(GMEM_MOVEABLE, bytes.len()));
                if mem.0.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let target = GlobalLock(mem.0);
                if target.is_null() {
                    return Err(io::Error::last_os_error());
                }
                ptr::copy_nonoverlapping(bytes.as_ptr(), target.cast(), bytes.len());
                GlobalUnlock(mem.0);
                Ok(mem)
            }
        }

        /// Hands the memory to the open clipboard, which then owns it.
        fn give_to_clipboard(self, format: u32) -> io::Result<()> {
            if unsafe { SetClipboardData(format, self.0) }.is_null() {
                return Err(io::Error::last_os_error());
            }
            std::mem::forget(self);
            Ok(())
        }
    }

    impl Drop for GlobalMem {
        fn drop(&mut self) {
            unsafe { GlobalFree(self.0) };
        }
    }

    struct OpenedClipboard;

    impl OpenedClipboard {
        fn new() -> io::Result<Self> {
            // Another program may hold the clipboard for a moment.
            for _ in 0..10 {
                if unsafe { OpenClipboard(0) } != 0 {
                    return Ok(Self);
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(io::Error::last_os_error())
        }
    }

    impl Drop for OpenedClipboard {
        fn drop(&mut self) {
            unsafe { CloseClipboard() };
        }
    }

    fn drop_effect_format() -> u32 {
        unsafe { RegisterClipboardFormatW(to_wide("Preferred DropEffect").as_ptr()) }
    }

    /// Builds `CF_HDROP` data: a header, then NUL-terminated paths and a final NUL.
    fn drop_list_bytes(paths: &[PathBuf]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for field in [size_of::<DropFiles>() as u32, 0, 0, 0, 1] {
            bytes.extend_from_slice(&field.to_le_bytes());
        }
        for path in paths {
            for unit in path_to_wide(path) {
                bytes.extend_from_slice(&unit.to_le_bytes());
            }
        }
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes
    }

    /// # Safety
    /// `drop` must be a valid `CF_HDROP` memory handle.
    unsafe fn read_drop_list(drop: *mut c_void) -> Vec<PathBuf> {
        use std::os::windows::ffi::OsStringExt;
        let count = unsafe { DragQueryFileW(drop, u32::MAX, ptr::null_mut(), 0) };
        (0..count)
            .map(|i| {
                let len = unsafe { DragQueryFileW(drop, i, ptr::null_mut(), 0) } as usize;
                let mut buf = vec![0u16; len + 1];
                unsafe { DragQueryFileW(drop, i, buf.as_mut_ptr(), buf.len() as u32) };
                PathBuf::from(std::ffi::OsString::from_wide(&buf[..len]))
            })
            .collect()
    }

    pub fn set_clipboard_files(files: &ClipboardFiles) -> io::Result<()> {
        let list = GlobalMem::new(&drop_list_bytes(&files.paths))?;
        let effect = if files.cut { DROPEFFECT_MOVE } else { DROPEFFECT_COPY };
        let effect = GlobalMem::new(&effect.to_le_bytes())?;
        let _open = OpenedClipboard::new()?;
        if unsafe { EmptyClipboard() } == 0 {
            return Err(io::Error::last_os_error());
        }
        // The effect goes first: a list without it would turn a cut into a copy.
        effect.give_to_clipboard(drop_effect_format())?;
        list.give_to_clipboard(CF_HDROP)
    }

    pub fn clipboard_has_files() -> bool {
        unsafe { IsClipboardFormatAvailable(CF_HDROP) != 0 }
    }

    pub fn clipboard_files() -> Option<ClipboardFiles> {
        if !clipboard_has_files() {
            return None;
        }
        let _open = OpenedClipboard::new().ok()?;
        unsafe {
            let drop = GetClipboardData(CF_HDROP);
            if drop.is_null() {
                return None;
            }
            let paths = read_drop_list(drop);
            let effect = GetClipboardData(drop_effect_format());
            let mut cut = false;
            if !effect.is_null() && GlobalSize(effect) >= 4 {
                let value = GlobalLock(effect).cast::<u32>();
                if !value.is_null() {
                    cut = value.read_unaligned() & DROPEFFECT_MOVE != 0;
                    GlobalUnlock(effect);
                }
            }
            (!paths.is_empty()).then_some(ClipboardFiles { paths, cut })
        }
    }

    pub fn clear_clipboard() {
        if let Ok(_open) = OpenedClipboard::new() {
            unsafe { EmptyClipboard() };
        }
    }

    #[cfg(test)]
    #[test]
    fn file_list_format_is_read_back_by_windows() {
        // Uses plain memory, so the real clipboard is left alone.
        let paths = vec![PathBuf::from(r"C:\a b\åäö.txt"), PathBuf::from(r"D:\x")];
        let mem = GlobalMem::new(&drop_list_bytes(&paths)).unwrap();
        assert_eq!(unsafe { read_drop_list(mem.0) }, paths);
    }

    /// Volume serial number and file index, which together identify a file.
    pub fn file_id(path: &Path) -> Option<(u32, u64)> {
        use std::os::windows::fs::OpenOptionsExt;
        use std::os::windows::io::AsRawHandle;
        let file = fs::OpenOptions::new()
            .access_mode(0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
            .ok()?;
        let mut info = ByHandleFileInformation::default();
        if unsafe { GetFileInformationByHandle(file.as_raw_handle().cast(), &mut info) } == 0 {
            return None;
        }
        let index = ((info.index_high as u64) << 32) | info.index_low as u64;
        (index != 0).then_some((info.volume_serial, index))
    }

    /// Only fixed local drives are known to have a Recycle Bin. On network shares and USB
    /// sticks the shell would delete permanently while reporting success.
    pub fn has_recycle_bin(path: &Path) -> bool {
        let text = path.to_string_lossy();
        let bytes = text.as_bytes();
        if !(bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && &bytes[1..3] == b":\\") {
            return false;
        }
        let root_w = to_wide(&text[..3]);
        unsafe { GetDriveTypeW(root_w.as_ptr()) == DRIVE_FIXED }
    }

    /// Resolves `subst` drives and links in the parent folder, but not the item itself, so
    /// that a link is recycled rather than the folder it points to.
    fn real_location(path: &Path) -> PathBuf {
        let resolved = path
            .parent()
            .zip(path.file_name())
            .and_then(|(parent, name)| Some(fs::canonicalize(parent).ok()?.join(name)));
        let Some(resolved) = resolved else {
            return path.to_path_buf();
        };
        match resolved.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
            Some(plain) if plain.as_bytes().get(1) == Some(&b':') => PathBuf::from(plain),
            _ => resolved,
        }
    }

    fn wide_buf_to_string(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len])
    }

    pub fn format_local_time(unix_secs: u64) -> Option<String> {
        let ft_val = unix_secs.checked_mul(10_000_000)?.checked_add(EPOCH_DIFF_100NS)?;
        let ft = FileTime {
            low: (ft_val & 0xFFFF_FFFF) as u32,
            high: (ft_val >> 32) as u32,
        };
        let mut utc = SystemTimeWin::default();
        let mut local = SystemTimeWin::default();
        unsafe {
            if FileTimeToSystemTime(&ft, &mut utc) == 0 {
                return None;
            }
            if SystemTimeToTzSpecificLocalTime(ptr::null(), &utc, &mut local) == 0 {
                return None;
            }
        }
        Some(format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            local.year, local.month, local.day, local.hour, local.minute
        ))
    }

    pub fn list_drives() -> Vec<DriveInfo> {
        let mask = unsafe { GetLogicalDrives() };
        (0..26u8)
            .filter(|i| mask & (1 << i) != 0)
            .map(|i| {
                let root = format!("{}:\\", (b'A' + i) as char);
                let root_w = to_wide(&root);
                let kind = unsafe { GetDriveTypeW(root_w.as_ptr()) };
                DriveInfo {
                    is_fixed: kind == DRIVE_FIXED,
                    is_remote: kind == DRIVE_REMOTE,
                    root: PathBuf::from(root),
                    label: String::new(),
                    free_bytes: 0,
                    total_bytes: 0,
                }
            })
            .collect()
    }

    pub fn available_drives() -> Vec<DriveInfo> {
        let mut drives = list_drives();
        for drive in &mut drives {
            let root_w = path_to_wide(&drive.root);
            let mut vol_buf = [0u16; 128];
            let (mut free, mut total, mut total_free) = (0u64, 0u64, 0u64);
            unsafe {
                if GetVolumeInformationW(
                    root_w.as_ptr(),
                    vol_buf.as_mut_ptr(),
                    vol_buf.len() as u32,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    0,
                ) != 0
                {
                    drive.label = wide_buf_to_string(&vol_buf);
                }
                if GetDiskFreeSpaceExW(root_w.as_ptr(), &mut free, &mut total, &mut total_free) != 0 {
                    drive.free_bytes = free;
                    drive.total_bytes = total;
                }
            }
        }
        drives
    }

    fn current_user_sid() -> Option<String> {
        unsafe {
            let mut token: isize = 0;
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return None;
            }
            let mut buf = [0u8; 256];
            let mut needed = 0u32;
            let ok = GetTokenInformation(
                token,
                TOKEN_USER_CLASS,
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
                &mut needed,
            );
            CloseHandle(token);
            if ok == 0 {
                return None;
            }
            let user = &*(buf.as_ptr() as *const TokenUser);
            let mut sid_str_ptr: *mut u16 = ptr::null_mut();
            if ConvertSidToStringSidW(user.user.sid, &mut sid_str_ptr) == 0 || sid_str_ptr.is_null()
            {
                return None;
            }
            let mut len = 0usize;
            while *sid_str_ptr.add(len) != 0 {
                len += 1;
            }
            let sid = String::from_utf16_lossy(std::slice::from_raw_parts(sid_str_ptr, len));
            LocalFree(sid_str_ptr.cast());
            Some(sid)
        }
    }

    fn is_ntfs(root: &str) -> bool {
        let root_w = to_wide(root);
        let mut fs_buf = [0u16; 32];
        let ok = unsafe {
            GetVolumeInformationW(
                root_w.as_ptr(),
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                fs_buf.as_mut_ptr(),
                fs_buf.len() as u32,
            ) != 0
        };
        ok && wide_buf_to_string(&fs_buf).eq_ignore_ascii_case("NTFS")
    }

    fn now_filetime() -> u64 {
        let mut ft = FileTime::default();
        unsafe { GetSystemTimeAsFileTime(&mut ft) };
        ((ft.high as u64) << 32) | ft.low as u64
    }

    fn is_online_only(attrs: u32) -> bool {
        attrs
            & (FILE_ATTRIBUTE_OFFLINE
                | FILE_ATTRIBUTE_RECALL_ON_OPEN
                | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
            != 0
    }

    /// Walks `path` quickly to compute byte size and detect links/cloud-only files.
    fn measure_for_fast_recycle(path: &Path) -> Option<u64> {
        let meta = fs::symlink_metadata(path).ok()?;
        let attrs = meta.file_attributes();
        if attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 || is_online_only(attrs) {
            return None;
        }
        if !meta.is_dir() {
            return Some(meta.len());
        }
        let mut total = 0u64;
        let mut stack = vec![path.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let rd = fs::read_dir(&dir).ok()?;
            for entry in rd.flatten() {
                let m = entry.metadata().ok()?;
                let a = m.file_attributes();
                if a & FILE_ATTRIBUTE_REPARSE_POINT != 0 || is_online_only(a) {
                    return None;
                }
                if m.is_dir() {
                    stack.push(entry.path());
                } else {
                    total = total.saturating_add(m.len());
                }
            }
        }
        Some(total)
    }

    fn random_six(seed: u64) -> String {
        const ALPHABET: &[u8; 36] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
        let mut n = seed;
        (0..6)
            .map(|_| {
                let ch = ALPHABET[(n % 36) as usize] as char;
                n /= 36;
                ch
            })
            .collect()
    }

    /// Fast NTFS Recycle Bin move: renames directly into `X:\$Recycle.Bin\<SID>` and writes `$I`.
    /// Returns `Ok(true)` if handled, `Ok(false)` to fall back to `SHFileOperationW`.
    fn try_fast_recycle_ntfs(path: &Path) -> bool {
        let full = path.to_string_lossy();
        let clean = full.strip_prefix(r"\\?\").unwrap_or(&full);
        let bytes = clean.as_bytes();
        if !(bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\')
        {
            return false;
        }
        let root = format!("{}:\\", (bytes[0] as char).to_ascii_uppercase());
        let root_w = to_wide(&root);
        if unsafe { GetDriveTypeW(root_w.as_ptr()) } != DRIVE_FIXED || !is_ntfs(&root) {
            return false;
        }
        let Some(sid) = current_user_sid() else {
            return false;
        };
        let bin_dir = PathBuf::from(&root).join("$Recycle.Bin").join(sid);
        if !bin_dir.is_dir() {
            return false;
        }
        let Some(size) = measure_for_fast_recycle(path) else {
            return false;
        };

        let ft = now_filetime();
        let seq = RECYCLE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let (mut r_path, mut i_path) = (PathBuf::new(), PathBuf::new());
        let mut found = false;
        for attempt in 0..8u64 {
            let six = random_six(ft ^ (seq.wrapping_mul(2654435761)) ^ attempt.wrapping_mul(97));
            let (r_name, i_name) = recycle_bin_names(path, &six);
            let rp = bin_dir.join(r_name);
            let ip = bin_dir.join(i_name);
            if !rp.exists() && !ip.exists() {
                r_path = rp;
                i_path = ip;
                found = true;
                break;
            }
        }
        if !found {
            return false;
        }

        let info = recycle_info_bytes(size, ft, clean);
        if fs::write(&i_path, &info).is_err() {
            return false;
        }

        let src_w = path_to_wide(path);
        let dst_w = path_to_wide(&r_path);
        if unsafe { MoveFileExW(src_w.as_ptr(), dst_w.as_ptr(), 0) } == 0 {
            let _ = fs::remove_file(&i_path);
            return false;
        }
        true
    }

    pub fn move_to_recycle_bin(path: &Path) -> io::Result<()> {
        let path = &real_location(path);
        if !has_recycle_bin(path) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "This drive has no Recycle Bin. Nothing was deleted; use Shift+F8 to delete permanently",
            ));
        }
        if try_fast_recycle_ntfs(path) {
            return Ok(());
        }
        // Fallback: Windows Shell API (double-NUL terminated UTF-16 path).
        let mut from_w: Vec<u16> = path.as_os_str().encode_wide().collect();
        from_w.push(0);
        from_w.push(0);

        let mut op = ShFileOpStructW {
            hwnd: 0,
            w_func: FO_DELETE,
            p_from: from_w.as_ptr(),
            p_to: ptr::null(),
            // WANTNUKEWARNING: ask first if the item is too big for the bin or the bin is off.
            f_flags: FOF_ALLOWUNDO
                | FOF_NOCONFIRMATION
                | FOF_SILENT
                | FOF_NOERRORUI
                | FOF_WANTNUKEWARNING,
            f_any_operations_aborted: 0,
            h_name_mappings: ptr::null_mut(),
            lpsz_progress_title: ptr::null(),
        };

        let code = unsafe {
            // The shell needs COM on the calling thread; repeated calls are harmless.
            CoInitializeEx(ptr::null_mut(), COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            SHFileOperationW(&mut op)
        };
        if code != 0 || op.f_any_operations_aborted != 0 {
            return Err(io::Error::other(format!(
                "Recycle Bin failed (code {code})"
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_sizes_nicely() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1024), "1.0 KB");
        assert_eq!(format_size(1024 * 1024), "1.0 MB");
    }

    #[test]
    fn formats_time_with_expected_shape() {
        let formatted = format_time(Some(UNIX_EPOCH));
        assert_eq!(formatted.len(), 16);
        assert!(formatted.contains('-'));
        assert!(formatted.contains(':'));
        assert_eq!(format_time(None), "");
    }

    #[test]
    fn builds_valid_recycle_bin_v2_metadata() {
        let (r_name, i_name) = recycle_bin_names(Path::new(r"C:\test\notes.txt"), "ABC123");
        assert_eq!(r_name, "$RABC123.txt");
        assert_eq!(i_name, "$IABC123.txt");

        let info = recycle_info_bytes(42, 123456, r"C:\test\notes.txt");
        assert_eq!(u64::from_le_bytes(info[0..8].try_into().unwrap()), 2);
        assert_eq!(u64::from_le_bytes(info[8..16].try_into().unwrap()), 42);
        assert_eq!(u64::from_le_bytes(info[16..24].try_into().unwrap()), 123456);
    }

    #[test]
    fn detects_utf16_text_and_binary_hex() {
        let mut utf16_le = vec![0xFF, 0xFE];
        for ch in "Hello UTF-16".encode_utf16() {
            utf16_le.extend_from_slice(&ch.to_le_bytes());
        }
        let base = std::env::temp_dir().join(format!("rust_cmd_enc_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let p16 = base.join("utf16.txt");
        fs::write(&p16, &utf16_le).unwrap();
        let preview = read_text_preview(&p16, 1024).unwrap();
        assert!(!preview.is_binary);
        assert_eq!(preview.encoding, "UTF-16 LE");
        assert_eq!(preview.content, "Hello UTF-16");

        let pbin = base.join("data.bin");
        fs::write(&pbin, [0x89, 0x50, 0x4E, 0x47, 0x00, 0x01, 0x02]).unwrap();
        let bprev = read_text_preview(&pbin, 1024).unwrap();
        assert!(bprev.is_binary);
        assert_eq!(bprev.encoding, "HEX");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn creates_copies_moves_and_removes_entries() {
        let base = std::env::temp_dir().join(format!("rust_commander_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let src_dir = create_dir(&base, "src").unwrap();
        let dst_dir = create_dir(&base, "dst").unwrap();
        let file = src_dir.join("hello.txt");
        fs::write(&file, "hej rust").unwrap();

        let copied = copy_recursive(&file, &dst_dir).unwrap();
        assert!(copied.exists());
        assert_eq!(fs::read_to_string(&copied).unwrap(), "hej rust");

        let renamed = rename_entry(&copied, "hej.txt").unwrap();
        assert!(renamed.exists());

        let moved_dir = create_dir(&base, "moved").unwrap();
        let moved = move_entry(&renamed, &moved_dir).unwrap();
        assert!(moved.exists());
        assert!(!renamed.exists());

        let preview = read_text_preview(&moved, 100).unwrap();
        assert_eq!(preview.content, "hej rust");
        assert!(!preview.truncated);
        assert!(!preview.is_binary);

        remove_entry(&base).unwrap();
        assert!(!base.exists());
    }

    #[test]
    fn rename_never_replaces_another_file() {
        let base = std::env::temp_dir().join(format!("rust_cmd_rename_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("sub")).unwrap();
        let (a, b) = (base.join("a.txt"), base.join("b.txt"));
        fs::write(&a, "A").unwrap();
        fs::write(&b, "B").unwrap();

        assert!(rename_entry(&a, "b.txt").is_err());
        assert_eq!(fs::read_to_string(&a).unwrap(), "A");
        assert_eq!(fs::read_to_string(&b).unwrap(), "B");

        for bad in [r"sub\a.txt", "sub/a.txt", "b.txt:stream", ".."] {
            assert!(rename_entry(&a, bad).is_err(), "{bad} was accepted");
        }
        assert!(a.exists());

        // Changing only the case is still allowed.
        rename_entry(&a, "A.TXT").unwrap();
        let names: Vec<_> = fs::read_dir(&base)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names.contains(&"A.TXT".to_string()));

        // Paths beyond the classic 260 character limit keep working.
        let deep = base.join("d".repeat(120)).join("e".repeat(120));
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("long.txt"), "L").unwrap();
        let renamed = rename_entry(&deep.join("long.txt"), "longer.txt").unwrap();
        assert_eq!(fs::read_to_string(renamed).unwrap(), "L");

        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(windows)]
    #[test]
    fn resolves_destinations_against_the_visible_folder() {
        let base = Path::new(r"C:\work");
        let ok = |s: &str| resolve_destination(s, base).unwrap();
        assert!(resolve_destination("", base).is_err());
        assert!(resolve_destination("   ", base).is_err());
        assert!(resolve_destination("D:photos", base).is_err());
        assert_eq!(ok("photos"), Path::new(r"C:\work\photos"));
        assert_eq!(ok(r"..\other"), Path::new(r"C:\other"));
        assert_eq!(ok("D:"), Path::new(r"D:\"));
        assert_eq!(ok(r" D:\x "), Path::new(r"D:\x"));
        assert_eq!(ok(r"\\nas\share\x"), Path::new(r"\\nas\share\x"));
    }

    #[cfg(windows)]
    #[test]
    fn network_paths_have_no_recycle_bin() {
        assert!(!win::has_recycle_bin(Path::new(r"\\nas\share\file.txt")));
        assert!(!win::has_recycle_bin(Path::new(r"\\?\UNC\nas\share\file.txt")));
        assert!(!win::has_recycle_bin(Path::new("file.txt")));
    }

    /// The file is missing on purpose, so nothing opens on screen. With `cmd /C start` this
    /// reported success and ran the `md` command hidden in the name.
    #[cfg(windows)]
    #[test]
    fn opening_a_crafted_name_runs_nothing_and_reports_errors() {
        let marker = format!("rc_injected_{}", std::process::id());
        let crafted = std::env::temp_dir().join(format!("a&md,{marker}&rem.txt"));
        let err = open_with_default_app(&crafted).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert!(!Path::new(&marker).exists());
    }

    #[cfg(windows)]
    #[test]
    fn lists_links_and_hidden_files_and_never_deletes_through_links() {
        let base = std::env::temp_dir().join(format!("rust_cmd_links_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let real = base.join("real");
        let holder = base.join("holder");
        fs::create_dir_all(&real).unwrap();
        fs::create_dir_all(holder.join("sub")).unwrap();
        fs::write(real.join("keep.txt"), "k").unwrap();
        fs::write(holder.join("secret.txt"), "s").unwrap();
        let run = |cmd: &mut Command| assert!(cmd.output().unwrap().status.success());
        run(Command::new("cmd").args(["/C", "mklink", "/J"]).arg(holder.join("link")).arg(&real));
        run(Command::new("attrib").args(["+h", "+r"]).arg(holder.join("secret.txt")));
        run(Command::new("attrib").arg("+r").arg(holder.join("sub")));

        let entries = read_dir_entries(&holder).unwrap();
        let find = |name: &str| entries.iter().find(|e| e.name == name).unwrap();
        assert!(find("link").is_dir && find("link").is_link);
        assert!(find("sub").is_dir && !find("sub").is_link);
        assert!(find("secret.txt").is_hidden && !find("sub").is_hidden);

        // Stopping early leaves the rest in place.
        assert!(remove_tree(&holder, &|_| false).is_err());
        assert!(holder.join("secret.txt").exists());

        // Read-only items are deleted, and the folder behind the link is untouched.
        remove_entry(&holder).unwrap();
        assert!(!holder.exists());
        assert!(real.join("keep.txt").exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn quick_drive_list_matches_the_detailed_one() {
        let roots = |list: Vec<DriveInfo>| list.into_iter().map(|d| d.root).collect::<Vec<_>>();
        assert!(!list_drives().is_empty());
        // Other tests add and remove a `subst` letter, so only check the system drive.
        let system = list_drives().into_iter().find(|d| d.is_fixed).unwrap().root;
        assert!(roots(available_drives()).contains(&system));
    }
}
