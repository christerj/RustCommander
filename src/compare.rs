//! Compares files by content in the background and shows line differences for text.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};

use eframe::egui::{self, Align2, Color32, FontId, Key, RichText, ScrollArea, Sense, Vec2};

use crate::app::{COLOR_ERROR, COLOR_FILE, COLOR_MUTED, COLOR_OK};
use crate::file_ops;
use crate::i18n::Language;

const BLOCK: usize = 1024 * 1024;
/// Larger files are only compared byte by byte, without showing lines.
const TEXT_MAX_BYTES: usize = 4 * 1024 * 1024;
/// Texts with more changed lines than this are shown as one large change.
const MAX_EDITS: usize = 2000;
const ROW_HEIGHT: f32 = 17.0;
const MAX_LINE_CHARS: usize = 400;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pair {
    pub left: PathBuf,
    pub right: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Same,
    SizeDiffers(u64, u64),
    /// Same size, but the contents differ from this byte on.
    DiffersAt(u64),
    Missing,
    Error(String),
}

#[derive(Clone, Debug)]
pub struct Item {
    pub pair: Pair,
    pub verdict: Verdict,
}

pub struct Report {
    pub items: Vec<Item>,
    /// Line differences, when a single pair of text files was compared.
    pub text: Option<TextDiff>,
}

#[derive(Default)]
struct Progress {
    done: AtomicU64,
    total: AtomicU64,
    cancel: AtomicBool,
}

/// A running comparison. Dropping it stops the work.
struct Job {
    progress: Arc<Progress>,
    rx: Receiver<Report>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.progress.cancel.store(true, Ordering::Relaxed);
    }
}

fn spawn(pairs: Vec<Pair>, ctx: egui::Context) -> Job {
    let progress = Arc::new(Progress::default());
    let (tx, rx) = std::sync::mpsc::channel();
    let shared = progress.clone();
    std::thread::spawn(move || {
        if let Some(report) = compare(pairs, &shared) {
            let _ = tx.send(report);
        }
        drop(tx);
        ctx.request_repaint();
    });
    Job { progress, rx }
}

/// Returns `None` if cancelled.
fn compare(pairs: Vec<Pair>, progress: &Progress) -> Option<Report> {
    let sizes: Vec<io::Result<(u64, Option<u64>)>> = pairs
        .iter()
        .map(|p| {
            let left = fs::metadata(&p.left)?.len();
            match fs::metadata(&p.right) {
                Ok(meta) if meta.is_file() => Ok((left, Some(meta.len()))),
                Ok(_) => Ok((left, None)),
                Err(err) if err.kind() == io::ErrorKind::NotFound => Ok((left, None)),
                Err(err) => Err(err),
            }
        })
        .collect();
    let to_read = |s: &io::Result<(u64, Option<u64>)>| match s {
        Ok((a, Some(b))) if a == b => *a,
        _ => 0,
    };
    progress.total.store(sizes.iter().map(to_read).sum(), Ordering::Relaxed);

    let mut items = Vec::with_capacity(pairs.len());
    for (pair, size) in pairs.into_iter().zip(sizes) {
        let verdict = match size {
            Err(err) => Verdict::Error(err.to_string()),
            Ok((_, None)) => Verdict::Missing,
            // Different sizes settle the matter without reading anything.
            Ok((a, Some(b))) if a != b => Verdict::SizeDiffers(a, b),
            Ok(_) => match first_difference(&pair.left, &pair.right, progress) {
                Ok(None) => Verdict::Same,
                Ok(Some(at)) => Verdict::DiffersAt(at),
                Err(err) => Verdict::Error(err.to_string()),
            },
        };
        if progress.cancel.load(Ordering::Relaxed) {
            return None;
        }
        items.push(Item { pair, verdict });
    }
    let text = match items.as_slice() {
        [Item { pair, verdict: Verdict::SizeDiffers(..) | Verdict::DiffersAt(_) }] => {
            TextDiff::of_files(&pair.left, &pair.right)
        }
        _ => None,
    };
    Some(Report { items, text })
}

