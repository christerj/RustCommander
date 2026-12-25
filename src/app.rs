use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, Color32, Context, CornerRadius, Event, FocusDirection, FontId, Frame, Key,
    Margin, Modifiers, RichText, ScrollArea, Sense, Stroke, Vec2,
};

use crate::fast_copy::{self, ConflictMode, CopyProgress, TransferOp};
use crate::file_ops::{self, DriveInfo, FileEntry};
use crate::i18n::Language;
use crate::name_index::{self, IndexProgress, NameIndex, SearchHit};
use crate::pane::{Pane, PaneError, PaneGroup, SortColumn};

const ROW_HEIGHT: f32 = 22.0;
const PREVIEW_MAX_BYTES: usize = 64 * 1024;
const QUICK_SEARCH_TIMEOUT: Duration = Duration::from_millis(1500);
const SEARCH_RESULT_LIMIT: usize = 500;

// Färgtema med tydlig kontrast mellan aktiv och inaktiv panel (Total Commander-känsla)
const COLOR_BG: Color32 = Color32::from_rgb(24, 28, 35);
const COLOR_PANEL_BG: Color32 = Color32::from_rgb(30, 34, 43);
const COLOR_HEADER_ACTIVE: Color32 = Color32::from_rgb(43, 91, 158);
const COLOR_HEADER_INACTIVE: Color32 = Color32::from_rgb(46, 52, 64);
const COLOR_CURSOR: Color32 = Color32::from_rgb(46, 94, 156);
const COLOR_CURSOR_INACTIVE: Color32 = Color32::from_rgb(48, 55, 68);
const COLOR_ROW_ALT: Color32 = Color32::from_rgb(34, 39, 49);
const COLOR_DIR: Color32 = Color32::from_rgb(240, 198, 116);
const COLOR_FILE: Color32 = Color32::from_rgb(229, 233, 240);
const COLOR_SELECTED: Color32 = Color32::from_rgb(255, 118, 117);
const COLOR_MUTED: Color32 = Color32::from_rgb(148, 158, 175);
const COLOR_BORDER: Color32 = Color32::from_rgb(58, 66, 82);
const COLOR_ERROR: Color32 = Color32::from_rgb(255, 107, 107);
const COLOR_OK: Color32 = Color32::from_rgb(152, 195, 121);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Left,
    Right,
}

enum Dialog {
    Copy {
        targets: Vec<FileEntry>,
        destination: String,
        conflict: ConflictMode,
        focus_requested: bool,
    },
    Move {
        targets: Vec<FileEntry>,
        destination: String,
        conflict: ConflictMode,
        focus_requested: bool,
    },
    MkDir {
        parent: PathBuf,
        name: String,
        focus_requested: bool,
    },
    Rename {
        target: FileEntry,
        new_name: String,
        focus_requested: bool,
    },
    Delete {
        targets: Vec<FileEntry>,
        permanent: bool,
    },
    View {
        title: String,
        content: String,
        truncated: bool,
        is_binary: bool,
        encoding: &'static str,
    },
}

/// Main application holding both tabbed pane groups, active language, dialog, transfers,
/// instant search index, and status message.
pub struct CommanderApp {
    left: PaneGroup,
    right: PaneGroup,
    active: Side,
    drives: Vec<DriveInfo>,
    lang: Language,
    dialog: Option<Dialog>,
    status: (String, bool), // (text, is_error)
    text_edit_focused: bool,
    quick_search: String,
    quick_search_at: Option<Instant>,
    quick_search_matched: bool,
    active_transfer: Option<Arc<CopyProgress>>,
    // Name index / instant search state
    name_index: Option<NameIndex>,
    index_progress: Option<Arc<IndexProgress>>,
    index_rx: Option<Receiver<NameIndex>>,
    show_search: bool,
    search_query: String,
    search_last_query: String,
    search_hits: Vec<SearchHit>,
    search_selected: usize,
    search_focus_requested: bool,
}

