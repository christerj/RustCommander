//! Renames many files and folders at once from a pattern, with a live preview.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::PathBuf;

use eframe::egui::{self, Align2, RichText, ScrollArea, Vec2};

use crate::app::{COLOR_ERROR, COLOR_FIELD, COLOR_MUTED, COLOR_OK, DialogChoice, dialog_buttons_if};
use crate::file_ops::{self, FileEntry};
use crate::i18n::Language;

/// Old and new path of each item.
pub type Renames = Vec<(PathBuf, PathBuf)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LetterCase {
    Keep,
    Lower,
    Upper,
    Title,
}

#[derive(Clone, Debug)]
pub struct Rules {
    /// `[N]` old name, `[C]` counter, `[D]` date, `[P]` parent folder, `[E]` old extension.
    pub name: String,
    pub extension: String,
    pub find: String,
    pub replace: String,
    pub match_case: bool,
    pub case: LetterCase,
    pub start: u64,
    pub step: u64,
    pub digits: usize,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            name: "[N]".to_string(),
            extension: "[E]".to_string(),
            find: String::new(),
            replace: String::new(),
            match_case: false,
            case: LetterCase::Keep,
            start: 1,
            step: 1,
            digits: 2,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// Empty, or not allowed as a file name in Windows.
    Invalid,
    /// Two items would get the same name.
    Duplicate,
    /// Another file already has the name.
    Taken,
}

fn key(name: &str) -> String {
    name.to_lowercase()
}

/// Folders have no extension: `v1.2` is a whole name.
fn split_name(entry: &FileEntry) -> (&str, &str) {
    match entry.name.rfind('.') {
        Some(dot) if dot > 0 && !entry.is_dir => (&entry.name[..dot], &entry.name[dot + 1..]),
        _ => (&entry.name, ""),
    }
}