fn fill(file: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    let mut len = 0;
    while len < buf.len() {
        match file.read(&mut buf[len..]) {
            Ok(0) => break,
            Ok(n) => len += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(err) => return Err(err),
        }
    }
    Ok(len)
}

fn first_difference(a: &Path, b: &Path, progress: &Progress) -> io::Result<Option<u64>> {
    let (mut a, mut b) = (File::open(a)?, File::open(b)?);
    let (mut buf_a, mut buf_b) = (vec![0; BLOCK], vec![0; BLOCK]);
    let mut offset = 0u64;
    loop {
        if progress.cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let (len_a, len_b) = (fill(&mut a, &mut buf_a)?, fill(&mut b, &mut buf_b)?);
        let (part_a, part_b) = (&buf_a[..len_a], &buf_b[..len_b]);
        if part_a != part_b {
            let same = part_a.iter().zip(part_b).take_while(|(x, y)| x == y).count();
            return Ok(Some(offset + same as u64));
        }
        if len_a == 0 {
            return Ok(None);
        }
        offset += len_a as u64;
        progress.done.fetch_add(len_a as u64, Ordering::Relaxed);
    }
}

/// One line in the side-by-side view; the numbers are indexes into the files' lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    left: Option<usize>,
    right: Option<usize>,
    changed: bool,
}

pub struct TextDiff {
    left: Vec<String>,
    right: Vec<String>,
    rows: Vec<Row>,
    /// Rows where a block of changes begins.
    blocks: Vec<usize>,
}

impl TextDiff {
    fn of_files(left: &Path, right: &Path) -> Option<Self> {
        let read = |path: &Path| {
            let size = fs::metadata(path).ok()?.len();
            if size > TEXT_MAX_BYTES as u64 {
                return None;
            }
            let text = file_ops::read_text_preview(path, size as usize + 1).ok()?;
            (!text.is_binary && !text.truncated).then_some(text.content)
        };
        Some(Self::new(&read(left)?, &read(right)?))
    }

    fn new(left: &str, right: &str) -> Self {
        let left: Vec<String> = left.lines().map(str::to_string).collect();
        let right: Vec<String> = right.lines().map(str::to_string).collect();
        // Numbers compare faster than strings.
        let mut ids = HashMap::new();
        let mut number = |lines: &[String]| -> Vec<usize> {
            lines
                .iter()
                .map(|line| {
                    let next = ids.len();
                    *ids.entry(line.clone()).or_insert(next)
                })
                .collect()
        };
        let (a, b) = (number(&left), number(&right));
        let rows = side_by_side(&diff(&a, &b));
        let blocks = (0..rows.len())
            .filter(|&i| rows[i].changed && (i == 0 || !rows[i - 1].changed))
            .collect();
        Self { left, right, rows, blocks }
    }
}

type Step = (Option<usize>, Option<usize>);

/// Shortest list of kept, removed and added lines (Myers' algorithm).
fn diff(a: &[usize], b: &[usize]) -> Vec<Step> {
    let start = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let (rest_a, rest_b) = (&a[start..], &b[start..]);
    let end = rest_a.iter().rev().zip(rest_b.iter().rev()).take_while(|(x, y)| x == y).count();
    let (mid_a, mid_b) = (&rest_a[..rest_a.len() - end], &rest_b[..rest_b.len() - end]);

    let mut steps: Vec<Step> = (0..start).map(|i| (Some(i), Some(i))).collect();
    match shortest_edit(mid_a, mid_b) {
        Some(middle) => steps.extend(
            middle.into_iter().map(|(x, y)| (x.map(|x| x + start), y.map(|y| y + start))),
        ),
        None => {
            steps.extend((0..mid_a.len()).map(|i| (Some(i + start), None)));
            steps.extend((0..mid_b.len()).map(|i| (None, Some(i + start))));
        }
    }
    steps.extend((0..end).map(|i| (Some(a.len() - end + i), Some(b.len() - end + i))));
    steps
}

