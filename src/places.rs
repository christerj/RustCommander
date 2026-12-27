//! Favorite folders and the user's own device buttons, kept in a small text file.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaceKind {
    Favorite,
    /// A folder, typically a network share, shown as a button beside the drives.
    Device,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub name: String,
    pub path: PathBuf,
}

impl Place {
    /// An empty `name` is replaced by the last part of the path.
    pub fn new(name: &str, path: PathBuf) -> Self {
        let name = name.replace(['\t', '\r', '\n'], " ");
        let name = match name.trim() {
            "" => default_name(&path),
            name => name.to_string(),
        };
        Self { name, path }
    }
}

fn default_name(path: &Path) -> String {
    let text = path.to_string_lossy();
    let trimmed = text.trim_end_matches(['\\', '/']);
    let last = trimmed.rsplit(['\\', '/']).next().unwrap_or_default();
    if last.is_empty() { text.into_owned() } else { last.to_string() }
}

fn same_path(a: &Path, b: &Path) -> bool {
    let key = |p: &Path| p.to_string_lossy().trim_end_matches(['\\', '/']).to_lowercase();
    key(a) == key(b)
}

#[derive(Clone, Debug, Default)]
pub struct Places {
    pub favorites: Vec<Place>,
    pub devices: Vec<Place>,
    /// `None` keeps everything in memory only.
    file: Option<PathBuf>,
}

pub fn default_file() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(|p| PathBuf::from(p).join("Rust Commander").join("places.txt"))
}

impl Places {
    pub fn with_file(file: Option<PathBuf>) -> Self {
        Self { file, ..Self::default() }
    }

    fn list_mut(&mut self, kind: PlaceKind) -> &mut Vec<Place> {
        match kind {
            PlaceKind::Favorite => &mut self.favorites,
            PlaceKind::Device => &mut self.devices,
        }
    }

    /// Reads the file again, since another window may have changed it.
    pub fn reload(&mut self) -> io::Result<()> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        let text = match fs::read_to_string(file) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => String::new(),
            Err(err) => return Err(err),
        };
        self.favorites.clear();
        self.devices.clear();
        for line in text.lines() {
            let mut parts = line.splitn(3, '\t');
            let kind = match parts.next() {
                Some("favorite") => PlaceKind::Favorite,
                Some("device") => PlaceKind::Device,
                _ => continue,
            };
            if let (Some(name), Some(path)) = (parts.next(), parts.next())
                && !path.is_empty()
            {
                self.list_mut(kind).push(Place::new(name, PathBuf::from(path)));
            }
        }
        Ok(())
    }

    /// Adds a place, or renames it if the path is already listed.
    pub fn add(&mut self, kind: PlaceKind, place: Place) -> io::Result<()> {
        self.reload()?;
        let list = self.list_mut(kind);
        match list.iter_mut().find(|p| same_path(&p.path, &place.path)) {
            Some(known) => known.name = place.name,
            None => list.push(place),
        }
        self.save()
    }

    pub fn remove(&mut self, kind: PlaceKind, path: &Path) -> io::Result<()> {
        self.reload()?;
        self.list_mut(kind).retain(|p| !same_path(&p.path, path));
        self.save()
    }

    fn save(&self) -> io::Result<()> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        let mut text = String::new();
        for (kind, list) in [("favorite", &self.favorites), ("device", &self.devices)] {
            for place in list {
                text += &format!("{kind}\t{}\t{}\n", place.name, place.path.display());
            }
        }
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent)?;
        }
        let temp = file.with_extension(format!("{}.tmp", std::process::id()));
        let result = fs::write(&temp, text).and_then(|()| fs::rename(&temp, file));
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_are_shared_between_windows_and_never_wiped_by_a_read_error() {
        let dir = std::env::temp_dir().join(format!("rust_cmd_places_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let file = dir.join("places.txt");
        let mut a = Places::with_file(Some(file.clone()));
        let mut b = Places::with_file(Some(file.clone()));

        a.add(PlaceKind::Favorite, Place::new("", PathBuf::from(r"C:\Räksmörgås"))).unwrap();
        b.add(PlaceKind::Device, Place::new("NAS\t1", PathBuf::from(r"\\nas\media"))).unwrap();
        a.reload().unwrap();
        assert_eq!(a.favorites[0].name, "Räksmörgås");
        assert_eq!((a.devices[0].name.as_str(), a.devices[0].path.to_str().unwrap()), ("NAS 1", r"\\nas\media"));

        // The same folder is listed once, whatever the case or trailing slash.
        a.add(PlaceKind::Favorite, Place::new("Mat", PathBuf::from("c:\\räksmörgås\\"))).unwrap();
        assert_eq!(a.favorites.len(), 1);
        assert_eq!(a.favorites[0].name, "Mat");
        a.remove(PlaceKind::Favorite, Path::new(r"C:\RÄKSMÖRGÅS")).unwrap();
        assert!(a.favorites.is_empty() && a.devices.len() == 1);

        fs::write(&file, [0xFF, 0xFE, 0x00]).unwrap();
        assert!(a.add(PlaceKind::Favorite, Place::new("", PathBuf::from("C:\\"))).is_err());
        assert_eq!(fs::read(&file).unwrap(), [0xFF, 0xFE, 0x00]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn default_names_come_from_the_last_part_of_the_path() {
        for (path, name) in [(r"C:\a\b", "b"), ("C:\\", "C:"), (r"\\nas\media", "media")] {
            assert_eq!(Place::new(" ", PathBuf::from(path)).name, name);
        }
    }
}
