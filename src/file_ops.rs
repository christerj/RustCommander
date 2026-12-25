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
}

impl DriveInfo {
    pub fn short_label(&self) -> String {
        self.root.to_string_lossy().replace('\\', "")
    }
}

/// Returns available drives using Win32 `GetLogicalDrives` (avoids stalling on
/// empty card readers or offline paths), along with volume label and free space.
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
        let is_dir = metadata
            .as_ref()
            .map(|m| m.is_dir())
            .unwrap_or_else(|| path.is_dir());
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
            size,
            modified,
        });
    }

    Ok(entries)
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
    let parent = src
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Missing parent folder"))?;
    let dst = parent.join(trimmed);
    fs::rename(src, &dst)?;
    Ok(dst)
}

/// Permanently removes a file or directory tree.
pub fn remove_entry(path: &Path) -> io::Result<()> {
    if path.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

/// Moves a file or folder to the Windows Recycle Bin.
/// On fixed NTFS drives, tries a direct `$Recycle.Bin\<SID>` rename first (inspired by
/// `rustyfiles`'s `fastrecycle.rs`, MIT) for millisecond speed on huge folders, and falls
/// back to `SHFileOperationW` for cloud-only files, non-NTFS drives, or errors.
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
        Command::new("cmd")
            .args(["/C", "start", "", &path.to_string_lossy()])
            .spawn()?;
        Ok(())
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

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHFileOperationW(op: *mut ShFileOpStructW) -> i32;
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

    pub fn available_drives() -> Vec<DriveInfo> {
        let mask = unsafe { GetLogicalDrives() };
        let mut drives = Vec::new();
        for i in 0..26u8 {
            if mask & (1 << i) == 0 {
                continue;
            }
            let letter = (b'A' + i) as char;
            let root_str = format!("{letter}:\\");
            let root_w = to_wide(&root_str);
            let drive_type = unsafe { GetDriveTypeW(root_w.as_ptr()) };

            let mut vol_buf = [0u16; 128];
            let mut fs_buf = [0u16; 32];
            let has_info = unsafe {
                GetVolumeInformationW(
                    root_w.as_ptr(),
                    vol_buf.as_mut_ptr(),
                    vol_buf.len() as u32,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    fs_buf.as_mut_ptr(),
                    fs_buf.len() as u32,
                ) != 0
            };
            let label = if has_info {
                wide_buf_to_string(&vol_buf)
            } else {
                String::new()
            };

            let (mut free_bytes, mut total_bytes) = (0u64, 0u64);
            unsafe {
                let mut free_avail = 0u64;
                let mut total = 0u64;
                let mut total_free = 0u64;
                if GetDiskFreeSpaceExW(
                    root_w.as_ptr(),
                    &mut free_avail,
                    &mut total,
                    &mut total_free,
                ) != 0
                {
                    free_bytes = free_avail;
                    total_bytes = total;
                }
            }

            drives.push(DriveInfo {
                root: PathBuf::from(root_str),
                label,
                free_bytes,
                total_bytes,
                is_fixed: drive_type == DRIVE_FIXED,
            });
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
            f_flags: FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI,
            f_any_operations_aborted: 0,
            h_name_mappings: ptr::null_mut(),
            lpsz_progress_title: ptr::null(),
        };

        let code = unsafe { SHFileOperationW(&mut op) };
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
}