/// Returns `None` if the texts have more than `MAX_EDITS` changes.
fn shortest_edit(a: &[usize], b: &[usize]) -> Option<Vec<Step>> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    let max = (n + m).min(MAX_EDITS as isize);
    let origin = max + 1;
    // furthest[k + origin] is how far into `a` the diagonal k has come.
    let mut furthest = vec![0isize; (2 * max + 3) as usize];
    let mut history: Vec<Vec<isize>> = Vec::new();
    let goes_down = |v: &dyn Fn(isize) -> isize, k: isize, d: isize| {
        k == -d || (k != d && v(k - 1) < v(k + 1))
    };

    let found = 'search: {
        for d in 0..=max {
            history.push(furthest[(origin - d - 1) as usize..=(origin + d + 1) as usize].to_vec());
            for k in (-d..=d).step_by(2) {
                let at = |k: isize| furthest[(k + origin) as usize];
                let mut x = if goes_down(&at, k, d) { at(k + 1) } else { at(k - 1) + 1 };
                let mut y = x - k;
                while x < n && y < m && a[x as usize] == b[y as usize] {
                    x += 1;
                    y += 1;
                }
                furthest[(k + origin) as usize] = x;
                if x >= n && y >= m {
                    break 'search true;
                }
            }
        }
        false
    };
    if !found {
        return None;
    }

    let mut steps = Vec::new();
    let (mut x, mut y) = (n, m);
    for (d, past) in history.iter().enumerate().rev() {
        let d = d as isize;
        let at = |k: isize| past[(k + d + 1) as usize];
        let k = x - y;
        let from_k = if goes_down(&at, k, d) { k + 1 } else { k - 1 };
        let from_x = at(from_k);
        let from_y = from_x - from_k;
        while x > from_x.max(0) && y > from_y.max(0) {
            x -= 1;
            y -= 1;
            steps.push((Some(x as usize), Some(y as usize)));
        }
        if d > 0 {
            steps.push(if x == from_x {
                (None, Some(from_y as usize))
            } else {
                (Some(from_x as usize), None)
            });
            (x, y) = (from_x, from_y);
        }
    }
    steps.reverse();
    Some(steps)
}

/// Places removed and added lines from the same change beside each other.
fn side_by_side(steps: &[Step]) -> Vec<Row> {
    let mut rows = Vec::with_capacity(steps.len());
    let (mut removed, mut added) = (Vec::new(), Vec::new());
    let flush = |rows: &mut Vec<Row>, removed: &mut Vec<usize>, added: &mut Vec<usize>| {
        for i in 0..removed.len().max(added.len()) {
            let (left, right) = (removed.get(i).copied(), added.get(i).copied());
            rows.push(Row { left, right, changed: true });
        }
        removed.clear();
        added.clear();
    };
    for &(left, right) in steps {
        match (left, right) {
            (Some(l), None) => removed.push(l),
            (None, Some(r)) => added.push(r),
            _ => {
                flush(&mut rows, &mut removed, &mut added);
                rows.push(Row { left, right, changed: false });
            }
        }
    }
    flush(&mut rows, &mut removed, &mut added);
    rows
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}

fn verdict_text(verdict: &Verdict, lang: Language) -> (String, Color32) {
    match verdict {
        Verdict::Same => (lang.cmp_same().to_string(), COLOR_OK),
        Verdict::SizeDiffers(a, b) => (
            lang.cmp_size_differs(&file_ops::format_size(*a), &file_ops::format_size(*b)),
            COLOR_ERROR,
        ),
        Verdict::DiffersAt(at) => (lang.cmp_differs_at(*at), COLOR_ERROR),
        Verdict::Missing => (lang.cmp_missing().to_string(), COLOR_MUTED),
        Verdict::Error(err) => (lang.status_err_action(err), COLOR_ERROR),
    }
}