impl CommanderApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = COLOR_BG;
        visuals.window_fill = Color32::from_rgb(33, 38, 48);
        visuals.window_stroke = Stroke::new(1.0, COLOR_BORDER);
        visuals.extreme_bg_color = COLOR_PANEL_BG;
        cc.egui_ctx.set_visuals(visuals);

        let lang = Language::default(); // English
        let drives = file_ops::available_drives();
        let home = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| {
                drives
                    .first()
                    .map(|d| d.root.clone())
                    .unwrap_or_else(|| PathBuf::from("."))
            });

        let second_start = drives
            .first()
            .map(|d| d.root.clone())
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| home.clone());

        // Load persisted name index cache immediately if present (fast binary read).
        let cached_index = name_index::default_cache_path()
            .and_then(|p| NameIndex::load_from_file(&p).ok());

        Self {
            left: PaneGroup::new(home),
            right: PaneGroup::new(second_start),
            active: Side::Left,
            drives,
            lang,
            dialog: None,
            status: (lang.status_ready().to_string(), false),
            text_edit_focused: false,
            quick_search: String::new(),
            quick_search_at: None,
            quick_search_matched: true,
            active_transfer: None,
            name_index: cached_index,
            index_progress: None,
            index_rx: None,
            show_search: false,
            search_query: String::new(),
            search_last_query: String::new(),
            search_hits: Vec::new(),
            search_selected: 0,
            search_focus_requested: false,
        }
    }

    fn start_index_build(&mut self) {
        if self.index_progress.is_some() {
            return;
        }
        let roots: Vec<PathBuf> = self
            .drives
            .iter()
            .filter(|d| d.is_fixed)
            .map(|d| d.root.clone())
            .collect();
        let roots = if roots.is_empty() {
            vec![self.active_pane().current_dir.clone()]
        } else {
            roots
        };
        let (progress, rx) =
            name_index::spawn_build_index(roots, name_index::default_cache_path());
        self.index_progress = Some(progress);
        self.index_rx = Some(rx);
    }

    fn open_search(&mut self) {
        self.show_search = true;
        self.search_focus_requested = false;
        self.clear_quick_search();
        if self.name_index.is_none() && self.index_progress.is_none() {
            self.start_index_build();
        }
    }

    fn poll_background_tasks(&mut self, ctx: &Context) {
        // 1. Poll active Fast Copy / Move job.
        if let Some(progress) = self.active_transfer.clone() {
            if progress.is_done() {
                let is_move = progress.op == TransferOp::Move;
                let files = progress.files_done.load(Ordering::Relaxed);
                let skipped = progress.skipped.load(Ordering::Relaxed);
                let errors = progress.errors.load(Ordering::Relaxed);
                let cancelled = progress.is_cancelled();
                let first_err = progress
                    .first_error
                    .lock()
                    .ok()
                    .and_then(|g| g.clone());

                self.active_transfer = None;
                self.refresh_both();

                if cancelled {
                    self.set_err(self.lang.transfer_cancelled());
                } else if errors > 0 {
                    self.set_err(
                        self.lang
                            .transfer_done_err(errors, first_err.as_deref().unwrap_or("")),
                    );
                } else {
                    self.set_ok(self.lang.transfer_done(is_move, files, skipped));
                }
            } else {
                ctx.request_repaint_after(Duration::from_millis(80));
            }
        }

        // 2. Poll background Name Index build.
        if self.index_progress.is_some() {
            if let Some(rx) = &self.index_rx {
                if let Ok(index) = rx.try_recv() {
                    self.name_index = Some(index);
                    self.index_progress = None;
                    self.index_rx = None;
                    self.search_last_query.clear(); // re-run active search immediately
                }
            }
            if let Some(p) = &self.index_progress {
                if p.done.load(Ordering::Relaxed) {
                    self.index_progress = None;
                    self.index_rx = None;
                } else {
                    ctx.request_repaint_after(Duration::from_millis(120));
                }
            }
        }
    }

    fn clear_quick_search(&mut self) {
        self.quick_search.clear();
        self.quick_search_at = None;
        self.quick_search_matched = true;
    }

    fn apply_quick_search_text(&mut self, typed: &str) {
        for ch in typed.chars() {
            if ch.is_control() {
                continue;
            }
            // Keep Space dedicated to selecting items unless a quick search is already active.
            if ch.is_whitespace() && self.quick_search.is_empty() {
                continue;
            }

            let mut candidate = self.quick_search.clone();
            candidate.push(ch);

            let matched = if self.active_pane_mut().jump_to_prefix(&candidate) {
                self.quick_search = candidate;
                true
            } else if self.quick_search.len() == 1
                && self
                    .quick_search
                    .chars()
                    .next()
                    .is_some_and(|prev| prev.to_lowercase().eq(ch.to_lowercase()))
            {
                // Pressing the same letter repeatedly cycles to the next matching file.
                self.active_pane_mut().jump_to_next_char(ch)
            } else {
                // Keep the buffer so the badge indicates no match until timeout/Esc/Backspace.
                self.quick_search = candidate;
                false
            };

            self.quick_search_matched = matched;
            self.quick_search_at = Some(Instant::now());
        }
    }

    fn active_group_mut(&mut self) -> &mut PaneGroup {
        match self.active {
            Side::Left => &mut self.left,
            Side::Right => &mut self.right,
        }
    }

    fn active_pane(&self) -> &Pane {
        match self.active {
            Side::Left => self.left.active(),
            Side::Right => self.right.active(),
        }
    }

    fn active_pane_mut(&mut self) -> &mut Pane {
        match self.active {
            Side::Left => self.left.active_mut(),
            Side::Right => self.right.active_mut(),
        }
    }

    fn inactive_pane(&self) -> &Pane {
        match self.active {
            Side::Left => self.right.active(),
            Side::Right => self.left.active(),
        }
    }

    fn set_ok(&mut self, msg: impl Into<String>) {
        self.status = (msg.into(), false);
    }

    fn set_err(&mut self, msg: impl Into<String>) {
        self.status = (msg.into(), true);
    }

    fn refresh_both(&mut self) {
        self.left.refresh_all();
        self.right.refresh_all();
        self.drives = file_ops::available_drives();
    }

    fn swap_panes(&mut self) {
        std::mem::swap(&mut self.left, &mut self.right);
        self.set_ok(self.lang.status_swapped());
    }

    fn open_new_tab(&mut self, side: Side) {
        self.active = side;
        self.active_group_mut().new_tab();
        self.set_ok(self.lang.status_tab_opened());
    }

    fn close_tab(&mut self, side: Side, idx: usize) {
        self.active = side;
        let closed = self.active_group_mut().close_tab(idx);
        if closed {
            self.set_ok(self.lang.status_tab_closed());
        } else {
            self.set_err(self.lang.status_err_last_tab());
        }
    }

    fn open_entry(&mut self, side: Side, idx: usize) {
        self.active = side;
        let entry = match self.active_pane().entries.get(idx) {
            Some(e) => e.clone(),
            None => return,
        };

        if entry.is_parent {
            self.active_pane_mut().go_up();
        } else if entry.is_dir {
            self.active_pane_mut().navigate_to(entry.path);
        } else {
            let lang = self.lang;
            match file_ops::open_with_default_app(&entry.path) {
                Ok(()) => self.set_ok(lang.status_opened(&entry.name)),
                Err(err) => self.set_err(lang.status_err_open(&entry.name, &err.to_string())),
            }
        }
    }

    fn start_rename(&mut self) {
        let Some(entry) = self.active_pane().current_entry().cloned() else {
            return;
        };
        if entry.is_parent {
            self.set_err(self.lang.status_err_rename_parent());
            return;
        }
        let new_name = entry.name.clone();
        self.dialog = Some(Dialog::Rename {
            target: entry,
            new_name,
            focus_requested: false,
        });
    }

    fn start_view(&mut self) {
        let Some(entry) = self.active_pane().current_entry().cloned() else {
            return;
        };
        if entry.is_dir {
            self.set_err(self.lang.status_err_view_dir());
            return;
        }
        let lang = self.lang;
        match file_ops::read_text_preview(&entry.path, PREVIEW_MAX_BYTES) {
            Ok(preview) => {
                self.dialog = Some(Dialog::View {
                    title: entry.name,
                    content: preview.content,
                    truncated: preview.truncated,
                    is_binary: preview.is_binary,
                    encoding: preview.encoding,
                });
            }
            Err(err) => self.set_err(lang.status_err_read_file(&entry.name, &err.to_string())),
        }
    }

    fn start_edit(&mut self) {
        let Some(entry) = self.active_pane().current_entry().cloned() else {
            return;
        };
        if entry.is_dir {
            self.set_err(self.lang.status_err_edit_dir());
            return;
        }
        let lang = self.lang;
        match file_ops::open_in_editor(&entry.path) {
            Ok(()) => self.set_ok(lang.status_opened_editor(&entry.name)),
            Err(err) => self.set_err(lang.status_err_editor(&err.to_string())),
        }
    }

    fn start_copy(&mut self) {
        let targets = self.active_pane().action_targets();
        if targets.is_empty() {
            self.set_err(self.lang.status_err_no_copy_targets());
            return;
        }
        let destination = self.inactive_pane().current_dir.to_string_lossy().into_owned();
        self.dialog = Some(Dialog::Copy {
            targets,
            destination,
            conflict: ConflictMode::Replace,
            focus_requested: false,
        });
    }

    fn start_move(&mut self) {
        let targets = self.active_pane().action_targets();
        if targets.is_empty() {
            self.set_err(self.lang.status_err_no_move_targets());
            return;
        }
        let destination = self.inactive_pane().current_dir.to_string_lossy().into_owned();
        self.dialog = Some(Dialog::Move {
            targets,
            destination,
            conflict: ConflictMode::Replace,
            focus_requested: false,
        });
    }

    fn start_mkdir(&mut self) {
        let parent = self.active_pane().current_dir.clone();
        self.dialog = Some(Dialog::MkDir {
            parent,
            name: String::new(),
            focus_requested: false,
        });
    }

    fn start_delete(&mut self, permanent: bool) {
        let targets = self.active_pane().action_targets();
        if targets.is_empty() {
            self.set_err(self.lang.status_err_no_delete_targets());
            return;
        }
        self.dialog = Some(Dialog::Delete { targets, permanent });
    }

    fn handle_shortcuts(&mut self, ctx: &Context) {
        if self.dialog.is_some() {
            if ctx.input(|i| i.key_pressed(Key::Escape)) {
                self.dialog = None;
            }
            return;
        }

        if self.show_search {
            if ctx.input(|i| i.key_pressed(Key::Escape)) {
                self.show_search = false;
            }
            return;
        }

        // Let open popups (such as the Language dropdown) handle keyboard input normally.
        if egui::Popup::is_any_open(ctx) {
            return;
        }

        // Always intercept Tab / Shift+Tab / Ctrl+Tab / Ctrl+Shift+Tab before egui's
        // built-in focus traversal steals focus onto a button or text box (which is why
        // switching from left -> right previously got stuck).
        let (ctrl_shift_tab, ctrl_tab, plain_tab, shift_tab, ctrl_t) = ctx.input_mut(|i| {
            let cst = i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Tab);
            let ct = i.consume_key(Modifiers::COMMAND, Key::Tab);
            let st = i.consume_key(Modifiers::SHIFT, Key::Tab);
            let pt = i.consume_key(Modifiers::NONE, Key::Tab);
            let nt = i.consume_key(Modifiers::COMMAND, Key::T);
            (cst, ct, pt, st, nt)
        });

        if ctrl_shift_tab {
            ctx.memory_mut(|m| {
                m.move_focus(FocusDirection::None);
                m.stop_text_input();
            });
            self.text_edit_focused = false;
            self.clear_quick_search();
            self.active_group_mut().prev_tab();
            return;
        }
        if ctrl_tab {
            ctx.memory_mut(|m| {
                m.move_focus(FocusDirection::None);
                m.stop_text_input();
            });
            self.text_edit_focused = false;
            self.clear_quick_search();
            self.active_group_mut().next_tab();
            return;
        }
        if plain_tab || shift_tab {
            ctx.memory_mut(|m| {
                m.move_focus(FocusDirection::None);
                m.stop_text_input();
            });
            self.text_edit_focused = false;
            self.clear_quick_search();
            self.active = match self.active {
                Side::Left => Side::Right,
                Side::Right => Side::Left,
            };
            return;
        }
        if ctrl_t {
            ctx.memory_mut(|m| {
                m.move_focus(FocusDirection::None);
                m.stop_text_input();
            });
            self.text_edit_focused = false;
            self.clear_quick_search();
            let side = self.active;
            self.open_new_tab(side);
            return;
        }

        // Only pause navigation keys when the user is actually typing inside a TextEdit
        // (address bar or filter), NOT when a regular button has egui focus.
        let typing_in_input = self.text_edit_focused;

        // Prevent egui's built-in arrow-key focus traversal from jumping onto buttons/inputs.
        if !typing_in_input {
            ctx.memory_mut(|m| {
                m.move_focus(FocusDirection::None);
                if m.focused().is_some() {
                    m.stop_text_input();
                }
            });
        }

        // F-keys and Ctrl shortcuts work globally
        let (f2, f3, f4, f5, f6, f7, f8, shift_f8, alt_f7, ctrl_f, ctrl_r, ctrl_u, esc) =
            ctx.input(|i| {
                (
                    i.key_pressed(Key::F2),
                    i.key_pressed(Key::F3),
                    i.key_pressed(Key::F4),
                    i.key_pressed(Key::F5),
                    i.key_pressed(Key::F6),
                    i.key_pressed(Key::F7) && !i.modifiers.alt,
                    i.key_pressed(Key::F8) && !i.modifiers.shift,
                    i.key_pressed(Key::F8) && i.modifiers.shift,
                    i.key_pressed(Key::F7) && i.modifiers.alt,
                    i.modifiers.command && i.key_pressed(Key::F),
                    i.modifiers.command && i.key_pressed(Key::R),
                    i.modifiers.command && i.key_pressed(Key::U),
                    i.key_pressed(Key::Escape),
                )
            });

        if f2 {
            self.start_rename();
        } else if f3 {
            self.start_view();
        } else if f4 {
            self.start_edit();
        } else if f5 {
            self.start_copy();
        } else if f6 {
            self.start_move();
        } else if f7 {
            self.start_mkdir();
        } else if shift_f8 {
            self.start_delete(true);
        } else if f8 {
            self.start_delete(false);
        } else if ctrl_f || alt_f7 {
            self.open_search();
        } else if ctrl_r {
            self.refresh_both();
            self.set_ok(self.lang.status_refreshed());
        } else if ctrl_u {
            self.swap_panes();
        } else if esc && !typing_in_input {
            if !self.quick_search.is_empty() {
                self.clear_quick_search();
            } else {
                let pane = self.active_pane_mut();
                if !pane.filter.is_empty() {
                    pane.filter.clear();
                    pane.apply_filter_and_sort();
                } else {
                    pane.clear_selection();
                }
            }
        }

        if typing_in_input {
            self.clear_quick_search();
            return;
        }

        // Auto-clear quick search buffer after a short pause so typing a new letter starts fresh.
        if let Some(last) = self.quick_search_at {
            let elapsed = last.elapsed();
            if elapsed >= QUICK_SEARCH_TIMEOUT {
                self.clear_quick_search();
            } else {
                ctx.request_repaint_after(QUICK_SEARCH_TIMEOUT - elapsed);
            }
        }

        // Type-ahead quick search directly in the file list (ignore Ctrl/Alt shortcuts).
        let typed_texts: Vec<String> = ctx.input(|i| {
            if i.modifiers.command || i.modifiers.ctrl || i.modifiers.alt {
                return Vec::new();
            }
            i.events
                .iter()
                .filter_map(|ev| match ev {
                    Event::Text(text) => Some(text.clone()),
                    _ => None,
                })
                .collect()
        });
        if !typed_texts.is_empty() {
            for text in typed_texts {
                self.apply_quick_search_text(&text);
            }
            ctx.request_repaint_after(QUICK_SEARCH_TIMEOUT);
        }

        let (ctrl_w, up, down, pg_up, pg_dn, home, end, enter, back, space, ins, ctrl_a, ctrl_d) =
            ctx.input(|i| {
                (
                    i.modifiers.command && i.key_pressed(Key::W),
                    i.key_pressed(Key::ArrowUp),
                    i.key_pressed(Key::ArrowDown),
                    i.key_pressed(Key::PageUp),
                    i.key_pressed(Key::PageDown),
                    i.key_pressed(Key::Home),
                    i.key_pressed(Key::End),
                    i.key_pressed(Key::Enter),
                    i.key_pressed(Key::Backspace),
                    i.key_pressed(Key::Space),
                    i.key_pressed(Key::Insert),
                    i.modifiers.command && i.key_pressed(Key::A),
                    i.modifiers.command && i.key_pressed(Key::D),
                )
            });

        if ctrl_w {
            self.clear_quick_search();
            let side = self.active;
            let idx = self.active_group_mut().active_tab;
            self.close_tab(side, idx);
        }
        if up {
            self.clear_quick_search();
            self.active_pane_mut().move_cursor(-1);
        }
        if down {
            self.clear_quick_search();
            self.active_pane_mut().move_cursor(1);
        }
        if pg_up {
            self.clear_quick_search();
            self.active_pane_mut().move_cursor(-15);
        }
        if pg_dn {
            self.clear_quick_search();
            self.active_pane_mut().move_cursor(15);
        }
        if home {
            self.clear_quick_search();
            let pane = self.active_pane_mut();
            pane.cursor = 0;
            pane.scroll_to_cursor = true;
        }
        if end {
            self.clear_quick_search();
            let pane = self.active_pane_mut();
            if !pane.entries.is_empty() {
                pane.cursor = pane.entries.len() - 1;
                pane.scroll_to_cursor = true;
            }
        }
        if enter {
            self.clear_quick_search();
            let side = self.active;
            let idx = self.active_pane().cursor;
            self.open_entry(side, idx);
        }
        if back {
            if !self.quick_search.is_empty() {
                self.quick_search.pop();
                if self.quick_search.is_empty() {
                    self.clear_quick_search();
                } else {
                    let q = self.quick_search.clone();
                    self.quick_search_matched = self.active_pane_mut().jump_to_prefix(&q);
                    self.quick_search_at = Some(Instant::now());
                    ctx.request_repaint_after(QUICK_SEARCH_TIMEOUT);
                }
            } else {
                self.active_pane_mut().go_up();
            }
        }
        if space && self.quick_search.is_empty() || ins {
            self.clear_quick_search();
            self.active_pane_mut().toggle_select_current();
        }
        if ctrl_a {
            self.clear_quick_search();
            self.active_pane_mut().select_all();
        }
        if ctrl_d {
            self.clear_quick_search();
            self.active_pane_mut().clear_selection();
        }
    }

    fn draw_top_bar(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Rust Commander")
                    .strong()
                    .color(Color32::from_rgb(130, 178, 255)),
            );
            ui.separator();

            if ui.button(lang.btn_refresh()).clicked() {
                self.refresh_both();
                self.set_ok(lang.status_refreshed());
            }
            if ui.button(lang.btn_swap()).clicked() {
                self.swap_panes();
            }
            if ui.button(lang.btn_search()).clicked() {
                self.open_search();
            }

            let mut show_hidden = self.active_pane().show_hidden;
            if ui.checkbox(&mut show_hidden, lang.chk_show_hidden()).changed() {
                self.left.set_show_hidden(show_hidden);
                self.right.set_show_hidden(show_hidden);
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let prev_lang = self.lang;
                egui::ComboBox::from_id_salt("language_select")
                    .width(90.0)
                    .selected_text(self.lang.display_name())
                    .show_ui(ui, |ui| {
                        for option in Language::ALL {
                            ui.selectable_value(&mut self.lang, option, option.display_name());
                        }
                    });
                if self.lang != prev_lang {
                    self.set_ok(self.lang.status_language_changed());
                }
                ui.label(RichText::new(self.lang.language_label()).small().color(COLOR_MUTED));

                if ui.available_width() > 360.0 {
                    ui.separator();
                    ui.label(RichText::new(self.lang.top_hint()).small().color(COLOR_MUTED));
                }
            });
        });
    }

    fn draw_bottom_bar(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        // Classic row of F-key buttons
        let avail_w = ui.available_width();
        let btn_count = 7.0;
        let gap = 4.0;
        let btn_w = ((avail_w - gap * (btn_count - 1.0)) / btn_count).max(70.0);

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            let buttons = [
                (lang.f2_rename(), 2),
                (lang.f3_view(), 3),
                (lang.f4_edit(), 4),
                (lang.f5_copy(), 5),
                (lang.f6_move(), 6),
                (lang.f7_mkdir(), 7),
                (lang.f8_delete(), 8),
            ];
            for (label, id) in buttons {
                let is_delete = id == 8;
                let mut text = RichText::new(label).strong();
                if is_delete {
                    text = text.color(COLOR_ERROR);
                }
                if ui
                    .add_sized([btn_w, 26.0], egui::Button::new(text))
                    .clicked()
                {
                    match id {
                        2 => self.start_rename(),
                        3 => self.start_view(),
                        4 => self.start_edit(),
                        5 => self.start_copy(),
                        6 => self.start_move(),
                        7 => self.start_mkdir(),
                        8 => self.start_delete(false),
                        _ => {}
                    }
                }
            }
        });

        // Live progress bar for active background Fast Copy / Move
        if let Some(progress) = &self.active_transfer {
            ui.add_space(4.0);
            let is_move = progress.op == TransferOp::Move;
            let verb = if is_move {
                lang.transfer_moving()
            } else {
                lang.transfer_copying()
            };
            let fd = progress.files_done.load(Ordering::Relaxed);
            let ft = progress.files_total.load(Ordering::Relaxed);
            let frac = progress.fraction();
            let speed = file_ops::format_size(progress.speed_bps());
            let cur = progress
                .current_file
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            ui.horizontal(|ui| {
                ui.add(
                    egui::ProgressBar::new(frac)
                        .desired_width(220.0)
                        .text(format!("{verb}: {fd}/{ft} ({speed}/s)")),
                );
                if !cur.is_empty() {
                    ui.label(RichText::new(cur).small().color(COLOR_MUTED));
                }
                if ui.small_button(lang.transfer_cancel()).clicked() {
                    progress.cancel();
                }
            });
        }

        ui.add_space(3.0);
        let (msg, is_err) = &self.status;
        ui.label(
            RichText::new(msg)
                .small()
                .color(if *is_err { COLOR_ERROR } else { COLOR_OK }),
        );
    }

    fn draw_pane(&mut self, ui: &mut egui::Ui, side: Side) -> bool {
        let is_active = self.active == side;
        let drives = self.drives.clone();
        let lang = self.lang;

        // Collect actions so we avoid borrow conflicts with `&mut self`.
        let mut clicked_activate = false;
        let mut open_idx: Option<usize> = None;
        let mut nav_target: Option<PathBuf> = None;
        let mut go_up = false;
        let mut select_tab: Option<usize> = None;
        let mut new_tab_requested = false;
        let mut close_tab_idx: Option<usize> = None;
        let mut text_edit_has_focus = false;

        let quick_search_badge = if is_active && !self.quick_search.is_empty() {
            Some((self.quick_search.clone(), self.quick_search_matched))
        } else {
            None
        };

        let group = match side {
            Side::Left => &mut self.left,
            Side::Right => &mut self.right,
        };
        let tab_count = group.tabs.len();
        let active_tab_idx = group.active_tab;
        let tab_meta: Vec<(String, String)> = group
            .tabs
            .iter()
            .map(|t| (t.tab_title(), t.current_dir.to_string_lossy().into_owned()))
            .collect();
        let pane = group.active_mut();

        let border_color = if is_active {
            COLOR_HEADER_ACTIVE
        } else {
            COLOR_BORDER
        };

        Frame::new()
            .fill(COLOR_PANEL_BG)
            .stroke(Stroke::new(if is_active { 1.5 } else { 1.0 }, border_color))
            .corner_radius(CornerRadius::same(3))
            .inner_margin(Margin::same(4))
            .show(ui, |ui| {
                // Panelhuvud med enhetsväljare
                let header_bg = if is_active {
                    COLOR_HEADER_ACTIVE
                } else {
                    COLOR_HEADER_INACTIVE
                };
                Frame::new()
                    .fill(header_bg)
                    .corner_radius(CornerRadius::same(2))
                    .inner_margin(Margin::symmetric(6, 3))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let label = if side == Side::Left {
                                lang.pane_left()
                            } else {
                                lang.pane_right()
                            };
                            if ui
                                .add(
                                    egui::Label::new(
                                        RichText::new(format!(
                                            "{label}{}",
                                            if is_active { " ●" } else { "" }
                                        ))
                                        .strong()
                                        .color(Color32::WHITE),
                                    )
                                    .sense(Sense::click()),
                                )
                                .clicked()
                            {
                                clicked_activate = true;
                            }

                            ui.separator();

                            for drive in &drives {
                                let d_label = drive.short_label();
                                let is_current = pane.current_dir.starts_with(&drive.root);
                                let text = if is_current {
                                    RichText::new(d_label).strong().color(COLOR_DIR)
                                } else {
                                    RichText::new(d_label).color(Color32::from_gray(225))
                                };
                                let free_str = if drive.total_bytes > 0 {
                                    file_ops::format_size(drive.free_bytes)
                                } else {
                                    String::new()
                                };
                                let total_str = if drive.total_bytes > 0 {
                                    file_ops::format_size(drive.total_bytes)
                                } else {
                                    String::new()
                                };
                                let tooltip = lang.drive_tooltip(&drive.label, &free_str, &total_str);
                                if ui.small_button(text).on_hover_text(tooltip).clicked() {
                                    clicked_activate = true;
                                    nav_target = Some(drive.root.clone());
                                }
                            }
                        });
                    });

                ui.add_space(3.0);

                // Tab bar
                ScrollArea::horizontal()
                    .id_salt(match side {
                        Side::Left => "left_tabs_scroll",
                        Side::Right => "right_tabs_scroll",
                    })
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 3.0;
                            for (idx, (title, full_path)) in tab_meta.iter().enumerate() {
                                let is_cur_tab = idx == active_tab_idx;
                                let tab_bg = if is_cur_tab {
                                    if is_active {
                                        COLOR_HEADER_ACTIVE
                                    } else {
                                        Color32::from_rgb(56, 65, 82)
                                    }
                                } else {
                                    Color32::from_rgb(38, 43, 54)
                                };
                                let tab_stroke = if is_cur_tab {
                                    Stroke::new(1.0, COLOR_HEADER_ACTIVE)
                                } else {
                                    Stroke::new(1.0, COLOR_BORDER)
                                };

                                Frame::new()
                                    .fill(tab_bg)
                                    .stroke(tab_stroke)
                                    .corner_radius(CornerRadius::same(2))
                                    .inner_margin(Margin::symmetric(6, 2))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 4.0;
                                            let lbl = ui
                                                .add(
                                                    egui::Label::new(
                                                        RichText::new(title)
                                                            .small()
                                                            .strong()
                                                            .color(if is_cur_tab {
                                                                Color32::WHITE
                                                            } else {
                                                                COLOR_MUTED
                                                            }),
                                                    )
                                                    .sense(Sense::click()),
                                                )
                                                .on_hover_text(full_path);

                                            if lbl.clicked() {
                                                clicked_activate = true;
                                                select_tab = Some(idx);
                                            }
                                            if lbl.middle_clicked() && tab_count > 1 {
                                                close_tab_idx = Some(idx);
                                            }

                                            if tab_count > 1
                                                && ui
                                                    .add(
                                                        egui::Button::new(
                                                            RichText::new("×")
                                                                .small()
                                                                .color(Color32::from_gray(200)),
                                                        )
                                                        .frame(false),
                                                    )
                                                    .on_hover_text(lang.tooltip_close_tab())
                                                    .clicked()
                                            {
                                                close_tab_idx = Some(idx);
                                            }
                                        });
                                    });
                            }

                            if ui
                                .small_button("+")
                                .on_hover_text(lang.tooltip_new_tab())
                                .clicked()
                            {
                                new_tab_requested = true;
                            }
                        });
                    });

                ui.add_space(2.0);

                // Address bar + "Up" button
                ui.horizontal(|ui| {
                    if ui
                        .small_button("..")
                        .on_hover_text(lang.tooltip_go_up())
                        .clicked()
                    {
                        clicked_activate = true;
                        go_up = true;
                    }
                    let path_resp = ui.add(
                        egui::TextEdit::singleline(&mut pane.path_input)
                            .desired_width(ui.available_width() - 48.0)
                            .font(FontId::monospace(12.0)),
                    );
                    if path_resp.gained_focus() {
                        clicked_activate = true;
                    }
                    if path_resp.has_focus() {
                        text_edit_has_focus = true;
                    }
                    if path_resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        nav_target = Some(PathBuf::from(pane.path_input.trim()));
                        path_resp.surrender_focus();
                        text_edit_has_focus = false;
                    }
                    if ui.small_button(lang.btn_go()).clicked() {
                        clicked_activate = true;
                        nav_target = Some(PathBuf::from(pane.path_input.trim()));
                        path_resp.surrender_focus();
                        text_edit_has_focus = false;
                    }
                });

                // Quick filter
                ui.horizontal(|ui| {
                    ui.label(RichText::new(lang.filter_label()).small().color(COLOR_MUTED));
                    let filter_resp = ui.add(
                        egui::TextEdit::singleline(&mut pane.filter)
                            .hint_text(lang.filter_hint())
                            .desired_width(ui.available_width() - 28.0)
                            .font(FontId::proportional(12.0)),
                    );
                    if filter_resp.gained_focus() {
                        clicked_activate = true;
                    }
                    if filter_resp.has_focus() {
                        text_edit_has_focus = true;
                    }
                    if filter_resp.changed() {
                        pane.apply_filter_and_sort();
                    }
                    if ui
                        .small_button("×")
                        .on_hover_text(lang.tooltip_clear_filter())
                        .clicked()
                    {
                        pane.filter.clear();
                        pane.apply_filter_and_sort();
                    }
                });

                ui.add_space(2.0);

                // Kolumnrubriker (klickbara för sortering)
                let total_w = ui.available_width();
                let date_w = 116.0;
                let size_w = 78.0;
                let name_w = (total_w - date_w - size_w - 20.0).max(100.0);

                let sort_arrow = |col: SortColumn, cur: SortColumn, asc: bool| -> &'static str {
                    if col != cur {
                        ""
                    } else if asc {
                        " ▲"
                    } else {
                        " ▼"
                    }
                };

                Frame::new()
                    .fill(Color32::from_rgb(38, 43, 54))
                    .inner_margin(Margin::symmetric(4, 2))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let name_lbl = format!(
                                "{}{}",
                                lang.col_name(),
                                sort_arrow(SortColumn::Name, pane.sort_column, pane.sort_asc)
                            );
                            if ui
                                .add_sized(
                                    [name_w, 16.0],
                                    egui::Button::new(RichText::new(name_lbl).small().strong())
                                        .frame(false),
                                )
                                .clicked()
                            {
                                clicked_activate = true;
                                pane.toggle_sort(SortColumn::Name);
                            }

                            let size_lbl = format!(
                                "{}{}",
                                lang.col_size(),
                                sort_arrow(SortColumn::Size, pane.sort_column, pane.sort_asc)
                            );
                            if ui
                                .add_sized(
                                    [size_w, 16.0],
                                    egui::Button::new(RichText::new(size_lbl).small().strong())
                                        .frame(false),
                                )
                                .clicked()
                            {
                                clicked_activate = true;
                                pane.toggle_sort(SortColumn::Size);
                            }

                            let date_lbl = format!(
                                "{}{}",
                                lang.col_modified(),
                                sort_arrow(SortColumn::Modified, pane.sort_column, pane.sort_asc)
                            );
                            if ui
                                .add_sized(
                                    [date_w, 16.0],
                                    egui::Button::new(RichText::new(date_lbl).small().strong())
                                        .frame(false),
                                )
                                .clicked()
                            {
                                clicked_activate = true;
                                pane.toggle_sort(SortColumn::Modified);
                            }
                        });
                    });

                // Read error (if any)
                if let Some(err) = &pane.error {
                    let msg = match err {
                        PaneError::ReadDir(e) => lang.err_read_dir(e),
                        PaneError::NotFound(p) => lang.err_dir_not_found(&p.display().to_string()),
                    };
                    ui.label(RichText::new(msg).small().color(COLOR_ERROR));
                }

                // Scrollbar fillista (virtualiserad med `show_rows` så tusentals filer är snabba)
                let list_height = (ui.available_height() - 24.0).max(80.0);
                let num_rows = pane.entries.len();
                let mut scroll_area = ScrollArea::vertical()
                    .id_salt(match side {
                        Side::Left => "left_scroll",
                        Side::Right => "right_scroll",
                    })
                    .max_height(list_height)
                    .auto_shrink([false, false]);

                if pane.scroll_to_cursor && num_rows > 0 {
                    let target_y = pane.cursor as f32 * ROW_HEIGHT;
                    scroll_area = scroll_area.vertical_scroll_offset(
                        (target_y - list_height * 0.4).max(0.0),
                    );
                    pane.scroll_to_cursor = false;
                }

                scroll_area.show_rows(ui, ROW_HEIGHT, num_rows, |ui, row_range| {
                    for row in row_range {
                        let entry = &pane.entries[row];
                        let is_cursor = row == pane.cursor;
                        let is_selected = pane.selected.contains(&entry.path);

                        let (rect, resp) = ui.allocate_exact_size(
                            Vec2::new(ui.available_width(), ROW_HEIGHT),
                            Sense::click(),
                        );

                        let bg = if is_cursor {
                            if is_active {
                                COLOR_CURSOR
                            } else {
                                COLOR_CURSOR_INACTIVE
                            }
                        } else if row % 2 == 1 {
                            COLOR_ROW_ALT
                        } else {
                            Color32::TRANSPARENT
                        };

                        if bg != Color32::TRANSPARENT {
                            ui.painter().rect_filled(rect, CornerRadius::same(1), bg);
                        }

                        let text_color = if is_selected {
                            COLOR_SELECTED
                        } else if entry.is_dir {
                            COLOR_DIR
                        } else {
                            COLOR_FILE
                        };

                        let prefix = if is_selected {
                            "● "
                        } else if entry.is_parent {
                            "↩ "
                        } else if entry.is_dir {
                            "📁 "
                        } else {
                            "  "
                        };

                        let font = FontId::monospace(12.5);
                        let y_mid = rect.center().y;
                        let x_name = rect.left() + 6.0;
                        let x_size = x_name + name_w + size_w;
                        let x_date = rect.right() - 6.0;

                        // Klipp långa filnamn så de inte ritar över storlekskolumnen
                        let name_clip =
                            egui::Rect::from_min_max(rect.min, egui::pos2(x_name + name_w - 4.0, rect.max.y));
                        ui.painter().with_clip_rect(name_clip).text(
                            egui::pos2(x_name, y_mid),
                            Align2::LEFT_CENTER,
                            format!("{prefix}{}", entry.name),
                            font.clone(),
                            text_color,
                        );

                        let size_text = if entry.is_dir {
                            lang.dir_tag().to_string()
                        } else {
                            file_ops::format_size(entry.size)
                        };
                        ui.painter().text(
                            egui::pos2(x_size, y_mid),
                            Align2::RIGHT_CENTER,
                            size_text,
                            font.clone(),
                            if is_selected { COLOR_SELECTED } else { COLOR_MUTED },
                        );

                        let date_text = file_ops::format_time(entry.modified);
                        ui.painter().text(
                            egui::pos2(x_date, y_mid),
                            Align2::RIGHT_CENTER,
                            date_text,
                            FontId::monospace(11.5),
                            if is_selected { COLOR_SELECTED } else { COLOR_MUTED },
                        );

                        if resp.clicked() {
                            clicked_activate = true;
                            let ctrl = ui.input(|i| i.modifiers.command);
                            pane.cursor = row;
                            if ctrl {
                                pane.toggle_select_index(row);
                            }
                        }
                        if resp.secondary_clicked() {
                            clicked_activate = true;
                            pane.cursor = row;
                            pane.toggle_select_index(row);
                        }
                        if resp.double_clicked() {
                            clicked_activate = true;
                            pane.cursor = row;
                            open_idx = Some(row);
                        }
                    }
                });

                // Panel footer status
                ui.separator();
                let (dirs, files, total_bytes) = pane.folder_stats();
                let (sel_count, sel_bytes) = pane.selected_stats();
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(lang.folder_stats(
                            dirs,
                            files,
                            &file_ops::format_size(total_bytes),
                        ))
                        .small()
                        .color(COLOR_MUTED),
                    );
                    if let Some((query, matched)) = &quick_search_badge {
                        ui.separator();
                        ui.label(
                            RichText::new(lang.quick_search_label(query))
                                .small()
                                .strong()
                                .color(if *matched { COLOR_DIR } else { COLOR_ERROR }),
                        );
                    }
                    if sel_count > 0 {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new(lang.selected_stats(
                                    sel_count,
                                    &file_ops::format_size(sel_bytes),
                                ))
                                .small()
                                .strong()
                                .color(COLOR_SELECTED),
                            );
                        });
                    }
                });
            });

        if clicked_activate {
            if self.active != side {
                self.clear_quick_search();
            }
            self.active = side;
        }
        if let Some(idx) = select_tab {
            self.clear_quick_search();
            self.active = side;
            self.active_group_mut().active_tab = idx;
        }
        if new_tab_requested {
            self.clear_quick_search();
            self.open_new_tab(side);
        }
        if let Some(idx) = close_tab_idx {
            self.clear_quick_search();
            self.close_tab(side, idx);
        }
        if go_up {
            self.clear_quick_search();
            self.active_pane_mut().go_up();
        }
        if let Some(dir) = nav_target {
            self.clear_quick_search();
            self.active_pane_mut().navigate_to(dir);
        }
        if let Some(idx) = open_idx {
            self.clear_quick_search();
            self.open_entry(side, idx);
        }

        text_edit_has_focus
    }

    fn draw_dialog(&mut self, ctx: &Context) {
        let mut close = false;
        let mut pending_result: Option<Result<String, String>> = None;
        let mut pending_transfer: Option<(TransferOp, Vec<PathBuf>, PathBuf, ConflictMode)> = None;
        let lang = self.lang;

        let Some(dialog) = &mut self.dialog else {
            return;
        };

        match dialog {
            Dialog::Copy {
                targets,
                destination,
                conflict,
                focus_requested,
            } => {
                egui::Window::new(lang.dlg_copy_title())
                    .collapsible(false)
                    .resizable(false)
                    .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                    .show(ctx, |ui| {
                        ui.set_min_width(420.0);
                        ui.label(lang.dlg_copy_prompt(targets.len()));
                        let edit = ui.add(
                            egui::TextEdit::singleline(destination).desired_width(f32::INFINITY),
                        );
                        if !*focus_requested {
                            edit.request_focus();
                            *focus_requested = true;
                        }
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(lang.conflict_label()).small().color(COLOR_MUTED));
                            ui.radio_value(conflict, ConflictMode::Replace, lang.conflict_replace());
                            ui.radio_value(conflict, ConflictMode::Skip, lang.conflict_skip());
                            ui.radio_value(conflict, ConflictMode::KeepBoth, lang.conflict_keep_both());
                        });
                        let enter = ui.input(|i| i.key_pressed(Key::Enter));
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if ui.button(lang.dlg_copy_confirm()).clicked() || enter {
                                let dst = PathBuf::from(destination.trim());
                                let srcs: Vec<PathBuf> = targets.iter().map(|t| t.path.clone()).collect();
                                pending_transfer = Some((TransferOp::Copy, srcs, dst, *conflict));
                                close = true;
                            }
                            if ui.button(lang.btn_cancel()).clicked() {
                                close = true;
                            }
                        });
                    });
            }
            Dialog::Move {
                targets,
                destination,
                conflict,
                focus_requested,
            } => {
                egui::Window::new(lang.dlg_move_title())
                    .collapsible(false)
                    .resizable(false)
                    .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                    .show(ctx, |ui| {
                        ui.set_min_width(420.0);
                        ui.label(lang.dlg_move_prompt(targets.len()));
                        let edit = ui.add(
                            egui::TextEdit::singleline(destination).desired_width(f32::INFINITY),
                        );
                        if !*focus_requested {
                            edit.request_focus();
                            *focus_requested = true;
                        }
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(lang.conflict_label()).small().color(COLOR_MUTED));
                            ui.radio_value(conflict, ConflictMode::Replace, lang.conflict_replace());
                            ui.radio_value(conflict, ConflictMode::Skip, lang.conflict_skip());
                            ui.radio_value(conflict, ConflictMode::KeepBoth, lang.conflict_keep_both());
                        });
                        let enter = ui.input(|i| i.key_pressed(Key::Enter));
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if ui.button(lang.dlg_move_confirm()).clicked() || enter {
                                let dst = PathBuf::from(destination.trim());
                                let srcs: Vec<PathBuf> = targets.iter().map(|t| t.path.clone()).collect();
                                pending_transfer = Some((TransferOp::Move, srcs, dst, *conflict));
                                close = true;
                            }
                            if ui.button(lang.btn_cancel()).clicked() {
                                close = true;
                            }
                        });
                    });
            }
            Dialog::MkDir {
                parent,
                name,
                focus_requested,
            } => {
                egui::Window::new(lang.dlg_mkdir_title())
                    .collapsible(false)
                    .resizable(false)
                    .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                    .show(ctx, |ui| {
                        ui.set_min_width(360.0);
                        ui.label(lang.dlg_mkdir_prompt(&parent.display().to_string()));
                        let edit = ui.add(
                            egui::TextEdit::singleline(name)
                                .hint_text(lang.dlg_mkdir_hint())
                                .desired_width(f32::INFINITY),
                        );
                        if !*focus_requested {
                            edit.request_focus();
                            *focus_requested = true;
                        }
                        let enter = ui.input(|i| i.key_pressed(Key::Enter));
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if ui.button(lang.dlg_mkdir_confirm()).clicked() || enter {
                                pending_result = Some(match file_ops::create_dir(parent, name) {
                                    Ok(p) => Ok(lang.status_created_dir(&p.display().to_string())),
                                    Err(e) => Err(lang.status_err_create_dir(&e.to_string())),
                                });
                                close = true;
                            }
                            if ui.button(lang.btn_cancel()).clicked() {
                                close = true;
                            }
                        });
                    });
            }
            Dialog::Rename {
                target,
                new_name,
                focus_requested,
            } => {
                egui::Window::new(lang.dlg_rename_title())
                    .collapsible(false)
                    .resizable(false)
                    .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                    .show(ctx, |ui| {
                        ui.set_min_width(360.0);
                        ui.label(lang.dlg_rename_prompt(&target.name));
                        let edit = ui.add(
                            egui::TextEdit::singleline(new_name).desired_width(f32::INFINITY),
                        );
                        if !*focus_requested {
                            edit.request_focus();
                            *focus_requested = true;
                        }
                        let enter = ui.input(|i| i.key_pressed(Key::Enter));
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if ui.button(lang.dlg_rename_confirm()).clicked() || enter {
                                pending_result =
                                    Some(match file_ops::rename_entry(&target.path, new_name) {
                                        Ok(_) => Ok(lang.status_renamed(new_name.trim())),
                                        Err(e) => Err(lang.status_err_rename(&e.to_string())),
                                    });
                                close = true;
                            }
                            if ui.button(lang.btn_cancel()).clicked() {
                                close = true;
                            }
                        });
                    });
            }
            Dialog::Delete { targets, permanent } => {
                let title = if *permanent {
                    lang.dlg_delete_title()
                } else {
                    lang.dlg_delete_title_recycle()
                };
                egui::Window::new(title)
                    .collapsible(false)
                    .resizable(false)
                    .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                    .show(ctx, |ui| {
                        ui.set_min_width(400.0);
                        let prompt = if *permanent {
                            RichText::new(lang.dlg_delete_prompt(targets.len())).color(COLOR_ERROR)
                        } else {
                            RichText::new(lang.dlg_delete_prompt_recycle(targets.len()))
                        };
                        ui.label(prompt);
                        ui.add_space(4.0);
                        for t in targets.iter().take(6) {
                            ui.label(RichText::new(format!("• {}", t.name)).small());
                        }
                        if targets.len() > 6 {
                            ui.label(
                                RichText::new(lang.dlg_delete_more(targets.len() - 6))
                                    .small()
                                    .color(COLOR_MUTED),
                            );
                        }
                        ui.add_space(6.0);
                        ui.checkbox(permanent, lang.dlg_delete_permanent_checkbox());
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            let enter = ui.input(|i| i.key_pressed(Key::Enter));
                            let confirm_btn = if *permanent {
                                RichText::new(lang.dlg_delete_confirm()).color(COLOR_ERROR)
                            } else {
                                RichText::new(lang.dlg_delete_confirm_recycle()).strong()
                            };
                            if ui.button(confirm_btn).clicked() || enter {
                                let mut ok = 0;
                                let mut first_err = None;
                                for t in targets.iter() {
                                    let res = if *permanent {
                                        file_ops::remove_entry(&t.path)
                                    } else {
                                        file_ops::move_to_recycle_bin(&t.path)
                                    };
                                    match res {
                                        Ok(()) => ok += 1,
                                        Err(e) => {
                                            if first_err.is_none() {
                                                first_err = Some(format!("{}: {e}", t.name));
                                            }
                                        }
                                    }
                                }
                                pending_result = Some(match (*permanent, first_err) {
                                    (true, None) => Ok(lang.status_deleted(ok)),
                                    (true, Some(e)) => Err(lang.status_deleted_err(ok, &e)),
                                    (false, None) => Ok(lang.status_recycled(ok)),
                                    (false, Some(e)) => Err(lang.status_recycled_err(ok, &e)),
                                });
                                close = true;
                            }
                            if ui.button(lang.btn_cancel()).clicked() {
                                close = true;
                            }
                        });
                    });
            }
            Dialog::View {
                title,
                content,
                truncated,
                is_binary,
                encoding,
            } => {
                egui::Window::new(lang.dlg_view_title_enc(title, encoding))
                    .collapsible(false)
                    .resizable(true)
                    .default_size(Vec2::new(720.0, 500.0))
                    .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                    .show(ctx, |ui| {
                        let shown_text = if *is_binary {
                            format!("{}{}", lang.dlg_view_binary_header(), content)
                        } else {
                            content.clone()
                        };
                        ScrollArea::both().max_height(430.0).show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut shown_text.as_str())
                                    .font(FontId::monospace(12.5))
                                    .desired_width(f32::INFINITY),
                            );
                        });
                        if *truncated {
                            ui.label(
                                RichText::new(lang.dlg_view_truncated())
                                    .small()
                                    .color(COLOR_MUTED),
                            );
                        }
                        if ui.button(lang.btn_close()).clicked() {
                            close = true;
                        }
                    });
            }
        }

        if close {
            self.dialog = None;
        }
        if let Some((op, srcs, dst, conflict)) = pending_transfer {
            let is_move = op == TransferOp::Move;
            let progress = fast_copy::spawn_transfer(op, srcs, dst, conflict);
            self.active_transfer = Some(progress);
            self.set_ok(lang.transfer_started(is_move));
        }
        if let Some(result) = pending_result {
            self.refresh_both();
            match result {
                Ok(msg) => self.set_ok(msg),
                Err(msg) => self.set_err(msg),
            }
        }
    }

    fn draw_search_window(&mut self, ctx: &Context) {
        if !self.show_search {
            return;
        }
        let lang = self.lang;
        let mut open = self.show_search;
        let mut rebuild = false;
        let mut jump_to: Option<SearchHit> = None;

        // Re-run search only when query changed (or index just finished loading).
        if self.search_query != self.search_last_query {
            self.search_last_query = self.search_query.clone();
            self.search_selected = 0;
            if let Some(idx) = &self.name_index {
                self.search_hits = idx.search(&self.search_query, SEARCH_RESULT_LIMIT);
            } else {
                self.search_hits.clear();
            }
        }

        egui::Window::new(lang.search_title())
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size(Vec2::new(760.0, 480.0))
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut self.search_query)
                            .hint_text(lang.search_hint())
                            .desired_width(ui.available_width() - 120.0),
                    );
                    if !self.search_focus_requested {
                        edit.request_focus();
                        self.search_focus_requested = true;
                    }
                    if ui
                        .add_enabled(
                            self.index_progress.is_none(),
                            egui::Button::new(lang.search_btn_rebuild()),
                        )
                        .clicked()
                    {
                        rebuild = true;
                    }
                });

                ui.add_space(4.0);
                if let Some(p) = &self.index_progress {
                    let entries = p.entries_seen.load(Ordering::Relaxed);
                    let dirs = p.dirs_seen.load(Ordering::Relaxed);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(
                            RichText::new(lang.search_indexing(entries, dirs))
                                .small()
                                .color(COLOR_DIR),
                        );
                        if ui.small_button(lang.transfer_cancel()).clicked() {
                            p.cancel.store(true, Ordering::Relaxed);
                        }
                    });
                } else if let Some(idx) = &self.name_index {
                    ui.label(
                        RichText::new(lang.search_index_stats(
                            idx.len(),
                            idx.unique_names(),
                            idx.built_secs,
                        ))
                        .small()
                        .color(COLOR_MUTED),
                    );
                }

                ui.separator();

                let hit_count = self.search_hits.len();
                let (up, down, enter) = ui.input(|i| {
                    (
                        i.key_pressed(Key::ArrowUp),
                        i.key_pressed(Key::ArrowDown),
                        i.key_pressed(Key::Enter),
                    )
                });
                if up && self.search_selected > 0 {
                    self.search_selected -= 1;
                }
                if down && self.search_selected + 1 < hit_count {
                    self.search_selected += 1;
                }
                if enter && let Some(hit) = self.search_hits.get(self.search_selected) {
                    jump_to = Some(hit.clone());
                }

                if !self.search_query.trim().is_empty() {
                    if hit_count == 0 {
                        ui.label(RichText::new(lang.search_no_matches()).color(COLOR_MUTED));
                    } else {
                        ui.label(
                            RichText::new(lang.search_hits(
                                hit_count,
                                hit_count >= SEARCH_RESULT_LIMIT,
                            ))
                            .small()
                            .color(COLOR_OK),
                        );
                    }
                }

                ScrollArea::vertical()
                    .id_salt("search_results_scroll")
                    .max_height(330.0)
                    .auto_shrink([false, false])
                    .show_rows(ui, ROW_HEIGHT, hit_count, |ui, range| {
                        for row in range {
                            let hit = &self.search_hits[row];
                            let is_sel = row == self.search_selected;
                            let (rect, resp) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), ROW_HEIGHT),
                                Sense::click(),
                            );
                            if is_sel {
                                ui.painter()
                                    .rect_filled(rect, CornerRadius::same(2), COLOR_CURSOR);
                            } else if row % 2 == 1 {
                                ui.painter()
                                    .rect_filled(rect, CornerRadius::same(1), COLOR_ROW_ALT);
                            }
                            let prefix = if hit.is_dir { "📁 " } else { "  " };
                            let color = if hit.is_dir { COLOR_DIR } else { COLOR_FILE };
                            let path_clip = egui::Rect::from_min_max(
                                rect.min,
                                egui::pos2(rect.right() - 84.0, rect.max.y),
                            );
                            ui.painter().with_clip_rect(path_clip).text(
                                egui::pos2(rect.left() + 6.0, rect.center().y),
                                Align2::LEFT_CENTER,
                                format!("{prefix}{}", hit.path.display()),
                                FontId::monospace(12.0),
                                color,
                            );
                            let size_text = if hit.is_dir {
                                lang.dir_tag().to_string()
                            } else {
                                file_ops::format_size(hit.size)
                            };
                            ui.painter().text(
                                egui::pos2(rect.right() - 6.0, rect.center().y),
                                Align2::RIGHT_CENTER,
                                size_text,
                                FontId::monospace(11.5),
                                COLOR_MUTED,
                            );
                            if resp.clicked() {
                                self.search_selected = row;
                            }
                            if resp.double_clicked() {
                                jump_to = Some(hit.clone());
                            }
                        }
                    });

                ui.add_space(4.0);
                ui.label(RichText::new(lang.search_hint_jump()).small().color(COLOR_MUTED));
            });

        self.show_search = open;
        if rebuild {
            self.start_index_build();
        }
        if let Some(hit) = jump_to {
            self.active_pane_mut()
                .navigate_and_select(hit.parent_dir, &hit.path);
            self.show_search = false;
            self.text_edit_focused = false;
            ctx.memory_mut(|m| {
                m.move_focus(FocusDirection::None);
                m.stop_text_input();
            });
        }
    }
}