/// Fills in the placeholders of a mask. Old names are inserted as they are, even if they
/// happen to contain something like `[C]`.
fn expand(mask: &str, value: impl Fn(char) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = mask;
    while let Some(open) = rest.find('[') {
        out.push_str(&rest[..open]);
        rest = &rest[open..];
        let mut chars = rest.chars().skip(1);
        let filled = match (chars.next(), chars.next()) {
            (Some(letter), Some(']')) => value(letter.to_ascii_uppercase()),
            _ => None,
        };
        match filled {
            Some(text) => {
                out.push_str(&text);
                rest = &rest[3..];
            }
            None => {
                out.push('[');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

fn replace_text(text: &str, find: &str, replace: &str, match_case: bool) -> String {
    if find.is_empty() {
        return text.to_string();
    }
    if match_case {
        return text.replace(find, replace);
    }
    let same = |a: char, b: char| a == b || a.to_lowercase().eq(b.to_lowercase());
    let find: Vec<char> = find.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < text.len() {
        let part = text.get(i..i + find.len());
        if part.is_some_and(|part| part.iter().zip(&find).all(|(a, b)| same(*a, *b))) {
            out.push_str(replace);
            i += find.len();
        } else {
            out.push(text[i]);
            i += 1;
        }
    }
    out
}

fn change_case(text: &str, case: LetterCase) -> String {
    match case {
        LetterCase::Keep => text.to_string(),
        LetterCase::Lower => text.to_lowercase(),
        LetterCase::Upper => text.to_uppercase(),
        LetterCase::Title => {
            let mut out = String::new();
            let mut in_word = false;
            for c in text.chars() {
                if in_word {
                    out.extend(c.to_lowercase());
                } else {
                    out.extend(c.to_uppercase());
                }
                in_word = c.is_alphanumeric() || (in_word && c == '\'');
            }
            out
        }
    }
}

pub fn new_names(items: &[FileEntry], rules: &Rules) -> Vec<String> {
    items
        .iter()
        .enumerate()
        .map(|(i, entry)| {
            let (stem, extension) = split_name(entry);
            let value = |letter| match letter {
                'N' => Some(stem.to_string()),
                'E' => Some(extension.to_string()),
                'C' => {
                    let count = rules.start.saturating_add(rules.step.saturating_mul(i as u64));
                    Some(format!("{count:0width$}", width = rules.digits))
                }
                'D' => Some(file_ops::format_time(entry.modified).chars().take(10).collect()),
                'P' => {
                    let parent = entry.path.parent().and_then(|p| p.file_name());
                    Some(parent.unwrap_or_default().to_string_lossy().into_owned())
                }
                _ => None,
            };
            let name = expand(&rules.name, value);
            let name = replace_text(&name, &rules.find, &rules.replace, rules.match_case);
            let name = change_case(&name, rules.case);
            let extension =
                if entry.is_dir { String::new() } else { expand(&rules.extension, value) };
            if extension.is_empty() { name } else { format!("{name}.{extension}") }
        })
        .collect()
}

fn is_valid_name(name: &str) -> bool {
    let base = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let numbered = |prefix: &str| {
        base.strip_prefix(prefix).is_some_and(|n| n.len() == 1 && matches!(n.as_bytes()[0], b'1'..=b'9'))
    };
    let reserved = matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || numbered("COM")
        || numbered("LPT");
    !name.is_empty()
        && !reserved
        && name.encode_utf16().count() <= 255
        && !name.starts_with(' ')
        && !name.ends_with(['.', ' '])
        && !name.contains(|c: char| c.is_control() || r#"<>:"/\|?*"#.contains(c))
}

/// Checks each new name. `others` holds the lower-case names of files that are not renamed.
pub fn problems(
    items: &[FileEntry],
    names: &[String],
    others: &HashSet<String>,
) -> Vec<Option<Problem>> {
    let mut uses: HashMap<String, usize> = HashMap::new();
    for name in names {
        *uses.entry(key(name)).or_default() += 1;
    }
    items
        .iter()
        .zip(names)
        .map(|(item, name)| {
            let key = key(name);
            if uses[&key] > 1 {
                Some(Problem::Duplicate)
            } else if item.name == *name {
                None // An unchanged name is fine, however odd.
            } else if !is_valid_name(name) {
                Some(Problem::Invalid)
            } else if others.contains(&key) {
                Some(Problem::Taken)
            } else {
                None
            }
        })
        .collect()
}

/// Renames everything or, if something fails, puts the old names back.
/// Items may take over each other's names, as when `1, 2, 3` become `2, 3, 4`.
pub fn rename_all(renames: &[(PathBuf, PathBuf)]) -> Result<(), String> {
    let mut done: Renames = Vec::new();
    let result = rename_in_order(renames, &mut done);
    let Err((path, err)) = result else {
        return Ok(());
    };
    let mut message = format!("{}: {err}", path.display());
    for (old, new) in done.iter().rev() {
        if let Err(err) = file_ops::rename_no_replace(new, old) {
            message += &format!("; {} -> {}: {err}", new.display(), old.display());
        }
    }
    Err(message)
}

fn rename_in_order(
    renames: &[(PathBuf, PathBuf)],
    done: &mut Renames,
) -> Result<(), (PathBuf, io::Error)> {
    let path_key = |path: &PathBuf| key(&path.to_string_lossy());
    let mut current: Vec<PathBuf> = renames.iter().map(|(old, _)| old.clone()).collect();
    // Which item still occupies a name, and which item is waiting for it.
    let owners: HashMap<String, usize> =
        renames.iter().enumerate().map(|(i, (old, _))| (path_key(old), i)).collect();
    let waiting: HashMap<String, usize> =
        renames.iter().enumerate().map(|(i, (_, new))| (path_key(new), i)).collect();
    let mut finished = vec![false; renames.len()];

    let mut step = |from: &PathBuf, to: &PathBuf| {
        file_ops::rename_no_replace(from, to).map_err(|err| (from.clone(), err))?;
        done.push((from.clone(), to.clone()));
        Ok(())
    };
    for first in 0..renames.len() {
        let mut next = Some(first);
        while let Some(i) = next.take() {
            if finished[i] {
                break;
            }
            let (old, new) = &renames[i];
            let owner = owners.get(&path_key(new)).copied();
            if owner.is_some_and(|o| o != i && !finished[o]) {
                break; // Its turn comes when the owner has moved.
            }
            step(&current[i], new)?;
            current[i] = new.clone();
            finished[i] = true;
            next = waiting.get(&path_key(old)).copied().filter(|&w| w != i);
        }
    }
    // What remains are circles, such as two items swapping names. Move one aside to open each.
    for first in 0..renames.len() {
        if finished[first] {
            continue;
        }
        let (old, _) = &renames[first];
        let aside = old.with_file_name(format!(".rename-{}-{first}.tmp", std::process::id()));
        step(&current[first], &aside)?;
        current[first] = aside;
        let mut next = waiting.get(&path_key(old)).copied();
        while let Some(i) = next.filter(|&i| !finished[i]) {
            let (old, new) = &renames[i];
            step(&current[i], new)?;
            finished[i] = true;
            next = waiting.get(&path_key(old)).copied();
        }
    }
    Ok(())
}

pub struct BatchRenameDialog {
    items: Vec<FileEntry>,
    others: HashSet<String>,
    pub rules: Rules,
    names: Vec<String>,
    problems: Vec<Option<Problem>>,
    focus_requested: bool,
}

pub enum Outcome {
    Open,
    Close,
    Rename(Renames),
}

impl BatchRenameDialog {
    /// `folder` lists everything in the folder, including hidden files.
    pub fn new(items: Vec<FileEntry>, folder: &[FileEntry]) -> Self {
        let own: HashSet<&PathBuf> = items.iter().map(|e| &e.path).collect();
        let others = folder
            .iter()
            .filter(|e| !e.is_parent && !own.contains(&e.path))
            .map(|e| key(&e.name))
            .collect();
        let mut dialog = Self {
            items,
            others,
            rules: Rules::default(),
            names: Vec::new(),
            problems: Vec::new(),
            focus_requested: false,
        };
        dialog.update();
        dialog
    }

    pub fn update(&mut self) {
        self.names = new_names(&self.items, &self.rules);
        self.problems = problems(&self.items, &self.names, &self.others);
    }

    fn renames(&self) -> Renames {
        self.items
            .iter()
            .zip(&self.names)
            .filter(|(item, name)| item.name != **name)
            .map(|(item, name)| (item.path.clone(), item.path.with_file_name(name)))
            .collect()
    }

    pub fn show(&mut self, ctx: &egui::Context, lang: Language) -> Outcome {
        let mut outcome = Outcome::Open;
        let mut changed = false;
        let screen = ctx.content_rect().size();
        egui::Window::new(lang.ren_title(self.items.len()))
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_width((screen.x - 60.0).min(760.0));
                ui.visuals_mut().extreme_bg_color = COLOR_FIELD;
                let rules = &mut self.rules;
                egui::Grid::new("rename_rules").num_columns(4).spacing([10.0, 6.0]).show(ui, |ui| {
                    ui.label(lang.ren_name());
                    let name = ui.add_sized([280.0, 20.0], egui::TextEdit::singleline(&mut rules.name));
                    if !self.focus_requested {
                        name.request_focus();
                        self.focus_requested = true;
                    }
                    changed |= name.changed();
                    ui.label(lang.ren_extension());
                    let extension = egui::TextEdit::singleline(&mut rules.extension);
                    changed |= ui.add_sized([220.0, 20.0], extension).changed();
                    ui.end_row();

                    ui.label(lang.ren_find());
                    let find = egui::TextEdit::singleline(&mut rules.find);
                    changed |= ui.add_sized([280.0, 20.0], find).changed();
                    ui.label(lang.ren_replace());
                    let replace = egui::TextEdit::singleline(&mut rules.replace);
                    changed |= ui.add_sized([220.0, 20.0], replace).changed();
                    ui.end_row();
                });
                ui.horizontal(|ui| {
                    ui.label(lang.ren_insert());
                    for (mark, label) in [
                        ("[N]", lang.ren_mark_name()),
                        ("[C]", lang.ren_mark_counter()),
                        ("[D]", lang.ren_mark_date()),
                        ("[P]", lang.ren_mark_parent()),
                    ] {
                        if ui.small_button(format!("{mark} {label}")).clicked() {
                            rules.name.push_str(mark);
                            changed = true;
                        }
                    }
                    changed |= ui.checkbox(&mut rules.match_case, lang.ren_match_case()).changed();
                });
                ui.horizontal(|ui| {
                    ui.label(lang.ren_counter_start());
                    changed |= ui.add(egui::DragValue::new(&mut rules.start)).changed();
                    ui.label(lang.ren_counter_step());
                    changed |= ui.add(egui::DragValue::new(&mut rules.step)).changed();
                    ui.label(lang.ren_counter_digits());
                    changed |= ui.add(egui::DragValue::new(&mut rules.digits).range(1..=10)).changed();
                    ui.separator();
                    for (case, label) in [
                        (LetterCase::Keep, lang.ren_case_keep()),
                        (LetterCase::Lower, lang.ren_case_lower()),
                        (LetterCase::Upper, lang.ren_case_upper()),
                        (LetterCase::Title, lang.ren_case_title()),
                    ] {
                        changed |= ui.selectable_value(&mut rules.case, case, label).changed();
                    }
                });
                if changed {
                    self.update();
                }

                ui.separator();
                let height = (screen.y - 330.0).clamp(100.0, 420.0);
                ScrollArea::vertical().max_height(height).auto_shrink([false, true]).show_rows(
                    ui,
                    18.0,
                    self.items.len(),
                    |ui, range| {
                        for i in range {
                            self.preview_row(ui, lang, i);
                        }
                    },
                );
                ui.separator();

                let renames = self.renames();
                let bad = self.problems.iter().flatten().count();
                if bad > 0 {
                    ui.label(RichText::new(lang.ren_problems(bad)).color(COLOR_ERROR));
                } else {
                    ui.label(RichText::new(lang.ren_count(renames.len())).color(COLOR_MUTED));
                }
                ui.horizontal(|ui| {
                    let ready = bad == 0 && !renames.is_empty();
                    match dialog_buttons_if(ui, ready, lang.dlg_rename_confirm(), lang.btn_cancel()) {
                        DialogChoice::Confirm => outcome = Outcome::Rename(renames),
                        DialogChoice::Cancel => outcome = Outcome::Close,
                        DialogChoice::None => {}
                    }
                });
            });
        outcome
    }

    fn preview_row(&self, ui: &mut egui::Ui, lang: Language, i: usize) {
        let (old, new) = (&self.items[i].name, &self.names[i]);
        let (text, color) = match self.problems[i] {
            Some(Problem::Invalid) => (format!("{new}  ({})", lang.ren_invalid()), COLOR_ERROR),
            Some(Problem::Duplicate) => (format!("{new}  ({})", lang.ren_duplicate()), COLOR_ERROR),
            Some(Problem::Taken) => (format!("{new}  ({})", lang.ren_taken()), COLOR_ERROR),
            None if old == new => (new.clone(), COLOR_MUTED),
            None => (new.clone(), COLOR_OK),
        };
        ui.horizontal(|ui| {
            ui.set_height(18.0);
            let width = ui.available_width() / 2.0 - 10.0;
            for text in [RichText::new(old).monospace(), RichText::new(text).monospace().color(color)] {
                let label = egui::Label::new(text).truncate();
                ui.allocate_ui_with_layout(
                    Vec2::new(width, 18.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_width(width);
                        ui.add(label);
                    },
                );
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;

    fn entry(name: &str, is_dir: bool) -> FileEntry {
        FileEntry {
            name: name.to_string(),
            path: Path::new(r"C:\Semester").join(name),
            is_dir,
            is_parent: false,
            is_link: false,
            is_hidden: false,
            size: 0,
            modified: None,
        }
    }

    fn names(items: &[FileEntry], change: impl Fn(&mut Rules)) -> Vec<String> {
        let mut rules = Rules::default();
        change(&mut rules);
        new_names(items, &rules)
    }

    #[test]
    fn names_follow_the_rules() {
        let items = [entry("IMG_1.JPG", false), entry("img[C].tar.gz", false), entry("v1.2", true)];
        assert_eq!(names(&items, |_| {}), ["IMG_1.JPG", "img[C].tar.gz", "v1.2"]);
        assert_eq!(
            names(&items, |r| {
                r.name = "[P] [C] [N] [x".to_string();
                r.digits = 3;
                r.start = 9;
                r.step = 2;
            }),
            ["Semester 009 IMG_1 [x.JPG", "Semester 011 img[C].tar [x.gz", "Semester 013 v1.2 [x"]
        );
        assert_eq!(
            names(&items, |r| {
                r.find = "IMG".to_string();
                r.replace = "Åre".to_string();
                r.extension = "bak".to_string();
            }),
            ["Åre_1.bak", "Åre[C].tar.bak", "v1.2"]
        );
        let title = [entry("ÅSA'S lilla_KATT.txt", false)];
        assert_eq!(names(&title, |r| r.case = LetterCase::Title), ["Åsa's Lilla_Katt.txt"]);
        assert_eq!(names(&[entry(".gitignore", false)], |r| r.name = "a[N]".into()), ["a.gitignore"]);
    }

    #[test]
    fn bad_names_are_found_before_anything_is_renamed() {
        let items = [entry("a", false), entry("b", false), entry("c", false), entry("d", false)];
        let others = HashSet::from(["finns.txt".to_string()]);
        let check = |names: [&str; 4]| problems(&items, &names.map(String::from), &others);
        assert_eq!(check(["b", "a", "C", "d"]), [None; 4]);
        assert_eq!(check(["x", "X", "FINNS.txt", "d"]), [
            Some(Problem::Duplicate),
            Some(Problem::Duplicate),
            Some(Problem::Taken),
            None
        ]);
        for bad in ["", "a?b", "slut.", "slut ", "nul.txt", "COM1", r"x\y", "a:b"] {
            assert_eq!(check([bad, "b", "c", "d"])[0], Some(Problem::Invalid), "{bad:?}");
        }
        assert_eq!(check(["COM", "console", "c", "d"]), [None; 4]);
    }

    fn folder(name: &str, files: &[&str]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rust_cmd_rename_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        for file in files {
            fs::write(dir.join(file), file).unwrap();
        }
        dir
    }

    fn contents(dir: &Path) -> Vec<(String, String)> {
        let mut all: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap())
            .map(|e| (e.file_name().into_string().unwrap(), fs::read_to_string(e.path()).unwrap()))
            .collect();
        all.sort();
        all
    }

    #[test]
    fn items_can_take_over_each_others_names() {
        let dir = folder("chain", &["1", "2", "3", "a", "b", "c", "x", "y", "case"]);
        let pairs = [
            ("1", "2"), ("2", "3"), ("3", "4"), // a chain
            ("a", "b"), ("b", "c"), ("c", "a"), // a circle
            ("x", "y"), ("y", "x"), // a swap
            ("case", "CASE"),
        ];
        let renames: Renames = pairs.iter().map(|(a, b)| (dir.join(a), dir.join(b))).collect();
        let before = contents(&dir);
        rename_all(&renames).unwrap();
        let mut expected: Vec<_> =
            pairs.iter().map(|(old, new)| (new.to_string(), old.to_string())).collect();
        expected.sort();
        assert_eq!(contents(&dir), expected);

        let back: Renames = renames.into_iter().map(|(a, b)| (b, a)).collect();
        rename_all(&back).unwrap();
        assert_eq!(contents(&dir), before);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_failure_puts_every_old_name_back() {
        let dir = folder("fail", &["1", "2", "a", "b", "taken"]);
        let before = contents(&dir);
        let renames = [("1", "2"), ("2", "3"), ("a", "b"), ("b", "a"), ("gone", "z")];
        let renames: Renames = renames.iter().map(|(a, b)| (dir.join(a), dir.join(b))).collect();
        assert!(rename_all(&renames).unwrap_err().contains("gone"));
        assert_eq!(contents(&dir), before);

        let blocked = [(dir.join("1"), dir.join("x")), (dir.join("2"), dir.join("taken"))];
        assert!(rename_all(&blocked).is_err());
        assert_eq!(contents(&dir), before);
        fs::remove_dir_all(&dir).unwrap();
    }
}
