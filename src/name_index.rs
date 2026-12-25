//! Compact string-interned file name index inspired by `rustyfiles`'s `nameindex.rs` (MIT).
//!
//! - Stores each distinct file/folder name **once** in `names` (most names repeat across a drive).
//! - Each entry holds only `(parent_id, name_id, is_dir, size)` so large trees stay small in RAM.
//! - Walks drives on a background thread (skipping reparse points/junctions and noisy cache folders).
//! - Matches each **unique name** once per search query using `filter::NameFilter` (`*.rs`, `ext:pdf`, `-ext:tmp`).
//! - Persists to a simple binary cache file so subsequent launches load instantly.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::filter::NameFilter;

const NONE: u32 = u32::MAX;
const CACHE_MAGIC: &[u8; 8] = b"RCIDX002";

/// Entry size in the cache file: parent, name, folder flag, size and root.
const ENTRY_BYTES: u64 = 4 + 4 + 1 + 8 + 2;

const SKIP_DIRS: &[&str] = &[
    "$recycle.bin",
    "system volume information",
    "node_modules",
    ".git",
    "winsxs",
    "__pycache__",
];

#[derive(Clone, Debug)]
pub struct SearchHit {
    pub path: PathBuf,
    pub parent_dir: PathBuf,
    #[cfg_attr(not(test), allow(dead_code))]
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
}

#[derive(Clone, Debug)]
pub struct NameIndex {
    names: Vec<String>,
    parent: Vec<u32>,
    name_id: Vec<u32>,
    is_dir: Vec<bool>,
    size: Vec<u64>,
    roots: Vec<PathBuf>,
    root_of_entry: Vec<u16>,
    /// When the index was built, in seconds since 1970.
    built_at: u64,
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

impl NameIndex {
    pub fn len(&self) -> usize {
        self.name_id.len()
    }

    /// Seconds since the index was built.
    pub fn age_secs(&self) -> u64 {
        unix_now().saturating_sub(self.built_at)
    }

    pub fn unique_names(&self) -> usize {
        self.names.len()
    }

    /// Searches the index by matching each **distinct name** once, then collecting up to `limit` hits.
    pub fn search(&self, query: &str, limit: usize) -> Vec<SearchHit> {
        let filter = NameFilter::parse(query);
        if filter.is_empty() || self.names.is_empty() {
            return Vec::new();
        }

        // Match every unique name only once (big speedup on drives with millions of files).
        let name_matches: Vec<bool> = self.names.iter().map(|n| filter.matches(n)).collect();

        let mut hits = Vec::with_capacity(limit.min(64));
        for idx in 0..self.name_id.len() {
            let nid = self.name_id[idx] as usize;
            if !name_matches[nid] {
                continue;
            }
            if let Some(hit) = self.build_hit(idx) {
                hits.push(hit);
                if hits.len() >= limit {
                    break;
                }
            }
        }
        hits
    }

    fn build_hit(&self, idx: usize) -> Option<SearchHit> {
        let nid = *self.name_id.get(idx)? as usize;
        let name = self.names.get(nid)?.clone();
        let is_dir = self.is_dir[idx];
        let size = self.size[idx];
        let root_idx = *self.root_of_entry.get(idx)? as usize;
        let root = self.roots.get(root_idx)?;

        // Walk parent pointers upward to reconstruct full path.
        let mut parts: Vec<&str> = Vec::new();
        let mut cur = self.parent[idx];
        let mut guard = 0usize;
        while cur != NONE && guard < 128 {
            let p_idx = cur as usize;
            let pnid = self.name_id[p_idx] as usize;
            parts.push(&self.names[pnid]);
            cur = self.parent[p_idx];
            guard += 1;
        }
        let mut parent_dir = root.clone();
        for part in parts.into_iter().rev() {
            parent_dir.push(part);
        }
        let path = parent_dir.join(&name);

        Some(SearchHit {
            path,
            parent_dir,
            name,
            is_dir,
            size,
        })
    }

    /// Saves the index to a compact binary cache file.
    pub fn save_to_file(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        // Write to a private name first, so a crash or a second window never leaves a mixed file.
        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        let result = self.write_to(&temp).and_then(|()| fs::rename(&temp, path));
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result
    }

    fn write_to(&self, path: &Path) -> io::Result<()> {
        let mut w = BufWriter::new(File::create(path)?);
        w.write_all(CACHE_MAGIC)?;
        w.write_all(&self.built_at.to_le_bytes())?;

        w.write_all(&(self.roots.len() as u32).to_le_bytes())?;
        for root in &self.roots {
            let bytes = root.to_string_lossy().into_owned().into_bytes();
            w.write_all(&(bytes.len() as u32).to_le_bytes())?;
            w.write_all(&bytes)?;
        }

        w.write_all(&(self.names.len() as u32).to_le_bytes())?;
        for name in &self.names {
            let bytes = name.as_bytes();
            w.write_all(&(bytes.len() as u32).to_le_bytes())?;
            w.write_all(bytes)?;
        }

        let count = self.len() as u32;
        w.write_all(&count.to_le_bytes())?;
        for i in 0..self.len() {
            w.write_all(&self.parent[i].to_le_bytes())?;
            w.write_all(&self.name_id[i].to_le_bytes())?;
            w.write_all(&[u8::from(self.is_dir[i])])?;
            w.write_all(&self.size[i].to_le_bytes())?;
            w.write_all(&self.root_of_entry[i].to_le_bytes())?;
        }
        w.flush()
    }

