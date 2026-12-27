use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, Color32, Context, CornerRadius, Event, FocusDirection, FontId, Frame, Key,
    Margin, Modifiers, RichText, ScrollArea, Sense, Stroke, Vec2,
};

use crate::batch_rename::{self, BatchRenameDialog, Renames};
use crate::compare::{CompareDialog, Pair};
use crate::fast_copy::{self, ConflictMode, CopyProgress, TransferOp};
use crate::file_ops::{self, ClipboardFiles, DriveInfo, FileEntry};
use crate::i18n::Language;
use crate::name_index::{self, IndexProgress, NameIndex, SearchHit};
use crate::pane::{Pane, PaneError, PaneGroup, SortColumn};
use crate::places::{self, Place, PlaceKind, Places};
use crate::shell_menu::{self, MenuFor};

const ROW_HEIGHT: f32 = 22.0;
const PREVIEW_MAX_BYTES: usize = 64 * 1024;
const QUICK_SEARCH_TIMEOUT: Duration = Duration::from_millis(1500);
const SEARCH_RESULT_LIMIT: usize = 500;
/// Opening the search window rebuilds an index older than this in the background.
const INDEX_MAX_AGE_SECS: u64 = 60 * 60;

// Färgtema med tydlig kontrast mellan aktiv och inaktiv panel (Total Commander-känsla)
const COLOR_BG: Color32 = Color32::from_rgb(24, 28, 35);
const COLOR_PANEL_BG: Color32 = Color32::from_rgb(30, 34, 43);
const COLOR_HEADER_ACTIVE: Color32 = Color32::from_rgb(43, 91, 158);
const COLOR_HEADER_INACTIVE: Color32 = Color32::from_rgb(46, 52, 64);
const COLOR_CURSOR: Color32 = Color32::from_rgb(46, 94, 156);
const COLOR_CURSOR_INACTIVE: Color32 = Color32::from_rgb(48, 55, 68);
const COLOR_ROW_ALT: Color32 = Color32::from_rgb(34, 39, 49);
const COLOR_DIR: Color32 = Color32::from_rgb(240, 198, 116);
pub const COLOR_FILE: Color32 = Color32::from_rgb(229, 233, 240);
const COLOR_SELECTED: Color32 = Color32::from_rgb(255, 118, 117);
pub const COLOR_MUTED: Color32 = Color32::from_rgb(148, 158, 175);
const COLOR_BORDER: Color32 = Color32::from_rgb(58, 66, 82);
/// Background of text boxes in dialogs, dark enough to stand out.
pub const COLOR_FIELD: Color32 = Color32::from_rgb(17, 20, 26);
pub const COLOR_ERROR: Color32 = Color32::from_rgb(255, 107, 107);
pub const COLOR_OK: Color32 = Color32::from_rgb(152, 195, 121);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Left,
    Right,
}

/// Scroll offset that places row `row` of a `show_rows` list 40% down the visible area.
/// `show_rows` adds the item spacing between rows, so it has to be counted here too.
fn row_scroll_offset(ui: &egui::Ui, row: usize, list_height: f32) -> f32 {
    let row_pitch = ROW_HEIGHT + ui.spacing().item_spacing.y;
    (row as f32 * row_pitch - list_height * 0.4).max(0.0)
}

/// What the user chose in a dialog's button row during this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogChoice {
    None,
    Confirm,
    Cancel,
}

/// Draws the confirm and cancel buttons. Enter confirms, but only when it is not aimed at
/// another focused widget, such as the Cancel button or a checkbox.
fn dialog_buttons(
    ui: &mut egui::Ui,
    confirm: impl Into<egui::WidgetText>,
    cancel: &str,
) -> DialogChoice {
    dialog_buttons_if(ui, true, confirm, cancel)
}

/// As `dialog_buttons`, but nothing can be confirmed until `ready`.
pub fn dialog_buttons_if(
    ui: &mut egui::Ui,
    ready: bool,
    confirm: impl Into<egui::WidgetText>,
    cancel: &str,
) -> DialogChoice {
    let confirm = ui.add_enabled(ready, egui::Button::new(confirm.into()));
    let cancel = ui.button(cancel);
    let enter = ui.input(|i| i.key_pressed(Key::Enter));
    // A single-line text box gives up focus on Enter, so typing a name and pressing Enter works.
    let enter_is_free = ui.memory(|m| m.focused().is_none());

    if cancel.clicked() {
        DialogChoice::Cancel
    } else if confirm.clicked() || (ready && enter && enter_is_free) {
        DialogChoice::Confirm
    } else {
        DialogChoice::None
    }
}

/// An action that can be chosen from the menu bar or a context menu.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Command {
    Open,
    OpenWith,
    OpenNewTab,
    View,
    Edit,
    CopyTo,
    MoveTo,
    Rename,
    Recycle,
    Delete,
    NewFolder,
    NewTab,
    CloseTab,
    Properties,
    FolderProperties,
    Exit,
    Cut,
    Copy,
    Paste,
    CopyPath,
    CopyName,
    SelectAll,
    ClearSelection,
    InvertSelection,
    Refresh,
    Swap,
    SameFolder,
    ToggleHidden,
    Sort(SortColumn),
    SetLanguage(Language),
    Up,
    Home,
    GoTo(PathBuf),
    Search,
    RebuildIndex,
    Explorer,
    Terminal,
    /// The Windows menu for the selected files.
    WindowsMenu,
    /// The Windows menu for the current folder.
    WindowsFolderMenu,
    Favorites,
    /// Adds the current folder.
    AddFavorite,
    /// Adds the folder under the cursor.
    AddEntryFavorite,
    AddDevice,
    RemoveDevice(PathBuf),
    ConnectDrive,
    DisconnectDrive,
    Compare,
    BatchRename,
    UndoRename,
    Shortcuts,
    About,
}

/// Collects the command chosen in an open menu.
struct MenuUi<'a> {
    ui: &'a mut egui::Ui,
    chosen: &'a mut Option<Command>,
}

impl MenuUi<'_> {
    fn item(&mut self, enabled: bool, label: &str, shortcut: &str, command: Command) {
        let button = egui::Button::new(label).shortcut_text(shortcut);
        if self.ui.add_enabled(enabled, button).clicked() {
            *self.chosen = Some(command);
            self.ui.close();
        }
    }

    fn check(&mut self, checked: bool, label: &str, command: Command) {
        if self.ui.selectable_label(checked, label).clicked() {
            *self.chosen = Some(command);
            self.ui.close();
        }
    }

    fn separator(&mut self) {
        self.ui.separator();
    }
}

/// What the items in a menu can act on.
#[derive(Clone, Copy)]
struct MenuTarget {
    /// The cursor is on a file or folder (not `..`).
    entry: bool,
    is_dir: bool,
    /// At least one file or folder is selected or under the cursor.
    any: bool,
}

impl MenuTarget {
    fn of(pane: &Pane) -> Self {
        let current = pane.current_entry().filter(|e| !e.is_parent);
        Self {
            entry: current.is_some(),
            is_dir: current.is_some_and(|e| e.is_dir),
            any: !pane.action_targets().is_empty(),
        }
    }
}

fn clipboard_items(menu: &mut MenuUi<'_>, lang: Language, target: MenuTarget) {
    menu.item(target.any, lang.cmd_cut(), "Ctrl+X", Command::Cut);
    menu.item(target.any, lang.cmd_copy(), "Ctrl+C", Command::Copy);
    let can_paste = file_ops::clipboard_has_files();
    menu.item(can_paste, lang.cmd_paste(), "Ctrl+V", Command::Paste);
}

/// Context menu for a file or folder row.
fn entry_menu(menu: &mut MenuUi<'_>, lang: Language, target: MenuTarget) {
    menu.item(true, lang.cmd_open(), "Enter", Command::Open);
    if target.is_dir {
        menu.item(true, lang.cmd_open_new_tab(), "", Command::OpenNewTab);
        menu.item(true, lang.cmd_add_entry_favorite(), "", Command::AddEntryFavorite);
    } else {
        menu.item(true, lang.cmd_open_with(), "", Command::OpenWith);
        menu.item(true, lang.cmd_view(), "F3", Command::View);
        menu.item(true, lang.cmd_edit(), "F4", Command::Edit);
        menu.item(true, lang.cmd_compare(), "Shift+F3", Command::Compare);
    }
    menu.separator();
    clipboard_items(menu, lang, target);
    menu.item(true, lang.cmd_copy_path(), "", Command::CopyPath);
    menu.separator();
    menu.item(true, lang.cmd_copy_to(), "F5", Command::CopyTo);
    menu.item(true, lang.cmd_move_to(), "F6", Command::MoveTo);
    menu.item(true, lang.cmd_rename(), "F2", Command::Rename);
    menu.item(true, lang.cmd_batch_rename(), "Ctrl+M", Command::BatchRename);
    menu.item(true, lang.cmd_recycle(), "F8", Command::Recycle);
    menu.item(true, lang.cmd_delete(), "Shift+F8", Command::Delete);
    menu.separator();
    menu.item(true, lang.cmd_explorer(), "", Command::Explorer);
    menu.item(true, lang.cmd_properties(), "", Command::Properties);
    menu.separator();
    menu.item(true, lang.cmd_windows_menu(), lang.key_windows_menu(), Command::WindowsMenu);
}

/// Context menu for `..` and the empty area below the files.
fn folder_menu(menu: &mut MenuUi<'_>, lang: Language) {
    menu.item(true, lang.cmd_up(), "Backspace", Command::Up);
    menu.item(true, lang.cmd_refresh(), "Ctrl+R", Command::Refresh);
    menu.separator();
    let can_paste = file_ops::clipboard_has_files();
    menu.item(can_paste, lang.cmd_paste(), "Ctrl+V", Command::Paste);
    menu.item(true, lang.cmd_new_folder(), "F7", Command::NewFolder);
    menu.item(true, lang.cmd_select_all(), "Ctrl+A", Command::SelectAll);
    menu.separator();
    menu.item(true, lang.cmd_terminal(), "", Command::Terminal);
    menu.item(true, lang.cmd_folder_properties(), "", Command::FolderProperties);
    menu.separator();
    menu.item(true, lang.cmd_windows_menu(), lang.key_windows_menu(), Command::WindowsFolderMenu);
}

