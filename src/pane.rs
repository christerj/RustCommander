use std::cmp::Ordering;
use std::collections::HashSet;
use std::path::PathBuf;

use crate::file_ops::{self, FileEntry};
use crate::filter::NameFilter;

/// Vilken kolumn som styr sorteringen i en panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortColumn {
    Name,
    Size,
    Modified,
}

/// Structured pane errors so the UI can translate them dynamically.
#[derive(Clone, Debug)]
pub enum PaneError {
    ReadDir(String),
    NotFound(PathBuf),
}

/// Tillståndet för en av de två filpanelerna (vänster eller höger).
/// Medvetet fri från GUI-kod så att logiken är enkel att läsa och enhetstesta.
pub struct Pane {
    pub current_dir: PathBuf,
    pub path_input: String,
    pub filter: String,
    all_entries: Vec<FileEntry>,
    pub entries: Vec<FileEntry>,
    pub cursor: usize,
    pub selected: HashSet<PathBuf>,
    pub sort_column: SortColumn,
    pub sort_asc: bool,
    pub show_hidden: bool,
    pub error: Option<PaneError>,
    pub scroll_to_cursor: bool,
}

impl Pane {
    pub fn new(start_dir: PathBuf) -> Self {
        let path_input = start_dir.to_string_lossy().into_owned();
        let mut pane = Self {
            current_dir: start_dir,
            path_input,
            filter: String::new(),
            all_entries: Vec::new(),
            entries: Vec::new(),
            cursor: 0,
            selected: HashSet::new(),
            sort_column: SortColumn::Name,
            sort_asc: true,
            show_hidden: true,
            error: None,
            scroll_to_cursor: true,
        };
        pane.refresh();
        pane
    }

    /// Läser om innehållet i aktuell mapp från disk.
    pub fn refresh(&mut self) {
        self.path_input = self.current_dir.to_string_lossy().into_owned();
        match file_ops::read_dir_entries(&self.current_dir) {
            Ok(list) => {
                self.error = None;
                let existing: HashSet<PathBuf> = list.iter().map(|e| e.path.clone()).collect();
                self.selected.retain(|p| existing.contains(p));
                self.all_entries = list;
                self.apply_filter_and_sort();
            }
            Err(err) => {
                self.error = Some(PaneError::ReadDir(err.to_string()));
                self.all_entries.clear();
                self.entries.clear();
                self.cursor = 0;
            }
        }
    }

    /// Öppnar en ny mapp och återställer filter/markering.
    pub fn navigate_to(&mut self, dir: PathBuf) {
        if !dir.is_dir() {
            self.error = Some(PaneError::NotFound(dir));
            return;
        }
        self.current_dir = dir;
        self.filter.clear();
        self.selected.clear();
        self.cursor = 0;
        self.scroll_to_cursor = true;
        self.refresh();
    }

    /// Navigates to `dir` and moves the cursor onto `highlight_path` if present.
    pub fn navigate_and_select(&mut self, dir: PathBuf, highlight_path: &std::path::Path) {
        self.navigate_to(dir);
        if let Some(idx) = self.entries.iter().position(|e| e.path == highlight_path) {
            self.cursor = idx;
            self.scroll_to_cursor = true;
        }
    }

    /// Går upp en mappnivå och sätter markören på mappen vi just kom ifrån (som Total Commander).
    pub fn go_up(&mut self) {
        let Some(parent) = self.current_dir.parent().map(PathBuf::from) else {
            return;
        };
        let previous = self.current_dir.clone();
        self.navigate_to(parent);
        if let Some(idx) = self.entries.iter().position(|e| e.path == previous) {
            self.cursor = idx;
            self.scroll_to_cursor = true;
        }
    }

    /// Toggles sort column. Clicking a new column chooses its most natural direction:
    /// ascending for Name, descending (largest/newest first) for Size and Modified.
    pub fn toggle_sort(&mut self, column: SortColumn) {
        if self.sort_column == column {
            self.sort_asc = !self.sort_asc;
        } else {
            self.sort_column = column;
            self.sort_asc = match column {
                SortColumn::Name => true,
                SortColumn::Size | SortColumn::Modified => false,
            };
        }
        self.apply_filter_and_sort();
    }

