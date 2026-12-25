//! Multi-threaded background copy / move engine inspired by `rustyfiles`'s `fastcopy.rs` (MIT).
//!
//! - Runs completely off the UI thread so the window never freezes.
//! - Uses instant `fs::rename` for moves on the same volume; cross-volume moves copy + verify size + remove source.
//! - Copies large files first so they set the pace while worker threads fill gaps with small files.
//! - Supports `Replace` (atomic temp-file swap so a failed copy never corrupts an existing file),
//!   `Skip`, and `KeepBoth` (`file (1).ext`, `file (2).ext`, ...).
//! - Exposes live progress, speed (bytes/sec), error summary, and cancellation via `Arc<CopyProgress>`.

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use crate::file_ops;

const COPY_BUF_SIZE: usize = 1024 * 1024; // 1 MB buffered chunks for throughput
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
}

#[derive(Clone, Debug)]
struct Job {
    src: PathBuf,
    dst: PathBuf,
    size: u64,
    is_rename: bool,
    is_move: bool,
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

/// Starts a copy or move job on a background thread and returns its progress handle immediately.
pub fn spawn_transfer(
    op: TransferOp,
    sources: Vec<PathBuf>,
    dst_dir: PathBuf,
    conflict: ConflictMode,
) -> Arc<CopyProgress> {
    let progress = Arc::new(CopyProgress::new(op));
    let p = Arc::clone(&progress);
    thread::spawn(move || {
        run_transfer(&sources, &dst_dir, op, conflict, &p);
        p.done.store(true, Ordering::Relaxed);
    });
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
    if let Err(err) = fs::create_dir_all(dst_dir) {
        progress.record_error(format!("{}: {err}", dst_dir.display()));
        return;
    }

    let mut jobs: Vec<Job> = Vec::new();
    let mut empty_dirs: Vec<PathBuf> = Vec::new();
    let mut dirs_to_remove: Vec<PathBuf> = Vec::new();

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

        if src == &target {
            if conflict == ConflictMode::Skip {
                progress.skipped.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            if conflict == ConflictMode::Replace {
                progress.skipped.fetch_add(1, Ordering::Relaxed);
                continue;
            }
        }

        let target = resolve_conflict_path(&target, src.is_dir(), conflict);
        let Some(target) = target else {
            progress.skipped.fetch_add(1, Ordering::Relaxed);
            continue;
        };

        // Fast path for moves on the same drive: plan a single rename job per top-level item.
        if op == TransferOp::Move && same_volume(src, dst_dir) {
            let size = fs::symlink_metadata(src).map(|m| m.len()).unwrap_or(0);
            jobs.push(Job {
                src: src.clone(),
                dst: target,
                size,
                is_rename: true,
                is_move: true,
            });
            continue;
        }

        if src.is_dir() {
            collect_dir_jobs(
                src,
                &target,
                op == TransferOp::Move,
                conflict,
                &mut jobs,
                &mut empty_dirs,
                &mut dirs_to_remove,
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
                let mut buf = vec![0u8; COPY_BUF_SIZE];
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
                        fs::rename(&job.src, &job.dst).map(|()| {
                            progress.bytes_done.fetch_add(job.size, Ordering::Relaxed);
                        })
                    } else {
                        copy_file_atomic(&job.src, &job.dst, &mut buf, progress).and_then(
                            |written| {
                                if job.is_move {
                                    // Only delete the source after the copied file size checks out.
                                    let dst_len = fs::metadata(&job.dst).map(|m| m.len()).unwrap_or(0);
                                    if dst_len == written {
                                        fs::remove_file(&job.src)?;
                                    } else {
                                        return Err(io::Error::other(
                                            "Copied file size mismatch; source kept",
                                        ));
                                    }
                                }
                                Ok(())
                            },
                        )
                    };

                    if let Err(err) = res {
                        progress.record_error(format!("{}: {err}", job.src.display()));
                    }
                    progress.files_done.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
    });

    // Clean up empty source directories bottom-up after a cross-volume move.
    if op == TransferOp::Move && !progress.is_cancelled() && progress.errors.load(Ordering::Relaxed) == 0
    {
        dirs_to_remove.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
        for dir in dirs_to_remove {
            let _ = fs::remove_dir(dir);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_dir_jobs(
    src_root: &Path,
    dst_root: &Path,
    is_move: bool,
    conflict: ConflictMode,
    jobs: &mut Vec<Job>,
    dirs_to_create: &mut Vec<PathBuf>,
    dirs_to_remove: &mut Vec<PathBuf>,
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
                stack.push((child_src, child_dst));
            } else {
                let Some(final_dst) = resolve_conflict_path(&child_dst, false, conflict) else {
                    progress.skipped.fetch_add(1, Ordering::Relaxed);
                    continue;
                };
                jobs.push(Job {
                    src: child_src,
                    dst: final_dst,
                    size: meta.len(),
                    is_rename: false,
                    is_move,
                });
            }
        }
    }
}

/// Copies a single file to a temp sibling and swaps it in when complete so a failed or
/// cancelled transfer never leaves behind a half-written destination file.
fn copy_file_atomic(
    src: &Path,
    dst: &Path,
    buf: &mut [u8],
    progress: &CopyProgress,
) -> io::Result<u64> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }

    let replacing = dst.exists();
    let temp_path = if replacing {
        let mut name = dst.file_name().unwrap_or_default().to_os_string();
        name.push(format!(".rc_tmp_{}", std::process::id()));
        dst.with_file_name(name)
    } else {
        dst.to_path_buf()
    };

    let result = (|| -> io::Result<u64> {
        let mut reader = File::open(src)?;
        let mut writer = File::create(&temp_path)?;
        let mut copied = 0u64;

        loop {
            if progress.is_cancelled() {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "Cancelled"));
            }
            let n = reader.read(buf)?;
            if n == 0 {
                break;
            }
            writer.write_all(&buf[..n])?;
            copied += n as u64;
            progress.bytes_done.fetch_add(n as u64, Ordering::Relaxed);
        }
        writer.flush()?;
        drop(writer);
        if replacing {
            fs::rename(&temp_path, dst)?;
        }
        Ok(copied)
    })();

    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

/// Resolves a destination path according to `conflict`. Returns `None` if the item should be skipped.
fn resolve_conflict_path(dst: &Path, is_dir: bool, conflict: ConflictMode) -> Option<PathBuf> {
    if !dst.exists() {
        return Some(dst.to_path_buf());
    }
    match conflict {
        ConflictMode::Replace => Some(dst.to_path_buf()),
        ConflictMode::Skip => {
            if is_dir && dst.is_dir() {
                Some(dst.to_path_buf())
            } else {
                None
            }
        }
        ConflictMode::KeepBoth => {
            if is_dir && dst.is_dir() {
                return Some(dst.to_path_buf());
            }
            Some(unique_numbered_path(dst))
        }
    }
}

/// Finds an unused sibling name like `notes (1).txt`, `notes (2).txt`, ...
pub fn unique_numbered_path(path: &Path) -> PathBuf {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();

    for n in 1..10_000u32 {
        let candidate = parent.join(format!("{stem} ({n}){ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    path.to_path_buf()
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
}