/// The menu behind the button next to the drives.
fn device_menu(menu: &mut MenuUi<'_>, lang: Language) {
    menu.item(true, lang.cmd_connect_drive(), "", Command::ConnectDrive);
    menu.item(true, lang.cmd_disconnect_drive(), "", Command::DisconnectDrive);
    menu.separator();
    menu.item(true, lang.cmd_add_device(), "", Command::AddDevice);
}

fn favorites_menu(menu: &mut MenuUi<'_>, lang: Language, favorites: &[Place]) {
    for place in favorites {
        menu.item(true, &place.name, "", Command::GoTo(place.path.clone()));
    }
    if !favorites.is_empty() {
        menu.separator();
    }
    menu.item(true, lang.cmd_add_favorite(), "", Command::AddFavorite);
    menu.item(true, lang.cmd_favorites(), "Ctrl+D", Command::Favorites);
}

fn device_button(ui: &mut egui::Ui, text: String, is_current: bool) -> egui::Response {
    let (fill, color) = if is_current {
        (COLOR_DIR, Color32::from_rgb(24, 28, 35))
    } else {
        (Color32::from_rgb(62, 72, 92), Color32::from_gray(235))
    };
    let button = egui::Button::new(RichText::new(text).color(color)).fill(fill);
    ui.add(button.min_size(Vec2::new(0.0, 20.0)))
}

/// A folder on another computer that is being contacted before a pane opens it.
struct PendingVisit {
    side: Side,
    /// Where the pane was. If the user has moved on, the answer is ignored.
    from: PathBuf,
    path: PathBuf,
    rx: Receiver<std::io::Result<()>>,
}

struct RunningRename {
    renames: Renames,
    is_undo: bool,
    rx: Receiver<Result<(), String>>,
}