    /// Filtrerar och sorterar `all_entries` till den synliga listan `entries`.
    pub fn apply_filter_and_sort(&mut self) {
        let prev_path = self.current_entry().map(|e| e.path.clone());
        let name_filter = NameFilter::parse(&self.filter);

        let mut filtered: Vec<FileEntry> = self
            .all_entries
            .iter()
            .filter(|e| {
                if e.is_parent {
                    return true;
                }
                if !self.show_hidden && e.is_hidden {
                    return false;
                }
                if name_filter.is_empty() {
                    true
                } else {
                    name_filter.matches(&e.name)
                }
            })
            .cloned()
            .collect();

        let sort_col = self.sort_column;
        let sort_asc = self.sort_asc;

        filtered.sort_by(|a, b| {
            // `..` ligger alltid längst upp
            if a.is_parent != b.is_parent {
                return if a.is_parent {
                    Ordering::Less
                } else {
                    Ordering::Greater
                };
            }
            // Mappar ligger alltid före filer (klassisk Total Commander-stil)
            if a.is_dir != b.is_dir {
                return if a.is_dir {
                    Ordering::Less
                } else {
                    Ordering::Greater
                };
            }

            let ord = match sort_col {
                SortColumn::Name => natural_cmp(&a.name, &b.name),
                SortColumn::Size => a.size.cmp(&b.size),
                SortColumn::Modified => a.modified.cmp(&b.modified),
            };
            let ord = if ord == Ordering::Equal {
                natural_cmp(&a.name, &b.name)
            } else {
                ord
            };

            if sort_asc { ord } else { ord.reverse() }
        });

        self.entries = filtered;

        if let Some(path) = prev_path
            && let Some(idx) = self.entries.iter().position(|e| e.path == path)
        {
            self.cursor = idx;
        } else if self.entries.is_empty() {
            self.cursor = 0;
        } else {
            self.cursor = self.cursor.min(self.entries.len() - 1);
        }
    }

    pub fn move_cursor(&mut self, delta: isize) {
        if self.entries.is_empty() {
            self.cursor = 0;
            return;
        }
        let max_idx = (self.entries.len() - 1) as isize;
        self.cursor = (self.cursor as isize + delta).clamp(0, max_idx) as usize;
        self.scroll_to_cursor = true;
    }

    pub fn current_entry(&self) -> Option<&FileEntry> {
        self.entries.get(self.cursor)
    }

    /// Jumps the cursor to the first entry (excluding `..`) whose name starts with `prefix`
    /// (case-insensitive). Returns `true` if a match was found.
    pub fn jump_to_prefix(&mut self, prefix: &str) -> bool {
        let query = prefix.to_lowercase();
        if query.is_empty() {
            return false;
        }
        if let Some(idx) = self
            .entries
            .iter()
            .position(|e| !e.is_parent && e.name.to_lowercase().starts_with(&query))
        {
            self.cursor = idx;
            self.scroll_to_cursor = true;
            true
        } else {
            false
        }
    }

    /// Cycles to the next entry (excluding `..`) starting with `ch` after the current cursor,
    /// wrapping around to the top. Returns `true` if a match was found.
    pub fn jump_to_next_char(&mut self, ch: char) -> bool {
        let needle = ch.to_lowercase().to_string();
        let len = self.entries.len();
        if len == 0 {
            return false;
        }
        for offset in 1..=len {
            let idx = (self.cursor + offset) % len;
            let entry = &self.entries[idx];
            if !entry.is_parent && entry.name.to_lowercase().starts_with(&needle) {
                self.cursor = idx;
                self.scroll_to_cursor = true;
                return true;
            }
        }
        false
    }

    /// Markerar/avmarkerar aktuell rad och hoppar ett steg ner (precis som `Space`/`Insert` i TC).
    pub fn toggle_select_current(&mut self) {
        if let Some(entry) = self.entries.get(self.cursor)
            && !entry.is_parent
        {
            let path = entry.path.clone();
            if !self.selected.remove(&path) {
                self.selected.insert(path);
            }
        }
        self.move_cursor(1);
    }

    pub fn toggle_select_index(&mut self, idx: usize) {
        if let Some(entry) = self.entries.get(idx)
            && !entry.is_parent
        {
            let path = entry.path.clone();
            if !self.selected.remove(&path) {
                self.selected.insert(path);
            }
        }
    }

    pub fn select_all(&mut self) {
        for entry in &self.entries {
            if !entry.is_parent {
                self.selected.insert(entry.path.clone());
            }
        }
    }

    pub fn invert_selection(&mut self) {
        for idx in 0..self.entries.len() {
            self.toggle_select_index(idx);
        }
    }

    /// Prepares for a context menu on row `idx`: a marked row keeps the whole selection, any
    /// other row becomes the only target.
    pub fn target_row(&mut self, idx: usize) {
        self.cursor = idx;
        if self.entries.get(idx).is_some_and(|e| !self.selected.contains(&e.path)) {
            self.selected.clear();
        }
    }

    pub fn clear_selection(&mut self) {
        self.selected.clear();
    }

