//! Multi-threaded background copy / move engine inspired by `rustyfiles`'s `fastcopy.rs` (MIT).
//!
//! - Runs completely off the UI thread so the window never freezes.
//! - Uses instant `fs::rename` for moves on the same volume; cross-volume moves copy + verify size + remove source.
//! - Copies large files first so they set the pace while worker threads fill gaps with small files.
//! - Supports `Replace` (atomic temp-file swap so a failed copy never corrupts an existing file),
//!   `Skip`, and `KeepBoth` (`file (1).ext`, `file (2).ext`, ...).
//! - Exposes live progress, speed (bytes/sec), error summary, and cancellation via `Arc<CopyProgress>`.

use std::collections::{HashSet, VecDeque};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use crate::file_ops;

const MAX_WORKERS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictMode {
    Replace,
    Skip,
    KeepBoth,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferOp {
    Copy,
    Move,
    /// Permanent deletion.
    Delete,
    Recycle,
}

#[derive(Clone, Debug)]
struct Job {
    src: PathBuf,
    dst: PathBuf,
    size: u64,
    is_rename: bool,
    is_move: bool,
    /// Whether an existing destination may be replaced (only when the user chose `Replace`).
    overwrite: bool,
}

/// Destinations already promised to a job in this transfer, so two sources never share one.
#[derive(Default)]
struct ClaimedPaths(HashSet<String>);

impl ClaimedPaths {
    fn key(path: &Path) -> String {
        path.to_string_lossy().to_lowercase()
    }

    fn contains(&self, path: &Path) -> bool {
        self.0.contains(&Self::key(path))
    }

    fn insert(&mut self, path: &Path) {
        self.0.insert(Self::key(path));
    }
}

/// Shared thread-safe progress state polled by the UI every frame while a transfer runs.
pub struct CopyProgress {
    pub op: TransferOp,
    pub files_total: AtomicUsize,
    pub files_done: AtomicUsize,
    pub bytes_total: AtomicU64,
    pub bytes_done: AtomicU64,
    pub skipped: AtomicUsize,
    pub errors: AtomicUsize,
    pub cancelled: AtomicBool,
    pub done: AtomicBool,
    pub current_file: Mutex<String>,
    pub first_error: Mutex<Option<String>>,
    pub started_at: Instant,
}

impl CopyProgress {
    fn new(op: TransferOp) -> Self {
        Self {
            op,
            files_total: AtomicUsize::new(0),
            files_done: AtomicUsize::new(0),
            bytes_total: AtomicU64::new(0),
            bytes_done: AtomicU64::new(0),
            skipped: AtomicUsize::new(0),
            errors: AtomicUsize::new(0),
            cancelled: AtomicBool::new(false),
            done: AtomicBool::new(false),
            current_file: Mutex::new(String::new()),
            first_error: Mutex::new(None),
            started_at: Instant::now(),
        }
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn is_done(&self) -> bool {
        self.done.load(Ordering::Relaxed)
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    pub fn fraction(&self) -> f32 {
        let bt = self.bytes_total.load(Ordering::Relaxed);
        let bd = self.bytes_done.load(Ordering::Relaxed);
        if bt > 0 {
            (bd as f64 / bt as f64).clamp(0.0, 1.0) as f32
        } else {
            let ft = self.files_total.load(Ordering::Relaxed);
            let fd = self.files_done.load(Ordering::Relaxed);
            if ft > 0 {
                (fd as f64 / ft as f64).clamp(0.0, 1.0) as f32
            } else {
                0.0
            }
        }
    }

    pub fn speed_bps(&self) -> u64 {
        let elapsed = self.started_at.elapsed().as_secs_f64().max(0.05);
        let bd = self.bytes_done.load(Ordering::Relaxed);
        (bd as f64 / elapsed) as u64
    }

    fn record_error(&self, msg: String) {
        self.errors.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut first) = self.first_error.lock()
            && first.is_none()
        {
            *first = Some(msg);
        }
    }

    fn set_current(&self, name: &str) {
        if let Ok(mut cur) = self.current_file.lock() {
            cur.clear();
            cur.push_str(name);
        }
    }
}

/// Marks a job as done when its thread ends, even by a panic, so the app never waits forever.
struct DoneGuard(Arc<CopyProgress>);

impl Drop for DoneGuard {
    fn drop(&mut self) {
        self.0.done.store(true, Ordering::Relaxed);
    }
}

/// Deletes or recycles `targets` on a background thread.
pub fn spawn_delete(targets: Vec<PathBuf>, permanent: bool) -> Arc<CopyProgress> {
    let op = if permanent { TransferOp::Delete } else { TransferOp::Recycle };
    let progress = Arc::new(CopyProgress::new(op));
    let guard = DoneGuard(Arc::clone(&progress));
    thread::spawn(move || run_delete(&targets, permanent, &guard.0));
    progress
}

fn run_delete(targets: &[PathBuf], permanent: bool, progress: &CopyProgress) {
    progress.files_total.store(targets.len(), Ordering::Relaxed);
    let show = |path: &Path| {
        if let Some(name) = path.file_name() {
            progress.set_current(&name.to_string_lossy());
        }
        !progress.is_cancelled()
    };
    for target in targets {
        if !show(target) {
            return;
        }
        let result = if permanent {
            file_ops::remove_tree(target, &show)
        } else {
            file_ops::move_to_recycle_bin(target)
        };
        if let Err(err) = result {
            if err.kind() == io::ErrorKind::Interrupted {
                return;
            }
            progress.record_error(format!("{}: {err}", target.display()));
        }
        progress.files_done.fetch_add(1, Ordering::Relaxed);
    }
}

/// Starts a copy or move job on a background thread and returns its progress handle immediately.
pub fn spawn_transfer(
    op: TransferOp,
    sources: Vec<PathBuf>,
    dst_dir: PathBuf,
    conflict: ConflictMode,
) -> Arc<CopyProgress> {
    let progress = Arc::new(CopyProgress::new(op));
    let guard = DoneGuard(Arc::clone(&progress));
    thread::spawn(move || run_transfer(&sources, &dst_dir, op, conflict, &guard.0));
    progress
}

/// Executes a transfer synchronously (called from `spawn_transfer` and unit tests).
pub fn run_transfer(
    sources: &[PathBuf],
    dst_dir: &Path,
    op: TransferOp,
    conflict: ConflictMode,
    progress: &CopyProgress,
) {
    // A relative path would land in the process working directory, which the user never sees.
    if !dst_dir.is_absolute() {
        progress.record_error(format!(
            "Destination is not a full path: '{}'",
            dst_dir.display()
        ));
        return;
    }
    if let Err(err) = fs::create_dir_all(dst_dir) {
        progress.record_error(format!("{}: {err}", dst_dir.display()));
        return;
    }

    let mut jobs: Vec<Job> = Vec::new();
    let mut empty_dirs: Vec<PathBuf> = Vec::new();
    let mut dirs_to_remove: Vec<PathBuf> = Vec::new();
    let mut claimed = ClaimedPaths::default();

    // 1. Plan every file/rename job first so progress totals are accurate from the start.
    for src in sources {
        if progress.is_cancelled() {
            return;
        }
        if let Err(err) = file_ops::ensure_not_into_self(src, dst_dir) {
            progress.record_error(format!("{}: {err}", src.display()));
            continue;
        }
        let Some(name) = src.file_name() else {
            progress.record_error(format!("Invalid name: {}", src.display()));
            continue;
        };
        let target = dst_dir.join(name);

        let is_dir = src.is_dir();
        // Compare file identity, not path text: a mapped or `subst` drive can name the same file.
        let onto_itself = src == &target || file_ops::is_same_file(src, &target);
        if onto_itself && (op == TransferOp::Move || conflict != ConflictMode::KeepBoth) {
            progress.skipped.fetch_add(1, Ordering::Relaxed);
            continue;
        }

        let resolved = if onto_itself {
            // Duplicating in place: a folder needs a new name too, or it would merge into itself.
            unique_numbered_path(&target, is_dir, &claimed)
        } else {
            resolve_conflict_path(&target, is_dir, conflict, &claimed)
        };
        let Some(target) = resolved else {
            progress.skipped.fetch_add(1, Ordering::Relaxed);
            continue;
        };
        claimed.insert(&target);

        // Merging into an existing folder: a link there could lead back into the source.
        let merging = is_dir && target.is_dir();
        if merging && let Err(err) = file_ops::ensure_not_into_self(src, &target) {
            progress.record_error(format!("{}: {err}", src.display()));
            continue;
        }
        let same_drive_move = op == TransferOp::Move && same_volume(src, dst_dir);

        // Fast path for moves on the same drive: plan a single rename job per top-level item.
        if same_drive_move && !merging {
            let size = fs::symlink_metadata(src).map(|m| m.len()).unwrap_or(0);
            jobs.push(Job {
                src: src.clone(),
                dst: target,
                size,
                is_rename: true,
                is_move: true,
                overwrite: conflict == ConflictMode::Replace,
            });
            continue;
        }

        // Walking into a folder link and deleting what was copied would empty the real folder.
        let is_link = fs::symlink_metadata(src).is_ok_and(|m| m.file_type().is_symlink());
        if is_dir && is_link && op == TransferOp::Move {
            progress.record_error(format!(
                "{}: folder links cannot be moved to another drive or into an existing folder",
                src.display()
            ));
            continue;
        }

        if is_dir {
            collect_dir_jobs(
                src,
                &target,
                op == TransferOp::Move,
                same_drive_move,
                conflict,
                &mut jobs,
                &mut empty_dirs,
                &mut dirs_to_remove,
                &mut claimed,
                progress,
            );
        } else {
            let size = fs::metadata(src).map(|m| m.len()).unwrap_or(0);
            jobs.push(Job {
                src: src.clone(),
                dst: target,
                size,
                is_rename: false,
                is_move: op == TransferOp::Move,
                overwrite: conflict == ConflictMode::Replace,
            });
        }
    }

    // Create destination directories before starting parallel file workers.
    for dir in &empty_dirs {
        if let Err(err) = fs::create_dir_all(dir) {
            progress.record_error(format!("{}: {err}", dir.display()));
        }
    }

    // Largest files first so big transfers start immediately while small ones fill gaps.
    jobs.sort_by(|a, b| b.size.cmp(&a.size));

    let total_bytes: u64 = jobs.iter().map(|j| j.size).sum();
    progress.files_total.store(jobs.len(), Ordering::Relaxed);
    progress.bytes_total.store(total_bytes, Ordering::Relaxed);

    if jobs.is_empty() {
        return;
    }

    let worker_count = thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(MAX_WORKERS)
        .min(jobs.len());

    let queue = Mutex::new(VecDeque::from(jobs));

    thread::scope(|s| {
        for _ in 0..worker_count {
            s.spawn(|| {
                loop {
                    if progress.is_cancelled() {
                        break;
                    }
                    let job = {
                        let Ok(mut q) = queue.lock() else { break };
                        q.pop_front()
                    };
                    let Some(job) = job else { break };

                    if let Some(name) = job.src.file_name() {
                        progress.set_current(&name.to_string_lossy());
                    }

                    let res = if job.is_rename {
                        rename_job(&job.src, &job.dst, job.overwrite).map(|()| {
                            progress.bytes_done.fetch_add(job.size, Ordering::Relaxed);
                        })
                    } else {
                        copy_file_atomic(&job.src, &job.dst, job.overwrite, progress).and_then(|()| {
                            // The copy is complete and in place, so the source can go.
                            if job.is_move { fs::remove_file(&job.src) } else { Ok(()) }
                        })
                    };

                    if let Err(err) = res {
                        progress.record_error(format!("{}: {err}", job.src.display()));
                    }
                    progress.files_done.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
    });

    // Clean up empty source directories bottom-up after moving their files one by one.
    if op == TransferOp::Move && !progress.is_cancelled() && progress.errors.load(Ordering::Relaxed) == 0
    {
        dirs_to_remove.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
        for dir in dirs_to_remove {
            let _ = fs::remove_dir(dir);
        }
    }
}

#[allow(clippy::too_many_arguments)]
/// Plans one job per file below `src_root`. With `by_rename` (a move on the same drive into an
/// existing folder) files are renamed, and subfolders that do not collide are moved whole.
fn collect_dir_jobs(
    src_root: &Path,
    dst_root: &Path,
    is_move: bool,
    by_rename: bool,
    conflict: ConflictMode,
    jobs: &mut Vec<Job>,
    dirs_to_create: &mut Vec<PathBuf>,
    dirs_to_remove: &mut Vec<PathBuf>,
    claimed: &mut ClaimedPaths,
    progress: &CopyProgress,
) {
    let mut stack = vec![(src_root.to_path_buf(), dst_root.to_path_buf())];
    while let Some((src_dir, dst_dir)) = stack.pop() {
        if progress.is_cancelled() {
            return;
        }
        dirs_to_create.push(dst_dir.clone());
        if is_move {
            dirs_to_remove.push(src_dir.clone());
        }
        let rd = match fs::read_dir(&src_dir) {
            Ok(r) => r,
            Err(err) => {
                progress.record_error(format!("{}: {err}", src_dir.display()));
                continue;
            }
        };
        for entry in rd.flatten() {
            let child_src = entry.path();
            let child_dst = dst_dir.join(entry.file_name());
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                if by_rename && !child_dst.exists() && !claimed.contains(&child_dst) {
                    claimed.insert(&child_dst);
                    jobs.push(Job {
                        src: child_src,
                        dst: child_dst,
                        size: 0,
                        is_rename: true,
                        is_move,
                        overwrite: false,
                    });
                    continue;
                }
                stack.push((child_src, child_dst));
            } else {
                let onto_itself = file_ops::is_same_file(&child_src, &child_dst)
                    && (is_move || conflict == ConflictMode::Replace);
                let resolved = if onto_itself {
                    None
                } else {
                    resolve_conflict_path(&child_dst, false, conflict, claimed)
                };
                let Some(final_dst) = resolved else {
                    progress.skipped.fetch_add(1, Ordering::Relaxed);
                    continue;
                };
                claimed.insert(&final_dst);
                jobs.push(Job {
                    src: child_src,
                    dst: final_dst,
                    size: meta.len(),
                    is_rename: by_rename,
                    is_move,
                    overwrite: conflict == ConflictMode::Replace,
                });
            }
        }
    }
}

fn rename_job(src: &Path, dst: &Path, overwrite: bool) -> io::Result<()> {
    if !overwrite {
        return file_ops::rename_no_replace(src, dst);
    }
    let result = fs::rename(src, dst);
    if !matches!(&result, Err(err) if err.kind() == io::ErrorKind::PermissionDenied) {
        return result;
    }
    // Windows refuses to replace a read-only file. The user chose Replace, so lift the flag,
    // and put it back if the file still cannot be replaced.
    let Ok(meta) = fs::symlink_metadata(dst) else {
        return result;
    };
    let original = meta.permissions();
    if !meta.is_file() || !original.readonly() {
        return result;
    }
    let mut writable = original.clone();
    #[allow(clippy::permissions_set_readonly_false)] // Windows attribute, not Unix mode bits
    writable.set_readonly(false);
    fs::set_permissions(dst, writable)?;
    fs::rename(src, dst).inspect_err(|_| {
        let _ = fs::set_permissions(dst, original);
    })
}

/// Copies a single file to a temp sibling and swaps it in when complete so a failed or
/// cancelled transfer, or a closed app, never leaves a half-written file under the real name.
fn copy_file_atomic(
    src: &Path,
    dst: &Path,
    overwrite: bool,
    progress: &CopyProgress,
) -> io::Result<()> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
    let temp_path = dst.with_file_name(format!(
        ".rc_tmp_{}_{}",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));

    let result = (|| -> io::Result<()> {
        if progress.is_cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "Cancelled"));
        }
        let size = fs::metadata(src)?.len();
        let mut counted = 0u64;
        // Extra data streams are reported too; count only up to the planned file size.
        let mut count_to = |copied: u64| {
            let copied = copied.min(size);
            progress.bytes_done.fetch_add(copied.saturating_sub(counted), Ordering::Relaxed);
            counted = counted.max(copied);
        };
        file_ops::copy_file_with_progress(src, &temp_path, &mut |copied| {
            count_to(copied);
            !progress.is_cancelled()
        })?;
        count_to(size);
        if fs::metadata(&temp_path)?.len() != fs::metadata(src)?.len() {
            return Err(io::Error::other("Copied file size mismatch; source kept"));
        }
        rename_job(&temp_path, dst, overwrite)
    })();

    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

/// Resolves a destination path according to `conflict`. Returns `None` if the item should be skipped.
fn resolve_conflict_path(
    dst: &Path,
    is_dir: bool,
    conflict: ConflictMode,
    claimed: &ClaimedPaths,
) -> Option<PathBuf> {
    let is_claimed = claimed.contains(dst);
    if !dst.exists() && !is_claimed {
        return Some(dst.to_path_buf());
    }
    match conflict {
        // Never replace a file that this same transfer is about to write.
        ConflictMode::Replace => (!is_claimed).then(|| dst.to_path_buf()),
        ConflictMode::Skip => (is_dir && dst.is_dir()).then(|| dst.to_path_buf()),
        ConflictMode::KeepBoth => {
            if is_dir && dst.is_dir() {
                return Some(dst.to_path_buf());
            }
            unique_numbered_path(dst, is_dir, claimed)
        }
    }
}

/// Finds an unused sibling name like `notes (1).txt`, or `v1.2 (1)` for folders.
/// Returns `None` rather than an existing name if every number is taken.
fn unique_numbered_path(path: &Path, is_dir: bool, claimed: &ClaimedPaths) -> Option<PathBuf> {
    let parent = path.parent()?;
    let (stem, ext) = if is_dir {
        (path.file_name()?, None)
    } else {
        (path.file_stem()?, path.extension())
    };
    (1..10_000u32)
        .map(|n| {
            let mut name = stem.to_os_string();
            name.push(format!(" ({n})"));
            if let Some(ext) = ext {
                name.push(".");
                name.push(ext);
            }
            parent.join(name)
        })
        .find(|candidate| !candidate.exists() && !claimed.contains(candidate))
}

fn same_volume(a: &Path, b: &Path) -> bool {
    let root_letter = |p: &Path| -> Option<char> {
        let s = p.to_string_lossy();
        let clean = s.strip_prefix(r"\\?\").unwrap_or(&s);
        let bytes = clean.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            Some((bytes[0] as char).to_ascii_uppercase())
        } else {
            None
        }
    };
    match (root_letter(a), root_letter(b)) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_tree_and_handles_conflicts() {
        let base = std::env::temp_dir().join(format!("rust_cmd_fastcopy_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let src = base.join("src");
        let dst = base.join("dst");
        fs::create_dir_all(src.join("nested")).unwrap();
        fs::create_dir_all(&dst).unwrap();

        fs::write(src.join("a.txt"), "hello world").unwrap();
        fs::write(src.join("nested").join("b.txt"), "nested data").unwrap();

        let p = CopyProgress::new(TransferOp::Copy);
        run_transfer(&[src.clone()], &dst, TransferOp::Copy, ConflictMode::Replace, &p);
        assert_eq!(p.errors.load(Ordering::Relaxed), 0);
        assert_eq!(
            fs::read_to_string(dst.join("src").join("nested").join("b.txt")).unwrap(),
            "nested data"
        );

        // KeepBoth creates a numbered copy for colliding files.
        let file = src.join("a.txt");
        let p2 = CopyProgress::new(TransferOp::Copy);
        let target_dir = dst.join("src");
        run_transfer(
            &[file.clone()],
            &target_dir,
            TransferOp::Copy,
            ConflictMode::KeepBoth,
            &p2,
        );
        assert!(target_dir.join("a (1).txt").exists());

        // Skip leaves existing content intact.
        fs::write(&file, "new content").unwrap();
        let p3 = CopyProgress::new(TransferOp::Copy);
        run_transfer(
            &[file],
            &target_dir,
            TransferOp::Copy,
            ConflictMode::Skip,
            &p3,
        );
        assert_eq!(
            fs::read_to_string(target_dir.join("a.txt")).unwrap(),
            "hello world"
        );
        assert_eq!(p3.skipped.load(Ordering::Relaxed), 1);

        let _ = fs::remove_dir_all(&base);
    }

    fn test_dir(name: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!("rust_cmd_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        base
    }

    fn transfer(op: TransferOp, conflict: ConflictMode, src: &[PathBuf], dst: &Path) -> CopyProgress {
        let p = CopyProgress::new(op);
        run_transfer(src, dst, op, conflict, &p);
        p
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn keep_both_never_gives_two_sources_the_same_name() {
        for op in [TransferOp::Move, TransferOp::Copy] {
            let base = test_dir(&format!("claims_{op:?}"));
            let (src, dst) = (base.join("src"), base.join("dst"));
            fs::create_dir_all(&src).unwrap();
            fs::create_dir_all(&dst).unwrap();
            fs::write(src.join("a.txt"), "A").unwrap();
            fs::write(src.join("a (1).txt"), "A1").unwrap();
            fs::write(dst.join("a.txt"), "old").unwrap();

            let sources = [src.join("a.txt"), src.join("a (1).txt")];
            let p = transfer(op, ConflictMode::KeepBoth, &sources, &dst);

            assert_eq!(p.errors.load(Ordering::Relaxed), 0);
            let mut contents: Vec<String> = names(&dst)
                .iter()
                .map(|n| fs::read_to_string(dst.join(n)).unwrap())
                .collect();
            contents.sort();
            assert_eq!(contents, ["A", "A1", "old"]);
            let _ = fs::remove_dir_all(&base);
        }
    }

    #[test]
    fn keep_both_duplicates_a_folder_beside_itself() {
        let base = test_dir("dup_folder");
        let proj = base.join("proj.v1");
        fs::create_dir_all(&proj).unwrap();
        fs::write(proj.join("a.txt"), "a").unwrap();

        transfer(TransferOp::Copy, ConflictMode::KeepBoth, std::slice::from_ref(&proj), &base);

        assert_eq!(names(&base), ["proj.v1", "proj.v1 (1)"]);
        assert_eq!(names(&proj), ["a.txt"]);
        assert_eq!(names(&base.join("proj.v1 (1)")), ["a.txt"]);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rejects_destinations_that_are_not_full_paths() {
        let base = test_dir("relative_dst");
        let file = base.join("f.txt");
        fs::write(&file, "x").unwrap();
        for dst in ["", "photos_rc_test"] {
            let p = transfer(TransferOp::Move, ConflictMode::Replace, std::slice::from_ref(&file), Path::new(dst));
            assert_eq!(p.errors.load(Ordering::Relaxed), 1);
            assert!(file.exists());
        }
        assert!(!Path::new("photos_rc_test").exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn copy_writes_to_a_temp_name_and_never_clobbers_without_permission() {
        let base = test_dir("temp_name");
        let (src, dst) = (base.join("src.bin"), base.join("dst.bin"));
        fs::write(&src, "new").unwrap();

        // Cancelled: neither the real name nor a temp file may remain.
        let p = CopyProgress::new(TransferOp::Copy);
        p.cancel();
        assert!(copy_file_atomic(&src, &dst, true, &p).is_err());
        assert_eq!(names(&base), ["src.bin"]);

        // A file that appeared after planning survives unless Replace was chosen.
        fs::write(&dst, "old").unwrap();
        let p = CopyProgress::new(TransferOp::Copy);
        assert!(copy_file_atomic(&src, &dst, false, &p).is_err());
        assert_eq!(fs::read_to_string(&dst).unwrap(), "old");
        copy_file_atomic(&src, &dst, true, &p).unwrap();
        assert_eq!(fs::read_to_string(&dst).unwrap(), "new");
        assert_eq!(names(&base), ["dst.bin", "src.bin"]);
        let _ = fs::remove_dir_all(&base);
    }

    /// `subst` gives one folder a second drive letter, like a mapped network drive does.
    #[cfg(windows)]
    struct SubstDrive(String);

    #[cfg(windows)]
    impl SubstDrive {
        fn new(target: &Path) -> Self {
            for letter in (b'G'..=b'Y').rev() {
                let drive = format!("{}:", letter as char);
                if !Path::new(&format!("{drive}\\")).exists()
                    && std::process::Command::new("subst")
                        .arg(&drive)
                        .arg(target)
                        .status()
                        .is_ok_and(|s| s.success())
                {
                    return Self(drive);
                }
            }
            panic!("no free drive letter for subst");
        }

        fn root(&self) -> PathBuf {
            PathBuf::from(format!("{}\\", self.0))
        }
    }

    #[cfg(windows)]
    impl Drop for SubstDrive {
        fn drop(&mut self) {
            let _ = std::process::Command::new("subst").args([&self.0, "/D"]).status();
        }
    }

    #[cfg(windows)]
    #[test]
    fn moves_across_drive_letters_never_lose_the_source() {
        let base = test_dir("alias");
        let drive = SubstDrive::new(&base);

        // The same file reached through another drive letter is skipped, not deleted.
        fs::write(base.join("only.txt"), "precious").unwrap();
        fs::create_dir_all(base.join("dir")).unwrap();
        fs::write(base.join("dir").join("in.txt"), "inside").unwrap();
        let sources = [drive.root().join("only.txt"), drive.root().join("dir")];
        for conflict in [ConflictMode::Replace, ConflictMode::Skip, ConflictMode::KeepBoth] {
            let p = transfer(TransferOp::Move, conflict, &sources, &base);
            assert_eq!(p.skipped.load(Ordering::Relaxed), 2);
            assert_eq!(names(&base), ["dir", "only.txt"]);
            assert_eq!(names(&base.join("dir")), ["in.txt"]);
        }

        // Moving a junction to another drive must not empty the folder it points to.
        let link = base.join("link");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(base.join("dir"))
            .output()
            .unwrap();
        assert!(made.status.success());
        let out = drive.root().join("out");
        let p = transfer(TransferOp::Move, ConflictMode::Replace, std::slice::from_ref(&link), &out);
        assert_eq!(p.errors.load(Ordering::Relaxed), 1);
        assert_eq!(names(&base.join("dir")), ["in.txt"]);

        // An ordinary cross-drive move still works, also for read-only files.
        let inside = base.join("dir").join("in.txt");
        let mut perms = fs::metadata(&inside).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&inside, perms).unwrap();
        let p = transfer(TransferOp::Move, ConflictMode::Replace, &[base.join("dir")], &out);
        assert_eq!(p.errors.load(Ordering::Relaxed), 0);
        assert!(!base.join("dir").exists());
        assert_eq!(names(&base.join("out").join("dir")), ["in.txt"]);

        drop(drive);
        let _ = fs::remove_dir(&link);
        let _ = file_ops::remove_entry(&base);
    }

    #[test]
    fn copies_keep_dates_attributes_and_streams() {
        let base = test_dir("dates");
        let (src, out) = (base.join("photo.jpg"), base.join("out"));
        fs::write(&src, "pixels").unwrap();
        #[cfg(windows)]
        fs::write(base.join("photo.jpg:Zone.Identifier"), "[ZoneTransfer]").unwrap();
        let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        fs::File::options().write(true).open(&src).unwrap().set_modified(old).unwrap();
        let mut perms = fs::metadata(&src).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&src, perms).unwrap();

        // The second round replaces the read-only copy made by the first.
        for _ in 0..2 {
            let p = transfer(TransferOp::Copy, ConflictMode::Replace, std::slice::from_ref(&src), &out);
            assert_eq!(p.first_error.lock().unwrap().clone(), None);
            assert_eq!(p.bytes_done.load(Ordering::Relaxed), 6);
        }
        let meta = fs::metadata(out.join("photo.jpg")).unwrap();
        assert_eq!(meta.modified().unwrap(), old);
        assert!(meta.permissions().readonly());
        #[cfg(windows)]
        assert_eq!(
            fs::read_to_string(out.join("photo.jpg:Zone.Identifier")).unwrap(),
            "[ZoneTransfer]"
        );
        assert_eq!(names(&out), ["photo.jpg"]);
        let _ = file_ops::remove_entry(&base);
    }

    #[test]
    fn same_drive_move_merges_into_an_existing_folder() {
        for (conflict, clash_dst, left) in [
            (ConflictMode::Replace, "new", false),
            (ConflictMode::Skip, "old", true),
            (ConflictMode::KeepBoth, "old", false),
        ] {
            let base = test_dir(&format!("merge_{conflict:?}"));
            let (src, dst) = (base.join("src").join("x"), base.join("dst"));
            for dir in [src.join("shared"), src.join("only_src"), dst.join("x").join("shared")] {
                fs::create_dir_all(dir).unwrap();
            }
            fs::write(src.join("shared").join("clash.txt"), "new").unwrap();
            fs::write(src.join("only_src").join("a.txt"), "a").unwrap();
            fs::write(src.join("b.txt"), "b").unwrap();
            fs::write(dst.join("x").join("shared").join("clash.txt"), "old").unwrap();
            fs::write(dst.join("x").join("mine.txt"), "mine").unwrap();

            let p = transfer(TransferOp::Move, conflict, std::slice::from_ref(&src), &dst);
            assert_eq!(p.first_error.lock().unwrap().clone(), None);

            let x = dst.join("x");
            assert_eq!(names(&x), ["b.txt", "mine.txt", "only_src", "shared"]);
            assert_eq!(names(&x.join("only_src")), ["a.txt"]);
            let clash = fs::read_to_string(x.join("shared").join("clash.txt")).unwrap();
            assert_eq!(clash, clash_dst);
            if conflict == ConflictMode::KeepBoth {
                let kept = fs::read_to_string(x.join("shared").join("clash (1).txt")).unwrap();
                assert_eq!(kept, "new");
            }
            // The source goes away, except for anything that was skipped.
            assert_eq!(src.exists(), left);
            if left {
                assert_eq!(names(&src), ["shared"]);
                assert_eq!(names(&src.join("shared")), ["clash.txt"]);
            }
            let _ = fs::remove_dir_all(&base);
        }
    }

    #[test]
    fn background_delete_reports_progress_and_can_be_cancelled() {
        let base = test_dir("delete");
        let (a, b) = (base.join("a"), base.join("b.txt"));
        fs::create_dir_all(a.join("deep")).unwrap();
        fs::write(a.join("deep").join("f.txt"), "f").unwrap();
        fs::write(&b, "b").unwrap();
        let targets = [a.clone(), base.join("missing"), b.clone()];

        let p = CopyProgress::new(TransferOp::Delete);
        p.cancel();
        run_delete(&targets, true, &p);
        assert_eq!(names(&base), ["a", "b.txt"]);

        // One failure does not stop the others.
        let p = spawn_delete(targets.to_vec(), true);
        while !p.is_done() {
            thread::sleep(std::time::Duration::from_millis(2));
        }
        assert_eq!(p.files_done.load(Ordering::Relaxed), 3);
        assert_eq!(p.errors.load(Ordering::Relaxed), 1);
        assert!(names(&base).is_empty());
        let _ = fs::remove_dir_all(&base);
    }
}