/// The comparison window: progress, then a list of files or the two texts.
pub struct CompareDialog {
    job: Option<Job>,
    report: Option<Report>,
    /// The list to return to after looking at one of its files.
    list: Option<Report>,
    only_changes: bool,
    block: usize,
    scroll_to_block: bool,
}

impl CompareDialog {
    pub fn new(pairs: Vec<Pair>, ctx: &egui::Context) -> Self {
        Self {
            job: Some(spawn(pairs, ctx.clone())),
            report: None,
            list: None,
            only_changes: false,
            block: 0,
            scroll_to_block: true,
        }
    }

    #[cfg(test)]
    pub fn report(&self) -> Option<&Report> {
        self.report.as_ref()
    }

    /// Returns `true` when the window should close.
    pub fn show(&mut self, ctx: &egui::Context, lang: Language) -> bool {
        if let Some(job) = &self.job {
            match job.rx.try_recv() {
                Ok(report) => {
                    self.report = Some(report);
                    self.job = None;
                    (self.block, self.scroll_to_block) = (0, true);
                }
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(80));
                }
                Err(TryRecvError::Disconnected) => return true,
            }
        }

        let mut close = false;
        let mut open_pair = None;
        let mut back = false;
        let wide = self.report.as_ref().is_some_and(|r| r.text.is_some());
        let screen = ctx.content_rect().size();
        let width = if wide { screen.x - 60.0 } else { (screen.x - 60.0).min(680.0) };
        egui::Window::new(lang.cmp_title())
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_width(width);
                match &self.report {
                    None => {
                        if let Some(job) = &self.job {
                            let done = job.progress.done.load(Ordering::Relaxed) as f32;
                            let total = job.progress.total.load(Ordering::Relaxed).max(1) as f32;
                            ui.add(egui::ProgressBar::new(done / total).show_percentage());
                        }
                    }
                    Some(report) => match (report.items.as_slice(), &report.text) {
                        ([item], text) => {
                            ui.label(RichText::new(item.pair.left.display().to_string()).monospace());
                            ui.label(RichText::new(item.pair.right.display().to_string()).monospace());
                            let (verdict, color) = verdict_text(&item.verdict, lang);
                            ui.label(RichText::new(verdict).strong().color(color));
                            if let Some(text) = text {
                                ui.separator();
                                show_text(
                                    ui,
                                    lang,
                                    text,
                                    &mut self.only_changes,
                                    &mut self.block,
                                    &mut self.scroll_to_block,
                                    screen.y - 260.0,
                                );
                            }
                        }
                        (items, _) => open_pair = show_list(ui, lang, items, screen.y - 220.0),
                    },
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if self.list.is_some() && ui.button(lang.cmp_back()).clicked() {
                        back = true;
                    }
                    let label = if self.job.is_some() { lang.btn_cancel() } else { lang.btn_close() };
                    close = ui.button(label).clicked();
                });
            });

        if let Some(pair) = open_pair {
            self.list = self.report.take();
            self.job = Some(spawn(vec![pair], ctx.clone()));
        }
        if back {
            self.report = self.list.take();
            self.job = None;
        }
        close
    }
}

/// Shows one line per file. Returns a pair that the user wants to look into.
fn show_list(ui: &mut egui::Ui, lang: Language, items: &[Item], height: f32) -> Option<Pair> {
    let same = items.iter().filter(|i| i.verdict == Verdict::Same).count();
    ui.label(RichText::new(lang.cmp_summary(same, items.len())).strong());
    ui.separator();
    let mut chosen = None;
    ScrollArea::vertical().max_height(height.max(120.0)).auto_shrink([false, true]).show_rows(
        ui,
        20.0,
        items.len(),
        |ui, range| {
            for item in &items[range] {
                let (verdict, color) = verdict_text(&item.verdict, lang);
                ui.horizontal(|ui| {
                    ui.set_height(20.0);
                    let differs =
                        matches!(item.verdict, Verdict::SizeDiffers(..) | Verdict::DiffersAt(_));
                    if ui.add_enabled(differs, egui::Button::new(lang.cmp_show()).small()).clicked() {
                        chosen = Some(item.pair.clone());
                    }
                    ui.label(RichText::new(file_name(&item.pair.left)).monospace());
                    ui.label(RichText::new(verdict).color(color));
                });
            }
        },
    );
    chosen
}