    /// Loads a previously saved cache file if valid.
    pub fn load_from_file(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let file_len = file.metadata()?.len();
        let mut r = BufReader::new(file);
        let mut magic = [0u8; 8];
        r.read_exact(&mut magic)?;
        if &magic != CACHE_MAGIC {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid index cache header",
            ));
        }

        let built_at = read_u64(&mut r)?;
        let root_count = read_count(&mut r, 4, file_len)?;
        let mut roots = Vec::with_capacity(root_count);
        for _ in 0..root_count {
            roots.push(PathBuf::from(read_string(&mut r, file_len)?));
        }

        let name_count = read_count(&mut r, 4, file_len)?;
        let mut names = Vec::with_capacity(name_count);
        for _ in 0..name_count {
            names.push(read_string(&mut r, file_len)?);
        }

        let entry_count = read_count(&mut r, ENTRY_BYTES, file_len)?;
        let mut parent = Vec::with_capacity(entry_count);
        let mut name_id = Vec::with_capacity(entry_count);
        let mut is_dir = Vec::with_capacity(entry_count);
        let mut size = Vec::with_capacity(entry_count);
        let mut root_of_entry = Vec::with_capacity(entry_count);

        for idx in 0..entry_count {
            // A folder is always stored before its contents, which also rules out loops.
            let parent_id = read_u32(&mut r)?;
            let name = read_u32(&mut r)?;
            if (parent_id != NONE && parent_id as usize >= idx) || name as usize >= name_count {
                return Err(damaged());
            }
            parent.push(parent_id);
            name_id.push(name);
            let mut flag = [0u8; 1];
            r.read_exact(&mut flag)?;
            is_dir.push(flag[0] != 0);
            size.push(read_u64(&mut r)?);
            let root = read_u16(&mut r)?;
            if root as usize >= root_count {
                return Err(damaged());
            }
            root_of_entry.push(root);
        }

        Ok(Self {
            names,
            parent,
            name_id,
            is_dir,
            size,
            roots,
            root_of_entry,
            built_at,
        })
    }
}

/// Progress handle exposed while building the index on a background thread.
pub struct IndexProgress {
    pub entries_seen: AtomicUsize,
    pub dirs_seen: AtomicUsize,
    pub cancel: AtomicBool,
    pub done: AtomicBool,
}

impl IndexProgress {
    pub fn new() -> Self {
        Self {
            entries_seen: AtomicUsize::new(0),
            dirs_seen: AtomicUsize::new(0),
            cancel: AtomicBool::new(false),
            done: AtomicBool::new(false),
        }
    }
}

/// Default location for the persisted name index cache.
pub fn default_cache_path() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .map(|p| p.join("Rust Commander").join("name_index.bin"))
}

/// Spawns a background thread that walks `roots` and builds a compact `NameIndex`.
/// Saves the finished index to `cache_path` (if provided).
pub fn spawn_build_index(
    roots: Vec<PathBuf>,
    cache_path: Option<PathBuf>,
) -> (Arc<IndexProgress>, std::sync::mpsc::Receiver<NameIndex>) {
    let progress = Arc::new(IndexProgress::new());
    let (tx, rx) = std::sync::mpsc::channel();
    let p = Arc::clone(&progress);

    thread::spawn(move || {
        let index = build_index(&roots, &p);
        if !p.cancel.load(Ordering::Relaxed) {
            if let Some(path) = cache_path {
                let _ = index.save_to_file(&path);
            }
            let _ = tx.send(index);
        }
        p.done.store(true, Ordering::Release);
    });

    (progress, rx)
}