    /// Returnerar de filer/mappar som en filoperation (F5/F6/F8) ska gälla:
    /// alla markerade rader, eller enbart raden under markören om inget är markerat.
    pub fn action_targets(&self) -> Vec<FileEntry> {
        if !self.selected.is_empty() {
            self.entries
                .iter()
                .filter(|e| !e.is_parent && self.selected.contains(&e.path))
                .cloned()
                .collect()
        } else if let Some(entry) = self.current_entry() {
            if entry.is_parent {
                Vec::new()
            } else {
                vec![entry.clone()]
            }
        } else {
            Vec::new()
        }
    }

    /// Statistik för statusraden: (antal markerade, total filstorlek i byte).
    pub fn selected_stats(&self) -> (usize, u64) {
        let mut count = 0;
        let mut bytes = 0;
        for entry in &self.entries {
            if self.selected.contains(&entry.path) {
                count += 1;
                bytes += entry.size;
            }
        }
        (count, bytes)
    }

    /// Short label for the tab bar (the folder's own name, or the drive root like `C:\`).
    pub fn tab_title(&self) -> String {
        self.current_dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.current_dir.to_string_lossy().into_owned())
    }

    /// Statistik för alla objekt i aktuell mapp (exkl. `..`).
    pub fn folder_stats(&self) -> (usize, usize, u64) {
        let mut dirs = 0;
        let mut files = 0;
        let mut bytes = 0;
        for entry in &self.entries {
            if entry.is_parent {
                continue;
            }
            if entry.is_dir {
                dirs += 1;
            } else {
                files += 1;
                bytes += entry.size;
            }
        }
        (dirs, files, bytes)
    }
}

/// Holds one or more tabs (`Pane`s) for a side (Left or Right).
pub struct PaneGroup {
    pub tabs: Vec<Pane>,
    pub active_tab: usize,
}

impl PaneGroup {
    pub fn new(start_dir: PathBuf) -> Self {
        Self {
            tabs: vec![Pane::new(start_dir)],
            active_tab: 0,
        }
    }

    pub fn active(&self) -> &Pane {
        &self.tabs[self.active_tab]
    }

    pub fn active_mut(&mut self) -> &mut Pane {
        &mut self.tabs[self.active_tab]
    }

    /// Opens a new tab duplicating the current tab's folder and activates it.
    pub fn new_tab(&mut self) {
        let dir = self.active().current_dir.clone();
        let mut pane = Pane::new(dir);
        pane.show_hidden = self.active().show_hidden;
        pane.apply_filter_and_sort();
        self.tabs.push(pane);
        self.active_tab = self.tabs.len() - 1;
    }

    /// Closes the tab at `index`, keeping at least one tab open.
    /// Returns `true` if a tab was closed.
    pub fn close_tab(&mut self, index: usize) -> bool {
        if self.tabs.len() <= 1 || index >= self.tabs.len() {
            return false;
        }
        self.tabs.remove(index);
        if self.active_tab >= self.tabs.len() {
            self.active_tab = self.tabs.len() - 1;
        } else if index < self.active_tab {
            self.active_tab -= 1;
        }
        true
    }

    pub fn next_tab(&mut self) {
        if self.tabs.len() > 1 {
            self.active_tab = (self.active_tab + 1) % self.tabs.len();
        }
    }

    pub fn prev_tab(&mut self) {
        if self.tabs.len() > 1 {
            self.active_tab = (self.active_tab + self.tabs.len() - 1) % self.tabs.len();
        }
    }

    pub fn refresh_all(&mut self) {
        for tab in &mut self.tabs {
            tab.refresh();
        }
    }

    pub fn set_show_hidden(&mut self, show: bool) {
        for tab in &mut self.tabs {
            tab.show_hidden = show;
            tab.apply_filter_and_sort();
        }
    }
}