fn show_text(
    ui: &mut egui::Ui,
    lang: Language,
    text: &TextDiff,
    only_changes: &mut bool,
    block: &mut usize,
    scroll_to_block: &mut bool,
    height: f32,
) {
    if text.blocks.is_empty() {
        ui.label(lang.cmp_only_line_endings());
        return;
    }
    ui.horizontal(|ui| {
        let (next, previous) = ui.input(|i| (i.key_pressed(Key::N), i.key_pressed(Key::P)));
        ui.add_enabled_ui(!*only_changes, |ui| {
            if (ui.button(lang.cmp_previous()).clicked() || previous) && *block > 0 {
                *block -= 1;
                *scroll_to_block = true;
            }
            if (ui.button(lang.cmp_next()).clicked() || next) && *block + 1 < text.blocks.len() {
                *block += 1;
                *scroll_to_block = true;
            }
        });
        ui.label(lang.cmp_position(*block + 1, text.blocks.len()));
        ui.checkbox(only_changes, lang.cmp_only_changes());
    });

    let changed: Vec<usize>;
    let visible: Option<&[usize]> = if *only_changes {
        changed = (0..text.rows.len()).filter(|&i| text.rows[i].changed).collect();
        Some(&changed)
    } else {
        None
    };
    let count = visible.map_or(text.rows.len(), <[usize]>::len);
    let height = height.max(120.0);
    ui.spacing_mut().item_spacing.y = 0.0;
    let mut area = ScrollArea::vertical().max_height(height).auto_shrink([false, true]);
    if std::mem::take(scroll_to_block) && !*only_changes {
        let row = text.blocks[*block] as f32;
        area = area.vertical_scroll_offset((row * ROW_HEIGHT - height * 0.3).max(0.0));
    }
    let current = text.blocks[*block];
    area.show_rows(ui, ROW_HEIGHT, count, |ui, range| {
        for i in range {
            let index = visible.map_or(i, |v| v[i]);
            let row = text.rows[index];
            let size = Vec2::new(ui.available_width(), ROW_HEIGHT);
            let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
            let (left, right) = rect.split_left_right_at_fraction(0.5);
            let sides = [
                (left, row.left, &text.left, Color32::from_rgb(84, 38, 42)),
                (right, row.right, &text.right, Color32::from_rgb(34, 72, 46)),
            ];
            for (rect, line, lines, background) in sides {
                let painter = ui.painter().with_clip_rect(rect.shrink2(Vec2::new(2.0, 0.0)));
                let Some(line) = line else {
                    painter.rect_filled(rect, 0.0, Color32::from_rgb(38, 42, 52));
                    continue;
                };
                if row.changed {
                    painter.rect_filled(rect, 0.0, background);
                }
                let font = FontId::monospace(12.0);
                let number = rect.left_center() + Vec2::new(44.0, 0.0);
                painter.text(number, Align2::RIGHT_CENTER, line + 1, font.clone(), COLOR_MUTED);
                let content: String = lines[line].chars().take(MAX_LINE_CHARS).collect();
                let at = rect.left_center() + Vec2::new(54.0, 0.0);
                let content = content.replace('\t', "    ");
                painter.text(at, Align2::LEFT_CENTER, content, font, COLOR_FILE);
            }
            if index == current && !*only_changes {
                let marker = egui::Rect::from_min_size(rect.min, Vec2::new(3.0, ROW_HEIGHT));
                ui.painter().rect_filled(marker, 0.0, COLOR_OK);
            }
            if row.changed {
                response.on_hover_ui(|ui| {
                    for (line, lines) in [(row.left, &text.left), (row.right, &text.right)] {
                        if let Some(line) = line {
                            let content: String = lines[line].chars().take(2000).collect();
                            ui.label(RichText::new(content).monospace());
                        }
                    }
                });
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Length of the longest common subsequence, by the slow textbook method.
    fn common(a: &[usize], b: &[usize]) -> usize {
        let mut table = vec![vec![0; b.len() + 1]; a.len() + 1];
        for i in 0..a.len() {
            for j in 0..b.len() {
                table[i + 1][j + 1] = if a[i] == b[j] {
                    table[i][j] + 1
                } else {
                    table[i][j + 1].max(table[i + 1][j])
                };
            }
        }
        table[a.len()][b.len()]
    }

    #[test]
    fn diff_is_complete_and_as_short_as_possible() {
        let mut seed = 12345u64;
        let mut random = |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((seed >> 33) % n) as usize
        };
        for _ in 0..3000 {
            let a: Vec<usize> = (0..random(14)).map(|_| random(4)).collect();
            let b: Vec<usize> = (0..random(14)).map(|_| random(4)).collect();
            let steps = diff(&a, &b);
            let left: Vec<usize> = steps.iter().filter_map(|s| s.0).collect();
            let right: Vec<usize> = steps.iter().filter_map(|s| s.1).collect();
            assert_eq!(left, (0..a.len()).collect::<Vec<_>>(), "{a:?} {b:?}");
            assert_eq!(right, (0..b.len()).collect::<Vec<_>>(), "{a:?} {b:?}");
            let kept: Vec<_> = steps.iter().filter_map(|s| s.0.zip(s.1)).collect();
            assert!(kept.iter().all(|&(x, y)| a[x] == b[y]));
            assert_eq!(kept.len(), common(&a, &b), "{a:?} {b:?}");
        }
    }

    #[test]
    fn very_different_texts_are_still_shown_in_full() {
        let a: Vec<usize> = (0..3000).collect();
        let b: Vec<usize> = (5000..8000).collect();
        let steps = diff(&a, &b);
        assert_eq!(steps.len(), 6000);
        assert_eq!(side_by_side(&steps).len(), 3000);
    }

    #[test]
    fn changed_lines_stand_beside_each_other() {
        let text = TextDiff::new("one\ntwo\nthree\nfour", "one\nTWO\nthree\nfour\nfive");
        let rows: Vec<_> = text.rows.iter().map(|r| (r.left, r.right, r.changed)).collect();
        assert_eq!(rows[1], (Some(1), Some(1), true));
        assert_eq!(rows[4], (None, Some(4), true));
        assert_eq!(text.blocks, [1, 4]);
        assert!(TextDiff::new("a\r\nb\r\n", "a\nb").blocks.is_empty());
    }

    #[test]
    fn files_are_compared_by_content() {
        let dir = std::env::temp_dir().join(format!("rust_cmd_compare_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let mut big = vec![7u8; 3 * BLOCK + 10];
        fs::write(dir.join("a"), &big).unwrap();
        fs::write(dir.join("same"), &big).unwrap();
        big[2 * BLOCK + 5] = 8;
        fs::write(dir.join("late"), &big).unwrap();
        fs::write(dir.join("short"), b"x").unwrap();
        let pair = |name: &str| Pair { left: dir.join("a"), right: dir.join(name) };
        let pairs = ["same", "late", "short", "gone"].map(pair).to_vec();
        let report = compare(pairs, &Progress::default()).unwrap();
        let verdicts: Vec<_> = report.items.into_iter().map(|i| i.verdict).collect();
        let len = big.len() as u64;
        assert_eq!(
            verdicts,
            [
                Verdict::Same,
                Verdict::DiffersAt(2 * BLOCK as u64 + 5),
                Verdict::SizeDiffers(len, 1),
                Verdict::Missing
            ]
        );
        let cancelled = Progress { cancel: true.into(), ..Default::default() };
        assert!(compare(vec![pair("same")], &cancelled).is_none());
        fs::remove_dir_all(&dir).unwrap();
    }
}