enum Dialog {
    Favorites {
        selected: usize,
    },
    AddPlace {
        kind: PlaceKind,
        name: String,
        path: String,
        focus_requested: bool,
    },
    Compare(Box<CompareDialog>),
    BatchRename(Box<BatchRenameDialog>),
    Shortcuts,
    About,
    Copy {
        targets: Vec<PathBuf>,
        destination: String,
        conflict: ConflictMode,
        focus_requested: bool,
    },
    Move {
        targets: Vec<PathBuf>,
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
    /// Running copies, moves and deletes, oldest first.
    active_transfers: Vec<Arc<CopyProgress>>,
    /// The user closed the window during a transfer; exit once all have stopped cleanly.
    close_after_transfer: bool,
    /// Labels and free space on their way from a background thread.
    drives_rx: Option<Receiver<Vec<DriveInfo>>>,
    places: Places,
    pending_visit: Option<PendingVisit>,
    running_rename: Option<RunningRename>,
    /// The latest rename of several files, for undoing it.
    last_rename: Option<Renames>,
    /// Windows menus that are open or still running a command.
    shell_menus: Vec<Receiver<Result<(), String>>>,
    /// Replaced in tests, which must not open menus on the desktop.
    open_shell_menu: fn(MenuFor, Context) -> Receiver<Result<(), String>>,
    dialog_was_open: bool,
    paste_keys_were_down: bool,
    // Name index / instant search state
    name_index: Option<NameIndex>,
    index_progress: Option<Arc<IndexProgress>>,
    index_rx: Option<Receiver<NameIndex>>,
    show_search: bool,
    search_query: String,
    search_last_query: String,
    search_hits: Vec<SearchHit>,
    search_selected: usize,
    /// The index changed, so repeat the search but keep the selected result.
    search_index_changed: bool,
    search_scroll_to_selected: bool,
    search_focus_requested: bool,
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
}

impl CommanderApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        // Load persisted name index cache immediately if present (fast binary read).
        let cached_index = name_index::default_cache_path()
            .and_then(|p| NameIndex::load_from_file(&p).ok());
        let mut app = Self::with_index(&cc.egui_ctx, cached_index);
        app.places = Places::with_file(places::default_file());
        app.reload_places();
        app
    }

    fn with_index(ctx: &Context, cached_index: Option<NameIndex>) -> Self {
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = COLOR_BG;
        visuals.window_fill = Color32::from_rgb(33, 38, 48);
        visuals.window_stroke = Stroke::new(1.0, COLOR_BORDER);
        visuals.extreme_bg_color = COLOR_PANEL_BG;
        ctx.set_visuals(visuals);

        let lang = Language::default(); // English
        let drives = file_ops::list_drives();
        let home = home_dir()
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

        let mut app = Self {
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
            active_transfers: Vec::new(),
            close_after_transfer: false,
            drives_rx: None,
            places: Places::default(),
            pending_visit: None,
            running_rename: None,
            last_rename: None,
            shell_menus: Vec::new(),
            open_shell_menu: |target, ctx| shell_menu::open(target, move || ctx.request_repaint()),
            dialog_was_open: false,
            paste_keys_were_down: false,
            name_index: cached_index,
            index_progress: None,
            index_rx: None,
            show_search: false,
            search_query: String::new(),
            search_last_query: String::new(),
            search_hits: Vec::new(),
            search_selected: 0,
            search_index_changed: false,
            search_scroll_to_selected: false,
            search_focus_requested: false,
        };
        app.refresh_drives();
        app
    }

    /// Updates the drive letters at once and fetches labels and free space in the background,
    /// because an unreachable network drive can take a long time to answer.
    fn refresh_drives(&mut self) {
        let mut drives = file_ops::list_drives();
        for drive in &mut drives {
            if let Some(known) = self.drives.iter().find(|d| d.root == drive.root) {
                let (is_fixed, is_remote) = (drive.is_fixed, drive.is_remote);
                *drive = DriveInfo { is_fixed, is_remote, ..known.clone() };
            }
        }
        self.drives = drives;
        if self.drives_rx.is_none() {
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(file_ops::available_drives());
            });
            self.drives_rx = Some(rx);
        }
    }

    fn reload_places(&mut self) {
        if let Err(err) = self.places.reload() {
            self.set_err(self.lang.status_err_action(&err.to_string()));
        }
    }

    /// Opens a folder in a pane. A folder on another computer is contacted in the background
    /// first, because an unreachable one can take a long time to give up.
    fn go_to(&mut self, ctx: &Context, side: Side, path: PathBuf) {
        self.active = side;
        self.pending_visit = None;
        if !file_ops::is_remote(&path) {
            return self.active_pane_mut().navigate_to(path);
        }
        self.set_ok(self.lang.status_connecting(&path.display().to_string()));
        let (tx, rx) = std::sync::mpsc::channel();
        let (ctx, target) = (ctx.clone(), path.clone());
        std::thread::spawn(move || {
            let _ = tx.send(std::fs::read_dir(target).map(drop));
            ctx.request_repaint();
        });
        let from = self.active_pane().current_dir.clone();
        self.pending_visit = Some(PendingVisit { side, from, path, rx });
    }

    fn poll_visit(&mut self) {
        let Some(answer) = self.pending_visit.as_ref().and_then(|v| v.rx.try_recv().ok()) else {
            return;
        };
        let Some(visit) = self.pending_visit.take() else {
            return;
        };
        let group = match visit.side {
            Side::Left => &mut self.left,
            Side::Right => &mut self.right,
        };
        match answer {
            Ok(()) if group.active().current_dir == visit.from => {
                let path = visit.path.display().to_string();
                group.active_mut().navigate_to(visit.path);
                self.set_ok(path);
            }
            Ok(()) => {}
            Err(err) => {
                let message = format!("{}: {err}", visit.path.display());
                self.set_err(self.lang.status_err_action(&message));
            }
        }
    }

    fn start_batch_rename(&mut self) {
        if self.running_rename.is_some() {
            return self.set_err(self.lang.status_rename_busy());
        }
        let items = self.active_pane().action_targets();
        if items.is_empty() {
            return self.set_err(self.lang.status_nothing_selected());
        }
        match file_ops::read_dir_entries(&self.active_pane().current_dir) {
            Ok(folder) => {
                let dialog = BatchRenameDialog::new(items, &folder);
                self.dialog = Some(Dialog::BatchRename(Box::new(dialog)));
            }
            Err(err) => self.set_err(self.lang.status_err_action(&err.to_string())),
        }
    }

    fn run_renames(&mut self, ctx: &Context, renames: Renames, is_undo: bool) {
        let (tx, rx) = std::sync::mpsc::channel();
        let (ctx, work) = (ctx.clone(), renames.clone());
        std::thread::spawn(move || {
            let _ = tx.send(batch_rename::rename_all(&work));
            ctx.request_repaint();
        });
        self.running_rename = Some(RunningRename { renames, is_undo, rx });
    }

    fn poll_rename(&mut self) {
        let Some(result) = self.running_rename.as_ref().and_then(|r| r.rx.try_recv().ok()) else {
            return;
        };
        let Some(run) = self.running_rename.take() else {
            return;
        };
        self.refresh_both();
        match result {
            Err(err) => self.set_err(self.lang.status_err_rename_many(&err)),
            Ok(()) if run.is_undo => {
                self.last_rename = None;
                self.set_ok(self.lang.status_rename_undone());
            }
            Ok(()) => {
                self.set_ok(self.lang.status_renamed_many(run.renames.len()));
                self.last_rename = Some(run.renames);
            }
        }
    }

    /// Two selected files are compared with each other. One file is compared with the file
    /// selected in the other pane, the one with the same name there, or the one under its
    /// cursor. Three or more are each compared with the same name in the other pane.
    fn files_to_compare(&self) -> Result<Vec<Pair>, &'static str> {
        let lang = self.lang;
        let other = self.inactive_pane();
        let files: Vec<PathBuf> = self
            .active_pane()
            .action_targets()
            .into_iter()
            .filter(|e| !e.is_dir)
            .map(|e| e.path)
            .collect();
        let same_name = |path: &PathBuf| other.current_dir.join(path.file_name().unwrap_or_default());
        match files.as_slice() {
            [] => Err(lang.status_compare_what()),
            [left, right] => Ok(vec![Pair { left: left.clone(), right: right.clone() }]),
            [left] => {
                let selected = other.action_targets();
                let chosen = match selected.as_slice() {
                    [one] if !other.selected.is_empty() && !one.is_dir => Some(one.path.clone()),
                    _ => None,
                };
                let twin = Some(same_name(left)).filter(|p| p.is_file());
                let at_cursor = other.current_entry().filter(|e| !e.is_dir).map(|e| e.path.clone());
                let candidates = [chosen, twin, at_cursor];
                let mut found = candidates.into_iter().flatten().peekable();
                if found.peek().is_none() {
                    return Err(lang.status_compare_what());
                }
                found
                    .find(|right| !file_ops::is_same_file(left, right))
                    .map(|right| vec![Pair { left: left.clone(), right }])
                    .ok_or(lang.status_compare_same_file())
            }
            _ if file_ops::is_same_file(&self.active_pane().current_dir, &other.current_dir) => {
                Err(lang.status_compare_same_file())
            }
            many => Ok(many
                .iter()
                .map(|left| Pair { left: left.clone(), right: same_name(left) })
                .collect()),
        }
    }

    fn start_compare(&mut self, ctx: &Context) {
        match self.files_to_compare() {
            Ok(pairs) => {
                self.dialog = Some(Dialog::Compare(Box::new(CompareDialog::new(pairs, ctx))));
            }
            Err(message) => self.set_err(message),
        }
    }

    fn open_favorites(&mut self) {
        self.reload_places();
        self.dialog = Some(Dialog::Favorites { selected: 0 });
    }

    fn start_add_place(&mut self, kind: PlaceKind, path: Option<PathBuf>) {
        let path = path.map(|p| p.display().to_string()).unwrap_or_default();
        let name = String::new();
        self.dialog = Some(Dialog::AddPlace { kind, name, path, focus_requested: false });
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
        // An old index stays searchable while its replacement is built.
        if self.name_index.as_ref().is_none_or(|idx| idx.age_secs() > INDEX_MAX_AGE_SECS) {
            self.start_index_build();
        }
    }

    fn poll_background_tasks(&mut self, ctx: &Context) {
        // 1. Poll background copies, moves and deletes.
        let (finished, running): (Vec<_>, Vec<_>) =
            self.active_transfers.drain(..).partition(|p| p.is_done());
        self.active_transfers = running;
        if self.close_after_transfer && self.active_transfers.is_empty() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if !finished.is_empty() {
            self.refresh_both();
            for progress in &finished {
                self.report_finished(progress);
            }
        }
        if !self.active_transfers.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(80));
        }

        // 2. Poll background Name Index build.
        if let Some(progress) = &self.index_progress {
            // Read `done` first: once it is set, a finished index is already in the channel.
            let done = progress.done.load(Ordering::Acquire);
            let index = self.index_rx.as_ref().and_then(|rx| rx.try_recv().ok());
            if done || index.is_some() {
                self.index_progress = None;
                self.index_rx = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(120));
            }
            if index.is_some() {
                self.name_index = index;
                self.search_index_changed = true;
            }
        }

        // 3. Poll Windows menus, whose commands may have changed files.
        let mut refresh = false;
        let mut error = None;
        self.shell_menus.retain(|rx| {
            loop {
                match rx.try_recv() {
                    Ok(Ok(())) => refresh = true,
                    Ok(Err(err)) => error = Some(err),
                    Err(TryRecvError::Empty) => return true,
                    Err(TryRecvError::Disconnected) => return false,
                }
            }
        });
        if refresh {
            self.refresh_both();
        }
        if let Some(err) = error {
            self.set_err(self.lang.status_err_action(&err));
        }

        // 4. Poll network folders and renames.
        self.poll_visit();
        self.poll_rename();

        // 5. Poll drive labels and free space.
        if let Some(rx) = &self.drives_rx {
            match rx.try_recv() {
                Ok(drives) => {
                    self.drives = drives;
                    self.drives_rx = None;
                }
                Err(TryRecvError::Disconnected) => self.drives_rx = None,
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(250));
                }
            }
        }
    }

    fn report_finished(&mut self, progress: &CopyProgress) {
        let lang = self.lang;
        let files = progress.files_done.load(Ordering::Relaxed);
        let skipped = progress.skipped.load(Ordering::Relaxed);
        let errors = progress.errors.load(Ordering::Relaxed);
        let ok = files.saturating_sub(errors);
        let first_err = progress
            .first_error
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .unwrap_or_default();
        let is_delete = matches!(progress.op, TransferOp::Delete | TransferOp::Recycle);

        if progress.is_cancelled() {
            self.set_err(if is_delete { lang.delete_cancelled() } else { lang.transfer_cancelled() });
        } else if errors > 0 {
            self.set_err(match progress.op {
                TransferOp::Delete => lang.status_deleted_err(ok, &first_err),
                TransferOp::Recycle => lang.status_recycled_err(ok, &first_err),
                TransferOp::Copy | TransferOp::Move => lang.transfer_done_err(errors, &first_err),
            });
        } else {
            self.set_ok(match progress.op {
                TransferOp::Delete => lang.status_deleted(ok),
                TransferOp::Recycle => lang.status_recycled(ok),
                op => lang.transfer_done(op == TransferOp::Move, files, skipped),
            });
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
        self.refresh_drives();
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

    fn run_command(&mut self, ctx: &Context, command: Command) {
        self.clear_quick_search();
        let lang = self.lang;
        let current_dir = self.active_pane().current_dir.clone();
        let current = self
            .active_pane()
            .current_entry()
            .filter(|e| !e.is_parent)
            .map(|e| e.path.clone());
        let current_or_dir = current.clone().unwrap_or_else(|| current_dir.clone());

        let result = match command {
            Command::Open => {
                let (side, idx) = (self.active, self.active_pane().cursor);
                self.open_entry(side, idx);
                Ok(())
            }
            Command::OpenWith => file_ops::open_with_dialog(&current_or_dir),
            Command::OpenNewTab => {
                self.open_new_tab(self.active);
                self.active_pane_mut().navigate_to(current_or_dir);
                Ok(())
            }
            Command::View => return self.start_view(),
            Command::Edit => return self.start_edit(),
            Command::CopyTo => return self.start_copy(),
            Command::MoveTo => return self.start_move(),
            Command::Rename => return self.start_rename(),
            Command::Recycle => return self.start_delete(false),
            Command::Delete => return self.start_delete(true),
            Command::NewFolder => return self.start_mkdir(),
            Command::NewTab => return self.open_new_tab(self.active),
            Command::CloseTab => {
                let idx = self.active_group_mut().active_tab;
                return self.close_tab(self.active, idx);
            }
            Command::Properties => file_ops::show_properties(&current_or_dir),
            Command::FolderProperties => file_ops::show_properties(&current_dir),
            Command::Exit => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                Ok(())
            }
            Command::Cut => return self.copy_to_clipboard(true),
            Command::Copy => return self.copy_to_clipboard(false),
            Command::Paste => return self.paste(),
            Command::CopyPath | Command::CopyName => {
                let full = command == Command::CopyPath;
                let targets = self.active_pane().action_targets();
                let lines: Vec<String> = targets
                    .into_iter()
                    .map(|t| if full { t.path.to_string_lossy().into_owned() } else { t.name })
                    .collect();
                if lines.is_empty() {
                    return self.set_err(lang.status_nothing_selected());
                }
                self.set_ok(lang.status_clipboard(lines.len(), false));
                ctx.copy_text(lines.join("\n"));
                Ok(())
            }
            Command::SelectAll => {
                self.active_pane_mut().select_all();
                Ok(())
            }
            Command::ClearSelection => {
                self.active_pane_mut().clear_selection();
                Ok(())
            }
            Command::InvertSelection => {
                self.active_pane_mut().invert_selection();
                Ok(())
            }
            Command::Refresh => {
                self.refresh_both();
                return self.set_ok(lang.status_refreshed());
            }
            Command::Swap => return self.swap_panes(),
            Command::SameFolder => {
                let other = match self.active {
                    Side::Left => &mut self.right,
                    Side::Right => &mut self.left,
                };
                other.active_mut().navigate_to(current_dir);
                Ok(())
            }
            Command::ToggleHidden => {
                let show = !self.active_pane().show_hidden;
                self.left.set_show_hidden(show);
                self.right.set_show_hidden(show);
                Ok(())
            }
            Command::Sort(column) => {
                self.active_pane_mut().toggle_sort(column);
                Ok(())
            }
            Command::SetLanguage(language) => {
                self.lang = language;
                return self.set_ok(language.status_language_changed());
            }
            Command::Up => {
                self.active_pane_mut().go_up();
                Ok(())
            }
            Command::Home => {
                if let Some(home) = home_dir() {
                    self.active_pane_mut().navigate_to(home);
                }
                Ok(())
            }
            Command::GoTo(dir) => return self.go_to(ctx, self.active, dir),
            Command::Favorites => return self.open_favorites(),
            Command::AddFavorite => {
                return self.start_add_place(PlaceKind::Favorite, Some(current_dir));
            }
            Command::AddEntryFavorite => {
                return self.start_add_place(PlaceKind::Favorite, Some(current_or_dir));
            }
            Command::AddDevice => return self.start_add_place(PlaceKind::Device, None),
            Command::RemoveDevice(path) => self.places.remove(PlaceKind::Device, &path),
            Command::ConnectDrive | Command::DisconnectDrive => {
                let connect = command == Command::ConnectDrive;
                let (tx, rx) = std::sync::mpsc::channel();
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    let result = file_ops::network_drive_dialog(connect);
                    let _ = tx.send(result.map_err(|e| e.to_string()));
                    ctx.request_repaint();
                });
                // Handled like a Windows menu: refresh when it is done, or show the error.
                self.shell_menus.push(rx);
                Ok(())
            }
            Command::Compare => return self.start_compare(ctx),
            Command::BatchRename => return self.start_batch_rename(),
            Command::UndoRename => {
                if self.running_rename.is_some() {
                    return self.set_err(lang.status_rename_busy());
                }
                if let Some(renames) = self.last_rename.clone() {
                    let back = renames.into_iter().map(|(old, new)| (new, old)).collect();
                    self.run_renames(ctx, back, true);
                }
                Ok(())
            }
            Command::Search => return self.open_search(),
            Command::RebuildIndex => {
                self.start_index_build();
                return self.set_ok(lang.status_index_started());
            }
            Command::Explorer => match current {
                Some(path) => file_ops::show_in_explorer(&path),
                None => file_ops::open_with_default_app(&current_dir),
            },
            Command::Terminal => file_ops::open_terminal(&current_dir),
            Command::WindowsMenu | Command::WindowsFolderMenu => {
                let target = if command == Command::WindowsMenu {
                    let targets = self.active_pane().action_targets();
                    MenuFor::Items(targets.into_iter().map(|t| t.path).collect())
                } else {
                    MenuFor::Background(current_dir)
                };
                self.shell_menus.push((self.open_shell_menu)(target, ctx.clone()));
                Ok(())
            }
            Command::Shortcuts => {
                self.dialog = Some(Dialog::Shortcuts);
                Ok(())
            }
            Command::About => {
                self.dialog = Some(Dialog::About);
                Ok(())
            }
        };
        if let Err(err) = result {
            self.set_err(lang.status_err_action(&err.to_string()));
        }
    }

    fn copy_to_clipboard(&mut self, cut: bool) {
        let targets = self.active_pane().action_targets();
        if targets.is_empty() {
            return self.set_err(self.lang.status_nothing_selected());
        }
        let paths: Vec<PathBuf> = targets.into_iter().map(|t| t.path).collect();
        let count = paths.len();
        match file_ops::set_clipboard_files(&ClipboardFiles { paths, cut }) {
            Ok(()) => self.set_ok(self.lang.status_clipboard(count, cut)),
            Err(err) => self.set_err(self.lang.status_err_action(&err.to_string())),
        }
    }

    fn paste(&mut self) {
        match file_ops::clipboard_files() {
            Some(files) => self.paste_files(files),
            None => self.set_err(self.lang.status_nothing_to_paste()),
        }
    }

    /// Pastes into the active folder, asking first if a name is already taken there.
    fn paste_files(&mut self, files: ClipboardFiles) {
        let ClipboardFiles { paths: targets, cut } = files;
        let dir = self.active_pane().current_dir.clone();
        let op = if cut { TransferOp::Move } else { TransferOp::Copy };
        let duplicating = !cut && targets.iter().all(|p| p.parent() == Some(dir.as_path()));
        let name_taken = targets
            .iter()
            .filter_map(|p| p.file_name())
            .any(|name| dir.join(name).symlink_metadata().is_ok());
        if duplicating || !name_taken {
            return self.start_transfer(op, targets, dir, ConflictMode::KeepBoth);
        }
        let destination = dir.to_string_lossy().into_owned();
        let (conflict, focus_requested) = (ConflictMode::Replace, false);
        self.dialog = Some(if cut {
            Dialog::Move { targets, destination, conflict, focus_requested }
        } else {
            Dialog::Copy { targets, destination, conflict, focus_requested }
        });
    }

    fn start_transfer(
        &mut self,
        op: TransferOp,
        sources: Vec<PathBuf>,
        dst: PathBuf,
        conflict: ConflictMode,
    ) {
        let is_move = op == TransferOp::Move;
        // Cut files can only be pasted once; afterwards the clipboard would point to nothing.
        if is_move && file_ops::clipboard_files().is_some_and(|c| c.cut && c.paths == sources) {
            file_ops::clear_clipboard();
        }
        self.active_transfers
            .push(fast_copy::spawn_transfer(op, sources, dst, conflict));
        self.set_ok(self.lang.transfer_started(is_move));
    }

    fn start_copy(&mut self) {
        let targets = self.active_pane().action_targets();
        if targets.is_empty() {
            self.set_err(self.lang.status_err_no_copy_targets());
            return;
        }
        let destination = self.inactive_pane().current_dir.to_string_lossy().into_owned();
        self.dialog = Some(Dialog::Copy {
            targets: targets.into_iter().map(|t| t.path).collect(),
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
            targets: targets.into_iter().map(|t| t.path).collect(),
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
        // Files on the clipboard give no paste event, so watch for Ctrl+V itself. The release
        // covers a tap so quick that the keys were never seen down.
        let paste_down = file_ops::paste_keys_down() && ctx.input(|i| i.focused);
        let tapped = ctx.input(|i| i.modifiers.command_only() && i.key_released(Key::V));
        let paste = !self.paste_keys_were_down && (paste_down || tapped);
        self.paste_keys_were_down = paste_down;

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
                    i.key_pressed(Key::F3) && !i.modifiers.shift,
                    i.key_pressed(Key::F4) && !i.modifiers.alt, // Alt+F4 closes the window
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

        let (ctrl_d, ctrl_m, shift_f3) = ctx.input(|i| {
            (
                i.modifiers.command && i.key_pressed(Key::D),
                i.modifiers.command && i.key_pressed(Key::M),
                i.modifiers.shift && i.key_pressed(Key::F3),
            )
        });
        if ctrl_d || ctrl_m || shift_f3 {
            self.clear_quick_search();
            if ctrl_d {
                self.open_favorites();
            } else if ctrl_m {
                self.start_batch_rename();
            } else {
                self.start_compare(ctx);
            }
            return;
        }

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

        let (ctrl_w, up, down, pg_up, pg_dn, home, end, enter, back, space, ins, ctrl_a, ctrl_shift_a) =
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
                    i.modifiers.command && !i.modifiers.shift && i.key_pressed(Key::A),
                    i.modifiers.command && i.modifiers.shift && i.key_pressed(Key::A),
                )
            });

        let (copy, cut) = ctx.input(|i| {
            // Shift+Delete also arrives as a cut; only accept the Ctrl shortcuts here.
            let has = |event: &Event| i.modifiers.command && i.events.contains(event);
            (has(&Event::Copy), has(&Event::Cut))
        });
        if copy || cut {
            self.clear_quick_search();
            self.copy_to_clipboard(cut);
        } else if paste {
            self.clear_quick_search();
            self.paste();
        }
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
        if ctrl_shift_a {
            self.clear_quick_search();
            self.active_pane_mut().clear_selection();
        }
    }

    fn draw_menu_bar(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        let mut chosen = None;
        egui::MenuBar::new().ui(ui, |ui| {
            let pane = self.active_pane();
            ui.menu_button(lang.menu_file(), |ui| {
                let menu = &mut MenuUi { ui, chosen: &mut chosen };
                let target = MenuTarget::of(pane);
                let file = target.entry && !target.is_dir;
                menu.item(target.entry, lang.cmd_open(), "Enter", Command::Open);
                menu.item(file, lang.cmd_open_with(), "", Command::OpenWith);
                menu.item(file, lang.cmd_view(), "F3", Command::View);
                menu.item(file, lang.cmd_edit(), "F4", Command::Edit);
                menu.separator();
                menu.item(true, lang.cmd_new_folder(), "F7", Command::NewFolder);
                menu.item(true, lang.cmd_new_tab(), "Ctrl+T", Command::NewTab);
                let can_close = match self.active {
                    Side::Left => self.left.tabs.len() > 1,
                    Side::Right => self.right.tabs.len() > 1,
                };
                menu.item(can_close, lang.cmd_close_tab(), "Ctrl+W", Command::CloseTab);
                menu.separator();
                menu.item(target.any, lang.cmd_copy_to(), "F5", Command::CopyTo);
                menu.item(target.any, lang.cmd_move_to(), "F6", Command::MoveTo);
                menu.item(target.entry, lang.cmd_rename(), "F2", Command::Rename);
                menu.item(target.any, lang.cmd_batch_rename(), "Ctrl+M", Command::BatchRename);
                menu.item(target.any, lang.cmd_recycle(), "F8", Command::Recycle);
                menu.item(target.any, lang.cmd_delete(), "Shift+F8", Command::Delete);
                menu.separator();
                menu.item(target.entry, lang.cmd_properties(), "", Command::Properties);
                menu.item(true, lang.cmd_exit(), "Alt+F4", Command::Exit);
            });
            ui.menu_button(lang.menu_edit(), |ui| {
                let menu = &mut MenuUi { ui, chosen: &mut chosen };
                let target = MenuTarget::of(pane);
                clipboard_items(menu, lang, target);
                menu.separator();
                menu.item(target.any, lang.cmd_copy_path(), "", Command::CopyPath);
                menu.item(target.any, lang.cmd_copy_name(), "", Command::CopyName);
                menu.separator();
                menu.item(true, lang.cmd_select_all(), "Ctrl+A", Command::SelectAll);
                menu.item(true, lang.cmd_clear_selection(), "Ctrl+Shift+A", Command::ClearSelection);
                menu.item(true, lang.cmd_invert_selection(), "", Command::InvertSelection);
            });
            ui.menu_button(lang.menu_view(), |ui| {
                let menu = &mut MenuUi { ui, chosen: &mut chosen };
                menu.item(true, lang.cmd_refresh(), "Ctrl+R", Command::Refresh);
                menu.item(true, lang.cmd_swap(), "Ctrl+U", Command::Swap);
                menu.item(true, lang.cmd_same_folder(), "", Command::SameFolder);
                menu.separator();
                menu.check(pane.show_hidden, lang.chk_show_hidden(), Command::ToggleHidden);
                menu.ui.menu_button(lang.menu_sort(), |ui| {
                    let menu = &mut MenuUi { ui, chosen: &mut *menu.chosen };
                    for (column, label) in [
                        (SortColumn::Name, lang.col_name()),
                        (SortColumn::Size, lang.col_size()),
                        (SortColumn::Modified, lang.col_modified()),
                    ] {
                        menu.check(pane.sort_column == column, label, Command::Sort(column));
                    }
                });
                menu.ui.menu_button(lang.menu_language(), |ui| {
                    let menu = &mut MenuUi { ui, chosen: &mut *menu.chosen };
                    for option in Language::ALL {
                        menu.check(option == lang, option.display_name(), Command::SetLanguage(option));
                    }
                });
            });
            ui.menu_button(lang.menu_go(), |ui| {
                let menu = &mut MenuUi { ui, chosen: &mut chosen };
                menu.item(true, lang.cmd_up(), "Backspace", Command::Up);
                menu.item(true, lang.cmd_home(), "", Command::Home);
                menu.separator();
                for drive in &self.drives {
                    let label = format!("{}  {}", drive.short_label(), drive.label);
                    menu.item(true, label.trim_end(), "", Command::GoTo(drive.root.clone()));
                }
                for place in &self.places.devices {
                    menu.item(true, &place.name, "", Command::GoTo(place.path.clone()));
                }
                menu.separator();
                menu.item(true, lang.cmd_favorites(), "Ctrl+D", Command::Favorites);
                menu.item(true, lang.cmd_add_favorite(), "", Command::AddFavorite);
            });
            ui.menu_button(lang.menu_tools(), |ui| {
                let menu = &mut MenuUi { ui, chosen: &mut chosen };
                menu.item(true, lang.cmd_search(), "Ctrl+F", Command::Search);
                let idle = self.index_progress.is_none();
                menu.item(idle, lang.cmd_rebuild_index(), "", Command::RebuildIndex);
                menu.separator();
                menu.item(true, lang.cmd_compare(), "Shift+F3", Command::Compare);
                let any = MenuTarget::of(pane).any;
                menu.item(any, lang.cmd_batch_rename(), "Ctrl+M", Command::BatchRename);
                let can_undo = self.last_rename.is_some();
                menu.item(can_undo, lang.cmd_undo_rename(), "", Command::UndoRename);
                menu.separator();
                device_menu(menu, lang);
                menu.separator();
                menu.item(true, lang.cmd_explorer(), "", Command::Explorer);
                menu.item(true, lang.cmd_terminal(), "", Command::Terminal);
            });
            ui.menu_button(lang.menu_help(), |ui| {
                let menu = &mut MenuUi { ui, chosen: &mut chosen };
                menu.item(true, lang.cmd_shortcuts(), "", Command::Shortcuts);
                menu.item(true, lang.cmd_about(), "", Command::About);
            });
        });
        if let Some(command) = chosen {
            self.run_command(&ui.ctx().clone(), command);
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
            let mut chosen = None;
            ui.menu_button(lang.btn_favorites(), |ui| {
                favorites_menu(&mut MenuUi { ui, chosen: &mut chosen }, lang, &self.places.favorites);
            });
            if let Some(command) = chosen {
                self.run_command(&ui.ctx().clone(), command);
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

        // Live progress bar for each background copy, move or delete
        for progress in &self.active_transfers {
            ui.add_space(4.0);
            let verb = match progress.op {
                TransferOp::Copy => lang.transfer_copying(),
                TransferOp::Move => lang.transfer_moving(),
                TransferOp::Delete | TransferOp::Recycle => lang.transfer_deleting(),
            };
            let fd = progress.files_done.load(Ordering::Relaxed);
            let ft = progress.files_total.load(Ordering::Relaxed);
            let frac = progress.fraction();
            let speed = match progress.speed_bps() {
                0 => String::new(),
                bps => format!(" ({}/s)", file_ops::format_size(bps)),
            };
            let cur = progress
                .current_file
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            ui.horizontal(|ui| {
                ui.add(
                    egui::ProgressBar::new(frac)
                        .desired_width(220.0)
                        .text(format!("{verb}: {fd}/{ft}{speed}")),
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
        let devices = self.places.devices.clone();
        let lang = self.lang;

        // Collect actions so we avoid borrow conflicts with `&mut self`.
        let mut clicked_activate = false;
        let mut open_idx: Option<usize> = None;
        let mut menu_command: Option<Command> = None;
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
                        ui.horizontal_wrapped(|ui| {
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
                                let icon = if drive.is_remote { "🌐" } else { "💾" };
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
                                let button = device_button(ui, format!("{icon} {d_label}"), is_current);
                                if button.on_hover_text(tooltip).clicked() {
                                    clicked_activate = true;
                                    nav_target = Some(drive.root.clone());
                                }
                            }
                            for device in &devices {
                                let is_current = pane.current_dir.starts_with(&device.path);
                                let button = device_button(ui, format!("🌐 {}", device.name), is_current)
                                    .on_hover_text(device.path.display().to_string());
                                if button.clicked() {
                                    clicked_activate = true;
                                    nav_target = Some(device.path.clone());
                                }
                                button.context_menu(|ui| {
                                    let remove = Command::RemoveDevice(device.path.clone());
                                    MenuUi { ui, chosen: &mut menu_command }
                                        .item(true, lang.cmd_remove_device(), "", remove);
                                });
                            }
                            ui.menu_button("+", |ui| {
                                device_menu(&mut MenuUi { ui, chosen: &mut menu_command }, lang);
                            })
                            .response
                            .on_hover_text(lang.tooltip_add_device());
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
                    scroll_area = scroll_area
                        .vertical_scroll_offset(row_scroll_offset(ui, pane.cursor, list_height));
                    pane.scroll_to_cursor = false;
                }

                // Registered before the rows, so it only gets clicks that miss them.
                let list_rect = egui::Rect::from_min_size(
                    ui.cursor().min,
                    Vec2::new(ui.available_width(), list_height),
                );
                let background_id = ui.scope_id().with(("list_background", side == Side::Left));
                let background = ui.interact(list_rect, background_id, Sense::click());
                if background.clicked() || background.secondary_clicked() {
                    clicked_activate = true;
                }
                let shift = ui.input(|i| i.modifiers.shift);
                if background.secondary_clicked() && shift {
                    menu_command = Some(Command::WindowsFolderMenu);
                } else {
                    background.context_menu(|ui| {
                        folder_menu(&mut MenuUi { ui, chosen: &mut menu_command }, lang);
                    });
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

                        let size_text = if entry.is_dir && entry.is_link {
                            lang.link_tag().to_string()
                        } else if entry.is_dir {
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
                            pane.target_row(row);
                        }
                        let is_parent = pane.entries[row].is_parent;
                        if resp.secondary_clicked() && shift {
                            menu_command = Some(if is_parent {
                                Command::WindowsFolderMenu
                            } else {
                                Command::WindowsMenu
                            });
                        } else {
                            resp.context_menu(|ui| {
                                let menu = &mut MenuUi { ui, chosen: &mut menu_command };
                                if is_parent {
                                    folder_menu(menu, lang);
                                } else {
                                    entry_menu(menu, lang, MenuTarget::of(pane));
                                }
                            });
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
            self.go_to(&ui.ctx().clone(), side, dir);
        }
        if let Some(idx) = open_idx {
            self.clear_quick_search();
            self.open_entry(side, idx);
        }

        if let Some(command) = menu_command {
            self.active = side;
            self.run_command(&ui.ctx().clone(), command);
        }

        text_edit_has_focus
    }

    fn draw_dialog(&mut self, ctx: &Context) {
        let mut close = false;
        let mut pending_result: Option<Result<String, String>> = None;
        let mut pending_transfer: Option<(TransferOp, Vec<PathBuf>, PathBuf, ConflictMode)> = None;
        let mut pending_delete: Option<(Vec<PathBuf>, bool)> = None;
        let mut destination_error: Option<String> = None;
        let mut next_dialog: Option<Dialog> = None;
        let mut visit: Option<PathBuf> = None;
        let mut batch: Option<Renames> = None;
        let mut place_result: Option<std::io::Result<String>> = None;
        let lang = self.lang;
        let base_dir = self.active_pane().current_dir.clone();

        let Some(dialog) = &mut self.dialog else {
            return;
        };

        match dialog {
            Dialog::Compare(compare) => close = compare.show(ctx, lang),
            Dialog::BatchRename(rename) => match rename.show(ctx, lang) {
                batch_rename::Outcome::Open => {}
                batch_rename::Outcome::Close => close = true,
                batch_rename::Outcome::Rename(renames) => {
                    batch = Some(renames);
                    close = true;
                }
            },
            Dialog::Favorites { selected } => {
                let favorites = self.places.favorites.clone();
                let last = favorites.len().saturating_sub(1);
                *selected = (*selected).min(last);
                let mut remove = None;
                ctx.input(|i| {
                    if i.key_pressed(Key::ArrowDown) {
                        *selected = (*selected + 1).min(last);
                    }
                    if i.key_pressed(Key::ArrowUp) {
                        *selected = selected.saturating_sub(1);
                    }
                    if i.key_pressed(Key::Enter) {
                        visit = favorites.get(*selected).map(|p| p.path.clone());
                    }
                    if i.key_pressed(Key::Delete) {
                        remove = favorites.get(*selected).map(|p| p.path.clone());
                    }
                    let digits = [
                        Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6,
                        Key::Num7, Key::Num8, Key::Num9,
                    ];
                    for (place, key) in favorites.iter().zip(digits) {
                        if i.key_pressed(key) {
                            visit = Some(place.path.clone());
                        }
                    }
                });
                egui::Window::new(lang.fav_title())
                    .collapsible(false)
                    .resizable(false)
                    .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                    .show(ctx, |ui| {
                        ui.set_width(520.0);
                        if favorites.is_empty() {
                            ui.label(lang.fav_empty());
                        }
                        ScrollArea::vertical().max_height(360.0).auto_shrink([false, true]).show(ui, |ui| {
                            for (i, place) in favorites.iter().enumerate() {
                                ui.horizontal(|ui| {
                                    if ui.small_button("×").on_hover_text(lang.cmd_remove_device()).clicked() {
                                        remove = Some(place.path.clone());
                                    }
                                    let number = if i < 9 { format!("{}  ", i + 1) } else { "    ".to_string() };
                                    let label = format!("{number}{}", place.name);
                                    let row = ui
                                        .selectable_label(i == *selected, label)
                                        .on_hover_text(place.path.display().to_string());
                                    if i == *selected {
                                        row.scroll_to_me(None);
                                    }
                                    if row.clicked() {
                                        visit = Some(place.path.clone());
                                    }
                                    let path = RichText::new(place.path.display().to_string());
                                    ui.add(egui::Label::new(path.small().color(COLOR_MUTED)).truncate());
                                });
                            }
                        });
                        ui.add_space(6.0);
                        ui.label(RichText::new(lang.fav_hint()).small().color(COLOR_MUTED));
                        ui.horizontal(|ui| {
                            if ui.button(lang.cmd_add_favorite()).clicked() {
                                next_dialog = Some(Dialog::AddPlace {
                                    kind: PlaceKind::Favorite,
                                    name: String::new(),
                                    path: base_dir.display().to_string(),
                                    focus_requested: false,
                                });
                            }
                            close |= ui.button(lang.btn_close()).clicked();
                        });
                    });
                close |= visit.is_some();
                if let Some(path) = remove {
                    let result = self.places.remove(PlaceKind::Favorite, &path);
                    if let Err(err) = result {
                        place_result = Some(Err(err));
                    }
                }
            }
            Dialog::AddPlace { kind, name, path, focus_requested } => {
                let title = match kind {
                    PlaceKind::Favorite => lang.place_add_favorite(),
                    PlaceKind::Device => lang.place_add_device(),
                };
                egui::Window::new(title)
                    .collapsible(false)
                    .resizable(false)
                    .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                    .show(ctx, |ui| {
                        ui.set_width(420.0);
                        ui.visuals_mut().extreme_bg_color = COLOR_FIELD;
                        ui.label(lang.place_path());
                        let hint = if *kind == PlaceKind::Device { lang.place_device_hint() } else { "" };
                        let path_edit = egui::TextEdit::singleline(path).hint_text(hint);
                        let path_edit = ui.add(path_edit.desired_width(f32::INFINITY));
                        ui.label(lang.place_name());
                        // The suggested name follows the folder until the user types another.
                        let suggestion = Place::new("", PathBuf::from(path.trim())).name;
                        let name_edit = egui::TextEdit::singleline(name).hint_text(suggestion);
                        let name_edit = ui.add(name_edit.desired_width(f32::INFINITY));
                        if !std::mem::replace(focus_requested, true) {
                            if path.is_empty() { path_edit.request_focus() } else { name_edit.request_focus() }
                        }
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            let ready = !path.trim().is_empty();
                            match dialog_buttons_if(ui, ready, lang.btn_add(), lang.btn_cancel()) {
                                DialogChoice::Confirm => {
                                    let added = file_ops::resolve_destination(path, &base_dir).and_then(|p| {
                                        let place = Place::new(name, p);
                                        let name = place.name.clone();
                                        self.places.add(*kind, place).map(|()| name)
                                    });
                                    place_result = Some(added);
                                    close = true;
                                }
                                DialogChoice::Cancel => close = true,
                                DialogChoice::None => {}
                            }
                        });
                    });
            }
            Dialog::Shortcuts => {
                egui::Window::new(lang.cmd_shortcuts())
                    .collapsible(false)
                    .resizable(false)
                    .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                    .show(ctx, |ui| {
                        egui::Grid::new("shortcut_grid")
                            .striped(true)
                            .spacing([24.0, 6.0])
                            .show(ui, |ui| {
                                for (keys, action) in lang.shortcut_rows() {
                                    ui.label(RichText::new(*keys).monospace());
                                    ui.label(*action);
                                    ui.end_row();
                                }
                            });
                        ui.add_space(8.0);
                        close |= ui.button(lang.btn_close()).clicked();
                    });
            }
            Dialog::About => {
                egui::Window::new(lang.cmd_about())
                    .collapsible(false)
                    .resizable(false)
                    .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                    .show(ctx, |ui| {
                        ui.label(RichText::new("Rust Commander").heading().strong());
                        ui.label(format!("Version {}", env!("CARGO_PKG_VERSION")));
                        ui.label(lang.about_text());
                        ui.add_space(8.0);
                        close |= ui.button(lang.btn_close()).clicked();
                    });
            }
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
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            let choice = dialog_buttons(ui, lang.dlg_copy_confirm(), lang.btn_cancel());
                            if choice == DialogChoice::Confirm {
                                let dst = match file_ops::resolve_destination(destination, &base_dir) {
                                    Ok(dst) => dst,
                                    Err(err) => {
                                        // Keep the dialog open so the text can be corrected.
                                        destination_error = Some(err.to_string());
                                        return;
                                    }
                                };
                                let srcs = targets.clone();
                                pending_transfer = Some((TransferOp::Copy, srcs, dst, *conflict));
                                close = true;
                            }
                            if choice == DialogChoice::Cancel {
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
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            let choice = dialog_buttons(ui, lang.dlg_move_confirm(), lang.btn_cancel());
                            if choice == DialogChoice::Confirm {
                                let dst = match file_ops::resolve_destination(destination, &base_dir) {
                                    Ok(dst) => dst,
                                    Err(err) => {
                                        // Keep the dialog open so the text can be corrected.
                                        destination_error = Some(err.to_string());
                                        return;
                                    }
                                };
                                let srcs = targets.clone();
                                pending_transfer = Some((TransferOp::Move, srcs, dst, *conflict));
                                close = true;
                            }
                            if choice == DialogChoice::Cancel {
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
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            let choice = dialog_buttons(ui, lang.dlg_mkdir_confirm(), lang.btn_cancel());
                            if choice == DialogChoice::Confirm {
                                pending_result = Some(match file_ops::create_dir(parent, name) {
                                    Ok(p) => Ok(lang.status_created_dir(&p.display().to_string())),
                                    Err(e) => Err(lang.status_err_create_dir(&e.to_string())),
                                });
                                close = true;
                            }
                            if choice == DialogChoice::Cancel {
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
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            let choice = dialog_buttons(ui, lang.dlg_rename_confirm(), lang.btn_cancel());
                            if choice == DialogChoice::Confirm {
                                pending_result =
                                    Some(match file_ops::rename_entry(&target.path, new_name) {
                                        Ok(_) => Ok(lang.status_renamed(new_name.trim())),
                                        Err(e) => Err(lang.status_err_rename(&e.to_string())),
                                    });
                                close = true;
                            }
                            if choice == DialogChoice::Cancel {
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
                            let confirm_btn = if *permanent {
                                RichText::new(lang.dlg_delete_confirm()).color(COLOR_ERROR)
                            } else {
                                RichText::new(lang.dlg_delete_confirm_recycle()).strong()
                            };
                            let choice = dialog_buttons(ui, confirm_btn, lang.btn_cancel());
                            if choice == DialogChoice::Confirm {
                                let paths = targets.iter().map(|t| t.path.clone()).collect();
                                pending_delete = Some((paths, *permanent));
                                close = true;
                            }
                            if choice == DialogChoice::Cancel {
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
        if next_dialog.is_some() {
            self.dialog = next_dialog;
        }
        if let Some(path) = visit {
            self.go_to(ctx, self.active, path);
        }
        if let Some(renames) = batch {
            self.run_renames(ctx, renames, false);
        }
        match place_result {
            Some(Ok(name)) => self.set_ok(lang.status_place_added(&name)),
            Some(Err(err)) => self.set_err(lang.status_err_action(&err.to_string())),
            None => {}
        }
        if let Some(err) = destination_error {
            self.set_err(lang.status_err_destination(&err));
        }
        if let Some((op, srcs, dst, conflict)) = pending_transfer {
            self.start_transfer(op, srcs, dst, conflict);
        }
        if let Some((paths, permanent)) = pending_delete {
            self.active_transfers.push(fast_copy::spawn_delete(paths, permanent));
            self.set_ok(lang.delete_started());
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
        // An open dialog must be answered first; it would otherwise share Enter with the search.
        if !self.show_search || self.dialog.is_some() {
            return;
        }
        let lang = self.lang;
        let mut open = self.show_search;
        let mut rebuild = false;
        let mut jump_to: Option<SearchHit> = None;

        // Re-run search only when the query or the index changed.
        let query_changed = self.search_query != self.search_last_query;
        if query_changed || self.search_index_changed {
            let selected = self.search_hits.get(self.search_selected).map(|h| h.path.clone());
            self.search_last_query = self.search_query.clone();
            self.search_index_changed = false;
            self.search_hits = self
                .name_index
                .as_ref()
                .map(|idx| idx.search(&self.search_query, SEARCH_RESULT_LIMIT))
                .unwrap_or_default();
            // A refreshed index must not move the selection to another file.
            self.search_selected = selected
                .filter(|_| !query_changed)
                .and_then(|path| self.search_hits.iter().position(|h| h.path == path))
                .unwrap_or(0);
            self.search_scroll_to_selected = true;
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
                            idx.age_secs(),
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
                    self.search_scroll_to_selected = true;
                }
                if down && self.search_selected + 1 < hit_count {
                    self.search_selected += 1;
                    self.search_scroll_to_selected = true;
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

                let list_height = ui.available_height().min(330.0);
                let mut scroll_area = ScrollArea::vertical()
                    .id_salt("search_results_scroll")
                    .max_height(330.0)
                    .auto_shrink([false, false]);
                if std::mem::take(&mut self.search_scroll_to_selected) {
                    scroll_area = scroll_area.vertical_scroll_offset(row_scroll_offset(
                        ui,
                        self.search_selected,
                        list_height,
                    ));
                }
                scroll_area.show_rows(ui, ROW_HEIGHT, hit_count, |ui, range| {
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
        self.draw(ui);
    }
}

impl CommanderApp {
    fn draw(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if !self.active_transfers.is_empty() && ctx.input(|i| i.viewport().close_requested()) {
            // Let the workers stop and remove their temp files before the process exits.
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.close_after_transfer = true;
            for progress in &self.active_transfers {
                progress.cancel();
            }
        }
        self.poll_background_tasks(&ctx);
        self.handle_shortcuts(&ctx);
        if self.dialog.is_some() {
            // Everything behind a dialog is inactive until the dialog is answered.
            ui.disable();
        }

        egui::Panel::top("top_bar")
            .frame(
                Frame::new()
                    .fill(Color32::from_rgb(20, 24, 31))
                    .inner_margin(Margin::symmetric(8, 5)),
            )
            .show(ui, |ui| {
                self.draw_menu_bar(ui);
                ui.add_space(2.0);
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

        let dialog_open = self.dialog.is_some();
        if dialog_open && !self.dialog_was_open {
            // Take focus away from the panes so typing and Enter only reach the dialog.
            ctx.memory_mut(|m| m.stop_text_input());
        }
        self.dialog_was_open = dialog_open;
        self.draw_dialog(&ctx);
        if !dialog_open {
            self.draw_search_window(&ctx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(key: Key) -> egui::RawInput {
        egui::RawInput {
            events: vec![Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
            ..Default::default()
        }
    }

    /// Runs a dialog with a text box, a checkbox and the button row, one frame per key.
    /// Returns the choice made in the last frame.
    fn press(keys: &[Key], focus_text_box: bool) -> DialogChoice {
        let ctx = Context::default();
        let (mut text, mut checked) = (String::from("name"), false);
        let mut choice = DialogChoice::None;
        let mut first = true;
        let mut frames = vec![egui::RawInput::default(), egui::RawInput::default()];
        for k in keys {
            frames.push(key(*k));
        }
        for input in frames {
            let mut output = ctx.run_ui(input, |ui| {
                let edit = ui.text_edit_singleline(&mut text);
                if first && focus_text_box {
                    edit.request_focus();
                }
                first = false;
                ui.checkbox(&mut checked, "permanent");
                choice = dialog_buttons(ui, "OK", "Cancel");
            });
            output.textures_delta.clear();
        }
        choice
    }

    #[test]
    fn enter_confirms_only_when_no_other_widget_has_focus() {
        assert_eq!(press(&[Key::Enter], false), DialogChoice::Confirm);
        assert_eq!(press(&[Key::Enter], true), DialogChoice::Confirm);

        // Tab order from the text box: checkbox, OK, Cancel.
        let tab = Key::Tab;
        assert_eq!(press(&[tab, Key::Enter], true), DialogChoice::None);
        assert_eq!(press(&[tab, tab, Key::Enter], true), DialogChoice::Confirm);
        assert_eq!(press(&[tab, tab, tab, Key::Enter], true), DialogChoice::Cancel);
    }

    #[test]
    fn scrolling_to_a_row_makes_it_visible_in_long_lists() {
        for row in [0, 10, 75, 1_000, 9_999] {
            let ctx = Context::default();
            let mut visible = false;
            for _ in 0..3 {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(600.0, 600.0))),
                    ..Default::default()
                };
                let mut output = ctx.run_ui(input, |ui| {
                    let offset = row_scroll_offset(ui, row, 400.0);
                    ScrollArea::vertical()
                        .max_height(400.0)
                        .vertical_scroll_offset(offset)
                        .show_rows(ui, ROW_HEIGHT, 10_000, |ui, range| {
                            visible = false;
                            for r in range {
                                let size = Vec2::new(100.0, ROW_HEIGHT);
                                let (rect, _) = ui.allocate_exact_size(size, Sense::click());
                                if r == row {
                                    visible = ui.clip_rect().contains_rect(rect);
                                }
                            }
                        });
                });
                output.textures_delta.clear();
            }
            assert!(visible, "row {row} is outside the visible list");
        }
    }

    /// Drives the whole window without a screen: clicks are aimed at visible texts.
    struct TestWindow {
        ctx: Context,
        app: CommanderApp,
        texts: Vec<(String, egui::Rect)>,
        dir: PathBuf,
        time: f64,
        modifiers: Modifiers,
    }

    impl TestWindow {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("rust_cmd_ui_{name}_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("left").join("folder")).unwrap();
            std::fs::create_dir_all(dir.join("right")).unwrap();
            for file in ["alpha.txt", "beta.txt"] {
                std::fs::write(dir.join("left").join(file), file).unwrap();
            }
            let ctx = Context::default();
            let mut app = CommanderApp::with_index(&ctx, None);
            app.left = PaneGroup::new(dir.join("left"));
            app.right = PaneGroup::new(dir.join("right"));
            let mut window = Self { ctx, app, texts: Vec::new(), dir, time: 0.0, modifiers: Modifiers::NONE };
            // Reports what would have been opened as an error text.
            window.app.open_shell_menu = |target, _| {
                let (tx, rx) = std::sync::mpsc::channel();
                tx.send(Err(format!("{target:?}"))).unwrap();
                rx
            };
            window.frame(vec![]);
            window.frame(vec![]);
            window
        }

        fn frame(&mut self, events: Vec<Event>) {
            self.time += 0.4; // short enough for a click, too slow for a double click
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(1400.0, 900.0))),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let app = &mut self.app;
            let mut output = self.ctx.run_ui(input, |ui| app.draw(ui));
            output.textures_delta.clear();
            fn collect(shape: &egui::Shape, clip: egui::Rect, out: &mut Vec<(String, egui::Rect)>) {
                match shape {
                    egui::Shape::Text(text) => {
                        let rect = text.visual_bounding_rect();
                        if clip.intersects(rect) {
                            out.push((text.galley.text().trim().to_string(), rect));
                        }
                    }
                    egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, clip, out)),
                    _ => {}
                }
            }
            self.texts.clear();
            for clipped in &output.shapes {
                collect(&clipped.shape, clipped.clip_rect, &mut self.texts);
            }
            // egui draws this warning when two widgets share an id and steal each other's clicks.
            let clash = self.texts.iter().find(|(t, _)| t.contains("use of widget ID"));
            assert!(clash.is_none(), "{clash:?}");
        }

        fn sees(&self, text: &str) -> bool {
            self.texts.iter().any(|(t, _)| t == text)
        }

        fn click_at(&mut self, pos: egui::Pos2, button: egui::PointerButton) {
            self.frame(vec![Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                self.frame(vec![Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers: self.modifiers,
                }]);
            }
            self.frame(vec![]);
            self.frame(vec![]);
        }

        /// Clicks the last drawn text, since menus are drawn on top of the window.
        fn click(&mut self, text: &str, button: egui::PointerButton) {
            let found = self.texts.iter().rev().find(|(t, _)| t == text);
            let pos = found.unwrap_or_else(|| panic!("no text {text:?} in {:?}", self.texts)).1.center();
            self.click_at(pos, button);
        }

        fn press_key(&mut self, key: Key, modifiers: Modifiers) {
            let event = |pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
            self.frame(vec![Event::ModifiersChanged(modifiers), event(true)]);
            self.frame(vec![event(false), Event::ModifiersChanged(Modifiers::NONE)]);
            self.frame(vec![]);
        }

        fn type_text(&mut self, text: &str) {
            self.frame(vec![Event::Text(text.to_string())]);
        }

        fn wait_until(&mut self, done: impl Fn(&CommanderApp) -> bool) {
            for _ in 0..1000 {
                if done(&self.app) {
                    self.frame(vec![]);
                    return self.frame(vec![]);
                }
                std::thread::sleep(Duration::from_millis(5));
                self.frame(vec![]);
            }
            panic!("timed out");
        }

        fn wait_for_transfers(&mut self) {
            while !self.app.active_transfers.is_empty() {
                std::thread::sleep(Duration::from_millis(5));
                self.frame(vec![]);
            }
        }
    }

    impl Drop for TestWindow {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    use egui::PointerButton::{Primary, Secondary};

    #[test]
    fn context_menu_acts_on_the_clicked_row() {
        let mut w = TestWindow::new("row");
        w.click("beta.txt", Secondary);
        assert!(w.sees("Open with...") && w.sees("Properties"));
        w.click("Rename...", Primary);
        assert!(matches!(&w.app.dialog, Some(Dialog::Rename { target, .. }) if target.name == "beta.txt"));
    }

    #[test]
    fn context_menu_keeps_a_selection_only_when_clicked_inside_it() {
        let mut w = TestWindow::new("selection");
        w.app.left.active_mut().select_all();
        w.frame(vec![]);
        w.click("● alpha.txt", Secondary);
        assert_eq!(w.app.left.active().action_targets().len(), 3);
        w.click("Move to Recycle Bin...", Primary);
        assert!(matches!(&w.app.dialog, Some(Dialog::Delete { targets, permanent: false }) if targets.len() == 3));

        // Clicking outside the selection acts on that row alone.
        w.app.dialog = None;
        w.app.left.active_mut().clear_selection();
        w.app.left.active_mut().toggle_select_index(1);
        w.frame(vec![]);
        w.click("beta.txt", Secondary);
        let targets = w.app.left.active().action_targets();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].name, "beta.txt");
    }

    #[test]
    fn empty_area_and_folder_menus_offer_their_own_items() {
        let mut w = TestWindow::new("area");
        // Below the last row in the left pane.
        w.click_at(egui::pos2(300.0, 600.0), Secondary);
        assert!(w.sees("Folder properties") && !w.sees("Rename..."));
        w.click("New folder...", Primary);
        assert!(matches!(w.app.dialog, Some(Dialog::MkDir { .. })));
        w.app.dialog = None;
        w.frame(vec![]);

        w.click("📁 folder", Secondary);
        assert!(!w.sees("Open with..."));
        w.click("Open in new tab", Primary);
        assert_eq!(w.app.left.tabs.len(), 2);
        assert_eq!(w.app.left.active().current_dir, w.dir.join("left").join("folder"));
    }

    #[test]
    fn windows_menu_opens_from_the_menu_and_with_shift() {
        let mut w = TestWindow::new("windows");
        let dir = w.dir.join("left");
        let status = |target| Language::En.status_err_action(&format!("{target:?}"));
        let beta = status(MenuFor::Items(vec![dir.join("beta.txt")]));
        let folder = status(MenuFor::Background(dir.clone()));

        w.click("beta.txt", Secondary);
        w.click("More options (Windows)...", Primary);
        assert_eq!(w.app.status.0, beta);
        assert!(w.app.shell_menus.is_empty());

        w.modifiers = Modifiers::SHIFT;
        w.frame(vec![Event::ModifiersChanged(Modifiers::SHIFT)]);
        w.click_at(egui::pos2(300.0, 600.0), Secondary);
        assert_eq!(w.app.status.0, folder);
        w.click("beta.txt", Secondary);
        assert_eq!(w.app.status.0, beta);
        assert!(!w.sees("Rename..."), "both menus opened");
    }

    #[test]
    fn menu_bar_runs_commands_and_is_blocked_by_dialogs() {
        let mut w = TestWindow::new("bar");
        w.click("Edit", Primary);
        w.click("Select all", Primary);
        assert_eq!(w.app.left.active().action_targets().len(), 3);

        w.click("View", Primary);
        w.click("Language", Primary);
        w.click("Svenska", Primary);
        assert!(w.sees("Arkiv") && w.sees("Verktyg"));

        w.click("Hjälp", Primary);
        w.click("Kortkommandon", Primary);
        assert!(matches!(w.app.dialog, Some(Dialog::Shortcuts)));
        w.click("Arkiv", Primary);
        assert!(!w.sees("Avsluta"));
    }

    #[test]
    fn pasting_duplicates_in_place_moves_cut_files_and_asks_on_conflict() {
        let mut w = TestWindow::new("paste");
        let (left, right) = (w.dir.join("left"), w.dir.join("right"));
        let files = |cut| ClipboardFiles { paths: vec![left.join("alpha.txt")], cut };

        w.app.paste_files(files(false));
        w.wait_for_transfers();
        assert!(left.join("alpha.txt").exists() && left.join("alpha (1).txt").exists());

        w.app.active = Side::Right;
        w.app.paste_files(files(false));
        w.wait_for_transfers();
        assert!(right.join("alpha.txt").exists() && w.app.dialog.is_none());

        // Now the name is taken, so nothing happens until the user answers.
        w.app.paste_files(files(true));
        assert!(matches!(w.app.dialog, Some(Dialog::Move { .. })));
        assert!(w.app.active_transfers.is_empty() && left.join("alpha.txt").exists());
        w.app.dialog = None;

        std::fs::remove_file(right.join("alpha.txt")).unwrap();
        w.app.paste_files(files(true));
        w.wait_for_transfers();
        assert!(right.join("alpha.txt").exists() && !left.join("alpha.txt").exists());
    }

    #[test]
    fn favorites_open_with_ctrl_d_and_take_you_there() {
        let mut w = TestWindow::new("favorites");
        let folder = w.dir.join("left").join("folder");
        w.click("📁 folder", Secondary);
        w.click("Add to favorites...", Primary);
        w.type_text("Mina saker");
        w.press_key(Key::Enter, Modifiers::NONE);
        assert_eq!(w.app.places.favorites, [Place { name: "Mina saker".into(), path: folder.clone() }]);

        w.press_key(Key::D, Modifiers::COMMAND);
        assert!(matches!(w.app.dialog, Some(Dialog::Favorites { .. })));
        w.press_key(Key::Num1, Modifiers::NONE);
        assert!(w.app.dialog.is_none());
        assert_eq!(w.app.left.active().current_dir, folder);

        // The dropdown goes to the same places, in the active pane.
        w.app.active = Side::Right;
        w.click("★ Favorites", Primary);
        w.click("Mina saker", Primary);
        assert_eq!(w.app.right.active().current_dir, folder);

        w.press_key(Key::D, Modifiers::COMMAND);
        w.press_key(Key::Delete, Modifiers::NONE);
        assert!(w.app.places.favorites.is_empty());
        assert!(folder.is_dir(), "only the shortcut may disappear");
    }

    #[test]
    fn device_buttons_can_be_added_used_and_removed() {
        let mut w = TestWindow::new("devices");
        w.click("+", Primary); // the last + drawn is a tab button, so a tab opens
        w.app.run_command(&w.ctx.clone(), Command::AddDevice);
        w.frame(vec![]);
        w.frame(vec![]);
        let folder = w.dir.join("left").join("folder");
        w.type_text(&folder.display().to_string());
        w.press_key(Key::Enter, Modifiers::NONE);
        assert_eq!(w.app.places.devices.len(), 1);

        // Drawn in both panes; the last one belongs to the right pane.
        w.click("🌐 folder", Primary);
        assert_eq!(w.app.right.active().current_dir, folder);
        w.click("🌐 folder", Secondary);
        w.click("Remove button", Primary);
        assert!(w.app.places.devices.is_empty());
    }

    fn compared(app: &CommanderApp) -> bool {
        matches!(&app.dialog, Some(Dialog::Compare(c)) if c.report().is_some())
    }

    #[test]
    fn files_are_compared_with_their_twin_or_with_each_other() {
        let mut w = TestWindow::new("compare");
        let (left, right) = (w.dir.join("left"), w.dir.join("right"));
        w.click("beta.txt", Primary);
        w.press_key(Key::F3, Modifiers::SHIFT);
        assert!(w.app.dialog.is_none(), "nothing to compare with yet");

        std::fs::write(left.join("beta.txt"), "one\ntwo\nthree").unwrap();
        std::fs::write(right.join("beta.txt"), "one\n2\nthree").unwrap();
        w.app.refresh_both();
        w.frame(vec![]);
        w.press_key(Key::F3, Modifiers::SHIFT);
        w.wait_until(compared);
        assert!(w.sees("Difference 1 of 1") && w.sees("two") && w.sees("2"));
        w.press_key(Key::Escape, Modifiers::NONE);

        // Two selected files are compared with each other.
        w.app.left.active_mut().toggle_select_index(2);
        w.app.left.active_mut().toggle_select_index(3);
        let pairs = w.app.files_to_compare().unwrap();
        assert_eq!(pairs, [Pair { left: left.join("alpha.txt"), right: left.join("beta.txt") }]);

        // More files give a list, where a pair can be opened and left again.
        for name in ["gamma.txt", "delta.txt"] {
            std::fs::write(left.join(name), name).unwrap();
        }
        std::fs::write(right.join("gamma.txt"), "gamma.txt").unwrap();
        w.app.refresh_both();
        w.app.left.active_mut().select_all();
        w.press_key(Key::F3, Modifiers::SHIFT);
        w.wait_until(compared);
        assert!(w.sees("1 of 4 files are identical"));
        let beta = w.texts.iter().rposition(|(t, _)| t == "beta.txt").unwrap();
        let show = w.texts[..beta].iter().rev().find(|(t, _)| t == "Show").unwrap().1.center();
        w.click_at(show, Primary);
        w.wait_until(compared);
        assert!(w.sees("Difference 1 of 1"));
        w.click("Back to the list", Primary);
        assert!(w.sees("1 of 4 files are identical"));
    }

    #[test]
    fn several_files_are_renamed_and_can_be_undone() {
        let mut w = TestWindow::new("rename");
        let left = w.dir.join("left");
        w.app.left.active_mut().select_all();
        w.press_key(Key::M, Modifiers::COMMAND);
        let Some(Dialog::BatchRename(dialog)) = &mut w.app.dialog else {
            panic!("no dialog");
        };
        dialog.rules.name = "same".to_string();
        dialog.update();
        w.frame(vec![]);
        // The folder is called "same" and the files "same.txt", which clash.
        assert!(w.sees("2 name(s) must be changed first"));
        w.press_key(Key::Enter, Modifiers::NONE);
        assert!(w.app.dialog.is_some() && w.app.running_rename.is_none());

        let Some(Dialog::BatchRename(dialog)) = &mut w.app.dialog else {
            panic!("no dialog");
        };
        dialog.rules.name = "sak [C]".to_string();
        dialog.update();
        w.frame(vec![]);
        w.click("Save (Enter)", Primary);
        w.wait_until(|app| app.running_rename.is_none() && app.last_rename.is_some());
        for name in ["sak 01", "sak 02.txt", "sak 03.txt"] {
            assert!(left.join(name).exists(), "{name}");
        }

        w.app.run_command(&w.ctx.clone(), Command::UndoRename);
        w.wait_until(|app| app.running_rename.is_none());
        assert!(left.join("folder").is_dir() && left.join("alpha.txt").exists());
        assert!(w.app.last_rename.is_none() && !left.join("sak 01").exists());
    }
}