/// Natural case-insensitive comparison so `"file2.txt"` sorts before `"file10.txt"`.
/// Inspired by `rustyfiles`'s `sort.rs` (MIT).
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut ai = a.chars().peekable();
    let mut bi = b.chars().peekable();

    while let (Some(&ac), Some(&bc)) = (ai.peek(), bi.peek()) {
        if ac.is_ascii_digit() && bc.is_ascii_digit() {
            // Compare digit runs numerically without overflowing u64/u128.
            let mut a_digits = String::new();
            while let Some(&c) = ai.peek() {
                if c.is_ascii_digit() {
                    a_digits.push(c);
                    ai.next();
                } else {
                    break;
                }
            }
            let mut b_digits = String::new();
            while let Some(&c) = bi.peek() {
                if c.is_ascii_digit() {
                    b_digits.push(c);
                    bi.next();
                } else {
                    break;
                }
            }

            let a_trim = a_digits.trim_start_matches('0');
            let b_trim = b_digits.trim_start_matches('0');
            let ord = a_trim.len().cmp(&b_trim.len()).then_with(|| a_trim.cmp(b_trim));
            if ord != Ordering::Equal {
                return ord;
            }
            // Equal numeric value: prefer fewer leading zeros first for deterministic order.
            let len_ord = a_digits.len().cmp(&b_digits.len());
            if len_ord != Ordering::Equal {
                return len_ord;
            }
        } else {
            let ord = ac.to_lowercase().cmp(bc.to_lowercase());
            if ord != Ordering::Equal {
                return ord;
            }
            ai.next();
            bi.next();
        }
    }

    ai.next().is_some().cmp(&bi.next().is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn sorts_folders_before_files_and_filters() {
        let base = std::env::temp_dir().join(format!("rust_cmd_pane_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("beta_dir")).unwrap();
        fs::create_dir_all(base.join("alpha_dir")).unwrap();
        fs::write(base.join("zebra.txt"), "z").unwrap();
        fs::write(base.join("apple.txt"), "aaaa").unwrap();

        let mut pane = Pane::new(base.clone());
        let names: Vec<&str> = pane.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names[0], "..");
        assert_eq!(names[1], "alpha_dir");
        assert_eq!(names[2], "beta_dir");
        assert_eq!(names[3], "apple.txt");
        assert_eq!(names[4], "zebra.txt");

        pane.filter = "app".to_string();
        pane.apply_filter_and_sort();
        assert_eq!(pane.entries.len(), 2); // `..` + `apple.txt`
        assert_eq!(pane.entries[1].name, "apple.txt");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn pane_group_manages_tabs_safely() {
        let base = std::env::temp_dir().join(format!("rust_cmd_tabs_test_{}", std::process::id()));
        let sub = base.join("sub");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&sub).unwrap();

        let mut group = PaneGroup::new(base.clone());
        assert_eq!(group.tabs.len(), 1);
        assert!(!group.close_tab(0)); // cannot close the last tab

        group.new_tab();
        assert_eq!(group.tabs.len(), 2);
        assert_eq!(group.active_tab, 1);
        group.active_mut().navigate_to(sub.clone());
        assert_eq!(group.active().tab_title(), "sub");

        group.next_tab();
        assert_eq!(group.active_tab, 0);
        group.prev_tab();
        assert_eq!(group.active_tab, 1);

        assert!(group.close_tab(0));
        assert_eq!(group.tabs.len(), 1);
        assert_eq!(group.active_tab, 0);
        assert_eq!(group.active().current_dir, sub);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn quick_search_jumps_and_cycles_by_prefix() {
        let base = std::env::temp_dir().join(format!("rust_cmd_qs_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        fs::write(base.join("alpha.txt"), "1").unwrap();
        fs::write(base.join("beta.txt"), "2").unwrap();
        fs::write(base.join("brave.txt"), "3").unwrap();
        fs::write(base.join("gamma.txt"), "4").unwrap();

        let mut pane = Pane::new(base.clone());
        assert!(pane.jump_to_prefix("b"));
        assert_eq!(pane.current_entry().unwrap().name, "beta.txt");

        assert!(pane.jump_to_prefix("br"));
        assert_eq!(pane.current_entry().unwrap().name, "brave.txt");

        // Cycling with single char wraps around
        assert!(pane.jump_to_next_char('b'));
        assert_eq!(pane.current_entry().unwrap().name, "beta.txt");

        // Case-insensitive & skips `..`
        assert!(pane.jump_to_prefix("G"));
        assert_eq!(pane.current_entry().unwrap().name, "gamma.txt");

        // Non-matching prefix keeps cursor where it is
        assert!(!pane.jump_to_prefix("zz"));
        assert_eq!(pane.current_entry().unwrap().name, "gamma.txt");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn natural_sort_orders_numbers_numerically() {
        let mut names = vec!["file10.txt", "file2.txt", "file1.txt", "file02.txt", "File3.txt"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            names,
            vec!["file1.txt", "file2.txt", "file02.txt", "File3.txt", "file10.txt"]
        );
    }

    #[cfg(windows)]
    #[test]
    fn show_hidden_respects_the_windows_hidden_flag() {
        let base = std::env::temp_dir().join(format!("rust_cmd_hidden_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        for name in ["plain.txt", "flagged.txt", ".dotfile"] {
            fs::write(base.join(name), "x").unwrap();
        }
        let flagged = base.join("flagged.txt");
        std::process::Command::new("attrib").arg("+h").arg(&flagged).status().unwrap();

        let mut pane = Pane::new(base.clone());
        assert_eq!(pane.entries.len(), 4); // `..` + three files
        pane.show_hidden = false;
        pane.apply_filter_and_sort();
        let names: Vec<&str> = pane.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["..", "plain.txt"]);
        let _ = fs::remove_dir_all(&base);
    }
}