impl eframe::App for CommanderApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_background_tasks(&ctx);
        self.handle_shortcuts(&ctx);

        egui::Panel::top("top_bar")
            .frame(
                Frame::new()
                    .fill(Color32::from_rgb(20, 24, 31))
                    .inner_margin(Margin::symmetric(8, 5)),
            )
            .show(ui, |ui| {
                self.draw_top_bar(ui);
            });

        egui::Panel::bottom("bottom_bar")
            .frame(
                Frame::new()
                    .fill(Color32::from_rgb(20, 24, 31))
                    .inner_margin(Margin::symmetric(8, 6)),
            )
            .show(ui, |ui| {
                self.draw_bottom_bar(ui);
            });

        egui::CentralPanel::default()
            .frame(Frame::new().fill(COLOR_BG).inner_margin(Margin::same(6)))
            .show(ui, |ui| {
                let mut any_text_edit_focused = false;
                ui.columns(2, |cols| {
                    any_text_edit_focused |= self.draw_pane(&mut cols[0], Side::Left);
                    any_text_edit_focused |= self.draw_pane(&mut cols[1], Side::Right);
                });
                self.text_edit_focused = any_text_edit_focused;
            });

        self.draw_dialog(&ctx);
        self.draw_search_window(&ctx);
    }
}