/// Builds a `NameIndex` synchronously (called from `spawn_build_index` and unit tests).
pub fn build_index(roots: &[PathBuf], progress: &IndexProgress) -> NameIndex {
    let mut names: Vec<String> = Vec::new();
    let mut name_map: HashMap<String, u32> = HashMap::new();
    let mut parent: Vec<u32> = Vec::new();
    let mut name_id: Vec<u32> = Vec::new();
    let mut is_dir: Vec<bool> = Vec::new();
    let mut size: Vec<u64> = Vec::new();
    let mut root_of_entry: Vec<u16> = Vec::new();

    let mut intern = |name: String| -> u32 {
        if let Some(&id) = name_map.get(&name) {
            return id;
        }
        let id = names.len() as u32;
        name_map.insert(name.clone(), id);
        names.push(name);
        id
    };

    for (root_idx, root) in roots.iter().enumerate() {
        if progress.cancel.load(Ordering::Relaxed) {
            break;
        }
        let root_u16 = root_idx as u16;
        let mut stack: Vec<(PathBuf, u32)> = vec![(root.clone(), NONE)];

        while let Some((dir, parent_id)) = stack.pop() {
            if progress.cancel.load(Ordering::Relaxed) {
                break;
            }
            progress.dirs_seen.fetch_add(1, Ordering::Relaxed);

            let Ok(rd) = fs::read_dir(&dir) else { continue };
            for entry in rd.flatten() {
                let raw_name = entry.file_name().to_string_lossy().into_owned();
                let Ok(file_type) = entry.file_type() else {
                    continue;
                };
                // Never follow symlinks / junctions during indexing (prevents loops).
                if file_type.is_symlink() || is_reparse_point(&entry) {
                    continue;
                }
                let dir_flag = file_type.is_dir();
                if dir_flag && SKIP_DIRS.iter().any(|s| raw_name.eq_ignore_ascii_case(s)) {
                    continue;
                }
                let entry_size = if dir_flag {
                    0
                } else {
                    entry.metadata().map(|m| m.len()).unwrap_or(0)
                };

                let nid = intern(raw_name);
                let id = name_id.len() as u32;
                parent.push(parent_id);
                name_id.push(nid);
                is_dir.push(dir_flag);
                size.push(entry_size);
                root_of_entry.push(root_u16);
                progress.entries_seen.fetch_add(1, Ordering::Relaxed);

                if dir_flag {
                    stack.push((entry.path(), id));
                }
            }
        }
    }

    NameIndex {
        names,
        parent,
        name_id,
        is_dir,
        size,
        roots: roots.to_vec(),
        root_of_entry,
        built_at: unix_now(),
    }
}

fn is_reparse_point(entry: &fs::DirEntry) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        entry
            .metadata()
            .map(|m| m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
            .unwrap_or(false)
    }
    #[cfg(not(windows))]
    {
        let _ = entry;
        false
    }
}

fn damaged() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Damaged index cache")
}

/// Reads an item count and rejects one that could not fit in the file, before memory is
/// reserved for it.
fn read_count(r: &mut impl Read, min_item_bytes: u64, file_len: u64) -> io::Result<usize> {
    let count = read_u32(r)?;
    if u64::from(count) * min_item_bytes > file_len {
        return Err(damaged());
    }
    Ok(count as usize)
}

fn read_u32(r: &mut impl Read) -> io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn read_u64(r: &mut impl Read) -> io::Result<u64> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b)?;
    Ok(u64::from_le_bytes(b))
}

fn read_u16(r: &mut impl Read) -> io::Result<u16> {
    let mut b = [0u8; 2];
    r.read_exact(&mut b)?;
    Ok(u16::from_le_bytes(b))
}

fn read_string(r: &mut impl Read, file_len: u64) -> io::Result<String> {
    let len = read_count(r, 1, file_len)?;
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    String::from_utf8(buf).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexes_searches_and_roundtrips_cache() {
        let base = std::env::temp_dir().join(format!("rust_cmd_index_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("docs")).unwrap();
        fs::create_dir_all(base.join("src")).unwrap();
        fs::write(base.join("docs").join("report.pdf"), "pdf").unwrap();
        fs::write(base.join("src").join("report.rs"), "fn main() {}").unwrap();
        fs::write(base.join("src").join("lib.rs"), "pub fn x() {}").unwrap();

        let p = IndexProgress::new();
        let idx = build_index(std::slice::from_ref(&base), &p);
        assert!(idx.len() >= 5);

        let pdfs = idx.search("report ext:pdf", 50);
        assert_eq!(pdfs.len(), 1);
        assert_eq!(pdfs[0].name, "report.pdf");
        assert_eq!(pdfs[0].parent_dir, base.join("docs"));

        let cache = base.join("cache.bin");
        idx.save_to_file(&cache).unwrap();
        let loaded = NameIndex::load_from_file(&cache).unwrap();
        assert_eq!(loaded.len(), idx.len());
        assert_eq!(loaded.search("*.rs", 50).len(), 2);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn damaged_caches_are_rejected_without_crashing() {
        let base = std::env::temp_dir().join(format!("rust_cmd_badidx_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("docs")).unwrap();
        fs::write(base.join("docs").join("a.txt"), "a").unwrap();
        let idx = build_index(std::slice::from_ref(&base), &IndexProgress::new());
        let cache = base.join("cache.bin");
        idx.save_to_file(&cache).unwrap();
        assert!(NameIndex::load_from_file(&cache).unwrap().age_secs() < 60);

        // Overwrite every position with extreme and small wrong values, and cut the file short.
        let good = fs::read(&cache).unwrap();
        for pos in 0..good.len() - 3 {
            for value in [u32::MAX, u32::MAX - 1, 7] {
                let mut bad = good.clone();
                bad[pos..pos + 4].copy_from_slice(&value.to_le_bytes());
                fs::write(&cache, &bad).unwrap();
                if let Ok(loaded) = NameIndex::load_from_file(&cache) {
                    loaded.search("*", 50);
                }
            }
            fs::write(&cache, &good[..pos]).unwrap();
            assert!(NameIndex::load_from_file(&cache).is_err());
        }
        let _ = fs::remove_dir_all(&base);
    }
}
