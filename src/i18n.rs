/// Supported UI languages.
///
/// Using an `enum` lets the Rust compiler guarantee that every text helper
/// handles every language (so we can never accidentally forget a translation).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Language {
    #[default]
    En,
    Sv,
}

impl Language {
    pub const ALL: [Language; 2] = [Language::En, Language::Sv];

    /// Name shown in the language selector (always in the language itself).
    pub fn display_name(self) -> &'static str {
        match self {
            Language::En => "English",
            Language::Sv => "Svenska",
        }
    }

    pub fn language_label(self) -> &'static str {
        match self {
            Language::En => "Language:",
            Language::Sv => "Språk:",
        }
    }

    // --- Top bar ---

    pub fn btn_refresh(self) -> &'static str {
        match self {
            Language::En => "↻ Refresh (Ctrl+R)",
            Language::Sv => "↻ Uppdatera (Ctrl+R)",
        }
    }

    pub fn btn_swap(self) -> &'static str {
        match self {
            Language::En => "⇄ Swap panes (Ctrl+U)",
            Language::Sv => "⇄ Byt paneler (Ctrl+U)",
        }
    }

    pub fn chk_show_hidden(self) -> &'static str {
        match self {
            Language::En => "Show hidden files",
            Language::Sv => "Visa dolda filer",
        }
    }

    pub fn top_hint(self) -> &'static str {
        match self {
            Language::En => "Tab: switch · Ctrl+T: tab · Space: select · Enter: open",
            Language::Sv => "Tab: byt panel · Ctrl+T: flik · Space: markera · Enter: öppna",
        }
    }

    pub fn tooltip_new_tab(self) -> &'static str {
        match self {
            Language::En => "New tab (Ctrl+T)",
            Language::Sv => "Ny flik (Ctrl+T)",
        }
    }

    pub fn tooltip_close_tab(self) -> &'static str {
        match self {
            Language::En => "Close tab (Ctrl+W)",
            Language::Sv => "Stäng flik (Ctrl+W)",
        }
    }

    pub fn status_tab_opened(self) -> &'static str {
        match self {
            Language::En => "Opened a new tab.",
            Language::Sv => "Öppnade en ny flik.",
        }
    }

    pub fn status_tab_closed(self) -> &'static str {
        match self {
            Language::En => "Closed tab.",
            Language::Sv => "Stängde fliken.",
        }
    }

    pub fn status_err_last_tab(self) -> &'static str {
        match self {
            Language::En => "Cannot close the last tab.",
            Language::Sv => "Kan inte stänga den sista fliken.",
        }
    }

    pub fn quick_search_label(self, query: &str) -> String {
        match self {
            Language::En => format!("Search: {query}"),
            Language::Sv => format!("Sök: {query}"),
        }
    }

    // --- Bottom F-key bar ---

    pub fn f2_rename(self) -> &'static str {
        match self {
            Language::En => "F2 Rename",
            Language::Sv => "F2 Byt namn",
        }
    }

    pub fn f3_view(self) -> &'static str {
        match self {
            Language::En => "F3 View",
            Language::Sv => "F3 Visa",
        }
    }

    pub fn f4_edit(self) -> &'static str {
        match self {
            Language::En => "F4 Edit",
            Language::Sv => "F4 Redigera",
        }
    }

    pub fn f5_copy(self) -> &'static str {
        match self {
            Language::En => "F5 Copy",
            Language::Sv => "F5 Kopiera",
        }
    }

    pub fn f6_move(self) -> &'static str {
        match self {
            Language::En => "F6 Move",
            Language::Sv => "F6 Flytta",
        }
    }

    pub fn f7_mkdir(self) -> &'static str {
        match self {
            Language::En => "F7 New folder",
            Language::Sv => "F7 Ny mapp",
        }
    }

    pub fn f8_delete(self) -> &'static str {
        match self {
            Language::En => "F8 Recycle",
            Language::Sv => "F8 Papperskorg",
        }
    }

    pub fn conflict_label(self) -> &'static str {
        match self {
            Language::En => "If file exists:",
            Language::Sv => "Om filen finns:",
        }
    }

    pub fn conflict_replace(self) -> &'static str {
        match self {
            Language::En => "Replace",
            Language::Sv => "Ersätt",
        }
    }

    pub fn conflict_skip(self) -> &'static str {
        match self {
            Language::En => "Skip",
            Language::Sv => "Hoppa över",
        }
    }

    pub fn conflict_keep_both(self) -> &'static str {
        match self {
            Language::En => "Keep both",
            Language::Sv => "Behåll båda",
        }
    }

    pub fn transfer_copying(self) -> &'static str {
        match self {
            Language::En => "Copying",
            Language::Sv => "Kopierar",
        }
    }

    pub fn transfer_moving(self) -> &'static str {
        match self {
            Language::En => "Moving",
            Language::Sv => "Flyttar",
        }
    }

    pub fn transfer_deleting(self) -> &'static str {
        match self {
            Language::En => "Deleting",
            Language::Sv => "Tar bort",
        }
    }

    pub fn delete_started(self) -> &'static str {
        match self {
            Language::En => "Deleting in background...",
            Language::Sv => "Borttagning körs i bakgrunden...",
        }
    }

    pub fn delete_cancelled(self) -> &'static str {
        match self {
            Language::En => "Deletion cancelled. Items already deleted are not restored.",
            Language::Sv => "Borttagningen avbröts. Redan borttagna objekt återställs inte.",
        }
    }

    pub fn link_tag(self) -> &'static str {
        match self {
            Language::En => "<LINK>",
            Language::Sv => "<LÄNK>",
        }
    }

    pub fn transfer_cancel(self) -> &'static str {
        match self {
            Language::En => "Cancel",
            Language::Sv => "Avbryt",
        }
    }

    pub fn transfer_started(self, is_move: bool) -> &'static str {
        match (self, is_move) {
            (Language::En, false) => "Fast copy running in background...",
            (Language::En, true) => "Move running in background...",
            (Language::Sv, false) => "Snabbkopiering körs i bakgrunden...",
            (Language::Sv, true) => "Flytt körs i bakgrunden...",
        }
    }

    pub fn transfer_cancelled(self) -> &'static str {
        match self {
            Language::En => "Transfer cancelled.",
            Language::Sv => "Överföringen avbröts.",
        }
    }

    pub fn transfer_done(self, is_move: bool, files: usize, skipped: usize) -> String {
        match (self, is_move) {
            (Language::En, false) if skipped > 0 => {
                format!("Copied {files} file(s), skipped {skipped}.")
            }
            (Language::En, false) => format!("Copied {files} file(s)."),
            (Language::En, true) if skipped > 0 => {
                format!("Moved {files} item(s), skipped {skipped}.")
            }
            (Language::En, true) => format!("Moved {files} item(s)."),
            (Language::Sv, false) if skipped > 0 => {
                format!("Kopierade {files} fil(er), hoppade över {skipped}.")
            }
            (Language::Sv, false) => format!("Kopierade {files} fil(er)."),
            (Language::Sv, true) if skipped > 0 => {
                format!("Flyttade {files} objekt, hoppade över {skipped}.")
            }
            (Language::Sv, true) => format!("Flyttade {files} objekt."),
        }
    }

    pub fn transfer_done_err(self, errors: usize, first_err: &str) -> String {
        match self {
            Language::En => format!("Transfer finished with {errors} error(s): {first_err}"),
            Language::Sv => format!("Överföringen klar med {errors} fel: {first_err}"),
        }
    }

    pub fn status_recycled(self, ok: usize) -> String {
        match self {
            Language::En => format!("Moved {ok} item(s) to Recycle Bin."),
            Language::Sv => format!("Flyttade {ok} objekt till papperskorgen."),
        }
    }

    pub fn status_recycled_err(self, ok: usize, err: &str) -> String {
        match self {
            Language::En => format!("Recycled {ok}, error: {err}"),
            Language::Sv => format!("Flyttade {ok} till papperskorg, fel: {err}"),
        }
    }

    pub fn dlg_delete_title_recycle(self) -> &'static str {
        match self {
            Language::En => "F8 – Move to Recycle Bin",
            Language::Sv => "F8 – Flytta till papperskorgen",
        }
    }

    pub fn dlg_delete_prompt_recycle(self, count: usize) -> String {
        match self {
            Language::En => format!("Move {count} item(s) to the Recycle Bin?"),
            Language::Sv => format!("Vill du flytta {count} objekt till papperskorgen?"),
        }
    }

    pub fn dlg_delete_permanent_checkbox(self) -> &'static str {
        match self {
            Language::En => "Delete permanently (skip Recycle Bin, Shift+F8)",
            Language::Sv => "Ta bort permanent (hoppa över papperskorgen, Shift+F8)",
        }
    }

    pub fn dlg_delete_confirm_recycle(self) -> &'static str {
        match self {
            Language::En => "Move to Bin (Enter)",
            Language::Sv => "Till papperskorg (Enter)",
        }
    }

    pub fn search_title(self) -> &'static str {
        match self {
            Language::En => "Instant Search (Name Index)",
            Language::Sv => "Snabbsök (Namnindex)",
        }
    }

    pub fn search_hint(self) -> &'static str {
        match self {
            Language::En => "Type name, *.rs, ext:pdf,docx, -ext:tmp...",
            Language::Sv => "Skriv namn, *.rs, ext:pdf,docx, -ext:tmp...",
        }
    }

    pub fn search_btn_rebuild(self) -> &'static str {
        match self {
            Language::En => "Rebuild index",
            Language::Sv => "Bygg om index",
        }
    }

    pub fn search_indexing(self, entries: usize, dirs: usize) -> String {
        match self {
            Language::En => format!("Indexing... {entries} items in {dirs} folders"),
            Language::Sv => format!("Indexerar... {entries} objekt i {dirs} mappar"),
        }
    }

    pub fn search_index_stats(self, entries: usize, unique: usize, age_secs: u64) -> String {
        let (minutes, hours) = (age_secs / 60, age_secs / 3600);
        let age = match self {
            Language::En if minutes == 0 => "just now".to_string(),
            Language::En if hours == 0 => format!("{minutes} min ago"),
            Language::En if hours < 48 => format!("{hours} h ago"),
            Language::En => format!("{} days ago", hours / 24),
            Language::Sv if minutes == 0 => "nyss".to_string(),
            Language::Sv if hours == 0 => format!("för {minutes} min sedan"),
            Language::Sv if hours < 48 => format!("för {hours} h sedan"),
            Language::Sv => format!("för {} dagar sedan", hours / 24),
        };
        match self {
            Language::En => format!("{entries} items ({unique} unique names), indexed {age}"),
            Language::Sv => format!("{entries} objekt ({unique} unika namn), indexerade {age}"),
        }
    }

    pub fn search_hits(self, shown: usize, capped: bool) -> String {
        match self {
            Language::En if capped => format!("Showing first {shown} matches"),
            Language::En => format!("{shown} match(es)"),
            Language::Sv if capped => format!("Visar första {shown} träffarna"),
            Language::Sv => format!("{shown} träff(ar)"),
        }
    }

    pub fn search_no_matches(self) -> &'static str {
        match self {
            Language::En => "No matching files found.",
            Language::Sv => "Inga matchande filer hittades.",
        }
    }

    pub fn search_hint_jump(self) -> &'static str {
        match self {
            Language::En => "Enter or double-click a result to jump there.",
            Language::Sv => "Enter eller dubbelklicka på en träff för att hoppa dit.",
        }
    }

    // --- Pane ---

    pub fn pane_left(self) -> &'static str {
        match self {
            Language::En => "Left",
            Language::Sv => "Vänster",
        }
    }

    pub fn pane_right(self) -> &'static str {
        match self {
            Language::En => "Right",
            Language::Sv => "Höger",
        }
    }

    pub fn tooltip_go_up(self) -> &'static str {
        match self {
            Language::En => "Go up one level (Backspace)",
            Language::Sv => "Upp en nivå (Backspace)",
        }
    }

    pub fn btn_go(self) -> &'static str {
        match self {
            Language::En => "Go",
            Language::Sv => "Gå",
        }
    }

    pub fn filter_label(self) -> &'static str {
        match self {
            Language::En => "Filter:",
            Language::Sv => "Filter:",
        }
    }

    pub fn filter_hint(self) -> &'static str {
        match self {
            Language::En => "name, *.rs, ext:jpg,png, -ext:lnk",
            Language::Sv => "namn, *.rs, ext:jpg,png, -ext:lnk",
        }
    }

    pub fn btn_search(self) -> &'static str {
        match self {
            Language::En => "Search (Ctrl+F)",
            Language::Sv => "Sök (Ctrl+F)",
        }
    }

    pub fn drive_tooltip(self, label: &str, free: &str, total: &str) -> String {
        let name = if label.is_empty() {
            match self {
                Language::En => "Drive",
                Language::Sv => "Enhet",
            }
        } else {
            label
        };
        if total.is_empty() {
            name.to_string()
        } else {
            match self {
                Language::En => format!("{name} – {free} free of {total}"),
                Language::Sv => format!("{name} – {free} ledigt av {total}"),
            }
        }
    }

    pub fn tooltip_clear_filter(self) -> &'static str {
        match self {
            Language::En => "Clear filter",
            Language::Sv => "Rensa filter",
        }
    }

    pub fn col_name(self) -> &'static str {
        match self {
            Language::En => "Name",
            Language::Sv => "Namn",
        }
    }

    pub fn col_size(self) -> &'static str {
        match self {
            Language::En => "Size",
            Language::Sv => "Storlek",
        }
    }

    pub fn col_modified(self) -> &'static str {
        match self {
            Language::En => "Modified",
            Language::Sv => "Ändrad",
        }
    }

    pub fn dir_tag(self) -> &'static str {
        match self {
            Language::En => "<DIR>",
            Language::Sv => "<MAPP>",
        }
    }

    pub fn folder_stats(self, dirs: usize, files: usize, size: &str) -> String {
        match self {
            Language::En => format!("{dirs} folders, {files} files ({size})"),
            Language::Sv => format!("{dirs} mappar, {files} filer ({size})"),
        }
    }

    pub fn selected_stats(self, count: usize, size: &str) -> String {
        match self {
            Language::En => format!("Selected: {count} ({size})"),
            Language::Sv => format!("Markerade: {count} ({size})"),
        }
    }

    pub fn err_read_dir(self, err: &str) -> String {
        match self {
            Language::En => format!("Could not read folder: {err}"),
            Language::Sv => format!("Kunde inte läsa mappen: {err}"),
        }
    }

    pub fn err_dir_not_found(self, path: &str) -> String {
        match self {
            Language::En => format!("Folder does not exist: {path}"),
            Language::Sv => format!("Mappen finns inte: {path}"),
        }
    }

    // --- Status messages ---

    pub fn status_ready(self) -> &'static str {
        match self {
            Language::En => {
                "Ready – use Tab to switch panes, arrow keys to navigate, F3–F8 for actions."
            }
            Language::Sv => {
                "Redo – använd Tab för att byta panel, piltangenter för att navigera, F3–F8 för åtgärder."
            }
        }
    }

    pub fn status_language_changed(self) -> &'static str {
        match self {
            Language::En => "Language changed to English.",
            Language::Sv => "Språk bytt till Svenska.",
        }
    }

    pub fn status_refreshed(self) -> &'static str {
        match self {
            Language::En => "Refreshed both panes.",
            Language::Sv => "Uppdaterade båda panelerna.",
        }
    }

    pub fn status_swapped(self) -> &'static str {
        match self {
            Language::En => "Swapped left and right panes.",
            Language::Sv => "Bytte plats på vänster och höger panel.",
        }
    }

    pub fn status_opened(self, name: &str) -> String {
        match self {
            Language::En => format!("Opened {name}"),
            Language::Sv => format!("Öppnade {name}"),
        }
    }

    pub fn status_err_open(self, name: &str, err: &str) -> String {
        match self {
            Language::En => format!("Could not open {name}: {err}"),
            Language::Sv => format!("Kunde inte öppna {name}: {err}"),
        }
    }

    pub fn status_err_rename_parent(self) -> &'static str {
        match self {
            Language::En => "Cannot rename '..'.",
            Language::Sv => "Det går inte att byta namn på '..'.",
        }
    }

    pub fn status_err_view_dir(self) -> &'static str {
        match self {
            Language::En => "Select a file (not a folder) for F3 View.",
            Language::Sv => "Välj en fil (inte en mapp) för F3 Visa.",
        }
    }

    pub fn status_err_read_file(self, name: &str, err: &str) -> String {
        match self {
            Language::En => format!("Could not read {name}: {err}"),
            Language::Sv => format!("Kunde inte läsa {name}: {err}"),
        }
    }

    pub fn status_err_edit_dir(self) -> &'static str {
        match self {
            Language::En => "Select a file (not a folder) for F4 Edit.",
            Language::Sv => "Välj en fil (inte en mapp) för F4 Redigera.",
        }
    }

    pub fn status_opened_editor(self, name: &str) -> String {
        match self {
            Language::En => format!("Opened {name} in editor"),
            Language::Sv => format!("Öppnade {name} i editor"),
        }
    }

    pub fn status_err_editor(self, err: &str) -> String {
        match self {
            Language::En => format!("Could not start editor: {err}"),
            Language::Sv => format!("Kunde inte starta editor: {err}"),
        }
    }

    pub fn status_err_no_copy_targets(self) -> &'static str {
        match self {
            Language::En => "No files or folders selected to copy.",
            Language::Sv => "Inga filer eller mappar valda att kopiera.",
        }
    }

    pub fn status_err_no_move_targets(self) -> &'static str {
        match self {
            Language::En => "No files or folders selected to move.",
            Language::Sv => "Inga filer eller mappar valda att flytta.",
        }
    }

    pub fn status_err_no_delete_targets(self) -> &'static str {
        match self {
            Language::En => "No files or folders selected to delete.",
            Language::Sv => "Inga filer eller mappar valda att ta bort.",
        }
    }

    pub fn status_err_destination(self, err: &str) -> String {
        match self {
            Language::En => format!("Invalid destination: {err}"),
            Language::Sv => format!("Ogiltig destination: {err}"),
        }
    }

    pub fn status_created_dir(self, path: &str) -> String {
        match self {
            Language::En => format!("Created folder {path}"),
            Language::Sv => format!("Skapade mappen {path}"),
        }
    }

    pub fn status_err_create_dir(self, err: &str) -> String {
        match self {
            Language::En => format!("Could not create folder: {err}"),
            Language::Sv => format!("Kunde inte skapa mapp: {err}"),
        }
    }

    pub fn status_renamed(self, new_name: &str) -> String {
        match self {
            Language::En => format!("Renamed to '{new_name}'."),
            Language::Sv => format!("Bytte namn till '{new_name}'."),
        }
    }

    pub fn status_err_rename(self, err: &str) -> String {
        match self {
            Language::En => format!("Could not rename: {err}"),
            Language::Sv => format!("Kunde inte byta namn: {err}"),
        }
    }

    pub fn status_deleted(self, ok: usize) -> String {
        match self {
            Language::En => format!("Deleted {ok} item(s)."),
            Language::Sv => format!("Tog bort {ok} objekt."),
        }
    }

    pub fn status_deleted_err(self, ok: usize, err: &str) -> String {
        match self {
            Language::En => format!("Deleted {ok}, error: {err}"),
            Language::Sv => format!("Tog bort {ok}, fel: {err}"),
        }
    }

    // --- Dialogs ---

    pub fn btn_cancel(self) -> &'static str {
        match self {
            Language::En => "Cancel (Esc)",
            Language::Sv => "Avbryt (Esc)",
        }
    }

    pub fn btn_close(self) -> &'static str {
        match self {
            Language::En => "Close (Esc)",
            Language::Sv => "Stäng (Esc)",
        }
    }

    pub fn dlg_copy_title(self) -> &'static str {
        match self {
            Language::En => "F5 – Copy",
            Language::Sv => "F5 – Kopiera",
        }
    }

    pub fn dlg_copy_prompt(self, count: usize) -> String {
        match self {
            Language::En => format!("Copy {count} item(s) to:"),
            Language::Sv => format!("Kopiera {count} objekt till:"),
        }
    }

    pub fn dlg_copy_confirm(self) -> &'static str {
        match self {
            Language::En => "Copy (Enter)",
            Language::Sv => "Kopiera (Enter)",
        }
    }

    pub fn dlg_move_title(self) -> &'static str {
        match self {
            Language::En => "F6 – Move",
            Language::Sv => "F6 – Flytta",
        }
    }

    pub fn dlg_move_prompt(self, count: usize) -> String {
        match self {
            Language::En => format!("Move {count} item(s) to:"),
            Language::Sv => format!("Flytta {count} objekt till:"),
        }
    }

    pub fn dlg_move_confirm(self) -> &'static str {
        match self {
            Language::En => "Move (Enter)",
            Language::Sv => "Flytta (Enter)",
        }
    }

    pub fn dlg_mkdir_title(self) -> &'static str {
        match self {
            Language::En => "F7 – New folder",
            Language::Sv => "F7 – Ny mapp",
        }
    }

    pub fn dlg_mkdir_prompt(self, parent: &str) -> String {
        match self {
            Language::En => format!("Create folder in {parent}"),
            Language::Sv => format!("Skapa mapp i {parent}"),
        }
    }

    pub fn dlg_mkdir_hint(self) -> &'static str {
        match self {
            Language::En => "Folder name",
            Language::Sv => "Mappnamn",
        }
    }

    pub fn dlg_mkdir_confirm(self) -> &'static str {
        match self {
            Language::En => "Create (Enter)",
            Language::Sv => "Skapa (Enter)",
        }
    }

    pub fn dlg_rename_title(self) -> &'static str {
        match self {
            Language::En => "F2 – Rename",
            Language::Sv => "F2 – Byt namn",
        }
    }

    pub fn dlg_rename_prompt(self, name: &str) -> String {
        match self {
            Language::En => format!("New name for '{name}':"),
            Language::Sv => format!("Nytt namn för '{name}':"),
        }
    }

    pub fn dlg_rename_confirm(self) -> &'static str {
        match self {
            Language::En => "Save (Enter)",
            Language::Sv => "Spara (Enter)",
        }
    }

    pub fn dlg_delete_title(self) -> &'static str {
        match self {
            Language::En => "F8 – Delete permanently",
            Language::Sv => "F8 – Ta bort permanent",
        }
    }

    pub fn dlg_delete_prompt(self, count: usize) -> String {
        match self {
            Language::En => format!(
                "Permanently delete {count} item(s)? (Does NOT move to Recycle Bin)"
            ),
            Language::Sv => format!(
                "Vill du ta bort {count} objekt permanent? (Hamnar INTE i papperskorgen)"
            ),
        }
    }

    pub fn dlg_delete_more(self, count: usize) -> String {
        match self {
            Language::En => format!("... and {count} more"),
            Language::Sv => format!("... och {count} till"),
        }
    }

    pub fn dlg_delete_confirm(self) -> &'static str {
        match self {
            Language::En => "Delete (Enter)",
            Language::Sv => "Ta bort (Enter)",
        }
    }

    pub fn dlg_view_title_enc(self, title: &str, encoding: &str) -> String {
        match self {
            Language::En => format!("F3 View – {title} ({encoding})"),
            Language::Sv => format!("F3 Visa – {title} ({encoding})"),
        }
    }

    pub fn dlg_view_binary_header(self) -> &'static str {
        match self {
            Language::En => "(Binary file – showing first bytes in hex)\n\n",
            Language::Sv => "(Binärfil – visar första byten i hex)\n\n",
        }
    }

    pub fn dlg_view_truncated(self) -> &'static str {
        match self {
            Language::En => "Showing only the first 64 KB of the file.",
            Language::Sv => "Visar bara de första 64 KB av filen.",
        }
    }
}

/// Declares texts that take no arguments. Both languages are required for each one.
macro_rules! texts {
    ($($name:ident: $en:literal, $sv:literal;)*) => {
        impl Language {
            $(pub fn $name(self) -> &'static str {
                match self {
                    Language::En => $en,
                    Language::Sv => $sv,
                }
            })*
        }
    };
}

texts! {
    menu_file: "File", "Arkiv";
    menu_edit: "Edit", "Redigera";
    menu_view: "View", "Visa";
    menu_go: "Go", "Gå";
    menu_tools: "Tools", "Verktyg";
    menu_help: "Help", "Hjälp";
    menu_language: "Language", "Språk";
    menu_sort: "Sort by", "Sortera efter";
    cmd_open: "Open", "Öppna";
    cmd_open_with: "Open with...", "Öppna med...";
    cmd_open_new_tab: "Open in new tab", "Öppna i ny flik";
    cmd_view: "View", "Visa innehåll";
    cmd_edit: "Edit in Notepad", "Redigera i Anteckningar";
    cmd_copy_to: "Copy to...", "Kopiera till...";
    cmd_move_to: "Move to...", "Flytta till...";
    cmd_rename: "Rename...", "Byt namn...";
    cmd_recycle: "Move to Recycle Bin...", "Flytta till papperskorgen...";
    cmd_delete: "Delete permanently...", "Ta bort permanent...";
    cmd_new_folder: "New folder...", "Ny mapp...";
    cmd_new_tab: "New tab", "Ny flik";
    cmd_close_tab: "Close tab", "Stäng flik";
    cmd_properties: "Properties", "Egenskaper";
    cmd_folder_properties: "Folder properties", "Mappens egenskaper";
    cmd_exit: "Exit", "Avsluta";
    cmd_cut: "Cut", "Klipp ut";
    cmd_copy: "Copy", "Kopiera";
    cmd_paste: "Paste", "Klistra in";
    cmd_copy_path: "Copy full path", "Kopiera fullständig sökväg";
    cmd_copy_name: "Copy name", "Kopiera namn";
    cmd_select_all: "Select all", "Markera alla";
    cmd_clear_selection: "Clear selection", "Avmarkera alla";
    cmd_invert_selection: "Invert selection", "Invertera markering";
    cmd_refresh: "Refresh", "Uppdatera";
    cmd_swap: "Swap panes", "Byt plats på panelerna";
    cmd_same_folder: "Show this folder in other pane", "Visa mappen i andra panelen";
    cmd_up: "Up one level", "Upp en nivå";
    cmd_home: "Home folder", "Hemmapp";
    cmd_search: "Search files...", "Sök filer...";
    cmd_rebuild_index: "Rebuild search index", "Bygg om sökindex";
    cmd_explorer: "Show in Explorer", "Visa i Utforskaren";
    cmd_terminal: "Open terminal here", "Öppna terminal här";
    cmd_windows_menu: "More options (Windows)...", "Fler alternativ (Windows)...";
    key_windows_menu: "Shift+right-click", "Skift+högerklick";
    cmd_favorites: "Favorites...", "Favoriter...";
    btn_favorites: "★ Favorites", "★ Favoriter";
    cmd_add_favorite: "Add current folder...", "Lägg till aktuell mapp...";
    cmd_add_entry_favorite: "Add to favorites...", "Lägg till i favoriter...";
    fav_title: "Favorites", "Favoriter";
    fav_empty: "No favorites yet. Add the current folder below.", "Inga favoriter än. Lägg till aktuell mapp nedan.";
    fav_hint: "Enter or 1-9: go there. Delete: remove from the list.", "Enter eller 1-9: gå dit. Delete: ta bort från listan.";
    place_add_favorite: "Add favorite", "Lägg till favorit";
    place_add_device: "Add folder as button", "Lägg till mapp som knapp";
    place_name: "Name", "Namn";
    place_path: "Folder", "Mapp";
    place_device_hint: "For example \\\\server\\share", "Till exempel \\\\server\\delad";
    btn_add: "Add", "Lägg till";
    cmd_connect_drive: "Connect network drive...", "Anslut nätverksenhet...";
    cmd_disconnect_drive: "Disconnect network drive...", "Koppla från nätverksenhet...";
    cmd_add_device: "Add folder as button...", "Lägg till mapp som knapp...";
    cmd_remove_device: "Remove button", "Ta bort knappen";
    tooltip_add_device: "Add a network drive or folder", "Lägg till nätverksenhet eller mapp";
    cmd_compare: "Compare files", "Jämför filer";
    cmp_title: "Compare files", "Jämför filer";
    cmp_same: "Identical", "Identiska";
    cmp_missing: "Missing in the other pane", "Saknas i andra panelen";
    cmp_show: "Show", "Visa";
    cmp_back: "Back to the list", "Tillbaka till listan";
    cmp_previous: "Previous (P)", "Föregående (P)";
    cmp_next: "Next (N)", "Nästa (N)";
    cmp_only_changes: "Only differences", "Bara skillnader";
    cmp_only_line_endings: "The text is the same. Only line endings or encoding differ.", "Texten är densamma. Bara radslut eller teckenkodning skiljer.";
    status_compare_what: "Select two files, or one that also exists in the other pane.", "Markera två filer, eller en som också finns i andra panelen.";
    status_compare_same_file: "Both panes show the same file.", "Båda panelerna visar samma fil.";
    cmd_batch_rename: "Rename several...", "Byt namn på flera...";
    cmd_undo_rename: "Undo last rename of several", "Ångra senaste namnbytet på flera";
    status_rename_busy: "Still renaming, please wait.", "Namnbytet pågår, vänta lite.";
    status_rename_undone: "The old names are back.", "De gamla namnen är tillbaka.";
    ren_name: "New name", "Nytt namn";
    ren_extension: "Extension", "Filändelse";
    ren_find: "Find", "Sök";
    ren_replace: "Replace with", "Ersätt med";
    ren_insert: "Insert:", "Infoga:";
    ren_mark_name: "name", "namn";
    ren_mark_counter: "counter", "räknare";
    ren_mark_date: "date", "datum";
    ren_mark_parent: "folder", "mapp";
    ren_match_case: "Match case", "Skilj på stora och små";
    ren_counter_start: "Counter from", "Räknare från";
    ren_counter_step: "step", "steg";
    ren_counter_digits: "digits", "siffror";
    ren_case_keep: "Unchanged", "Oförändrat";
    ren_case_lower: "lower case", "små bokstäver";
    ren_case_upper: "UPPER CASE", "STORA BOKSTÄVER";
    ren_case_title: "Title Case", "Stor Begynnelsebokstav";
    ren_invalid: "not allowed", "otillåtet namn";
    ren_duplicate: "same name twice", "samma namn två gånger";
    ren_taken: "already exists", "finns redan";
    cmd_shortcuts: "Keyboard shortcuts", "Kortkommandon";
    cmd_about: "About Rust Commander", "Om Rust Commander";
    about_text: "A fast dual-pane file manager written in Rust.", "En snabb filhanterare med två paneler, skriven i Rust.";
    status_nothing_to_paste: "There are no files on the clipboard.", "Det finns inga filer i urklipp.";
    status_nothing_selected: "No files or folders selected.", "Inga filer eller mappar valda.";
    status_index_started: "Rebuilding the search index...", "Bygger om sökindexet...";
}

impl Language {
    pub fn status_connecting(self, path: &str) -> String {
        match self {
            Language::En => format!("Connecting to {path}..."),
            Language::Sv => format!("Ansluter till {path}..."),
        }
    }

    pub fn status_place_added(self, name: &str) -> String {
        match self {
            Language::En => format!("Added {name}."),
            Language::Sv => format!("Lade till {name}."),
        }
    }

    pub fn status_renamed_many(self, count: usize) -> String {
        match self {
            Language::En => format!("Renamed {count} item(s). The Tools menu can undo it."),
            Language::Sv => format!("Bytte namn på {count} objekt. Kan ångras i menyn Verktyg."),
        }
    }

    pub fn status_err_rename_many(self, err: &str) -> String {
        match self {
            Language::En => format!("Nothing was renamed. {err}"),
            Language::Sv => format!("Inget bytte namn. {err}"),
        }
    }

    pub fn cmp_size_differs(self, left: &str, right: &str) -> String {
        match self {
            Language::En => format!("Different size: {left} and {right}"),
            Language::Sv => format!("Olika storlek: {left} och {right}"),
        }
    }

    pub fn cmp_differs_at(self, at: u64) -> String {
        match self {
            Language::En => format!("Same size, different content from byte {at}"),
            Language::Sv => format!("Samma storlek, olika innehåll från byte {at}"),
        }
    }

    pub fn cmp_summary(self, same: usize, total: usize) -> String {
        match self {
            Language::En => format!("{same} of {total} files are identical"),
            Language::Sv => format!("{same} av {total} filer är identiska"),
        }
    }

    pub fn cmp_position(self, at: usize, total: usize) -> String {
        match self {
            Language::En => format!("Difference {at} of {total}"),
            Language::Sv => format!("Skillnad {at} av {total}"),
        }
    }

    pub fn ren_title(self, count: usize) -> String {
        match self {
            Language::En => format!("Rename {count} item(s)"),
            Language::Sv => format!("Byt namn på {count} objekt"),
        }
    }

    pub fn ren_count(self, count: usize) -> String {
        match self {
            Language::En => format!("{count} will be renamed"),
            Language::Sv => format!("{count} får nytt namn"),
        }
    }

    pub fn ren_problems(self, count: usize) -> String {
        match self {
            Language::En => format!("{count} name(s) must be changed first"),
            Language::Sv => format!("{count} namn måste ändras först"),
        }
    }

    pub fn status_clipboard(self, count: usize, cut: bool) -> String {
        match (self, cut) {
            (Language::En, false) => format!("Copied {count} item(s) to the clipboard."),
            (Language::En, true) => format!("Cut {count} item(s). Paste to move them."),
            (Language::Sv, false) => format!("Kopierade {count} objekt till urklipp."),
            (Language::Sv, true) => format!("Klippte ut {count} objekt. Klistra in för att flytta."),
        }
    }

    pub fn status_err_action(self, err: &str) -> String {
        match self {
            Language::En => format!("That did not work: {err}"),
            Language::Sv => format!("Det gick inte: {err}"),
        }
    }

    /// Rows for the keyboard shortcut window.
    pub fn shortcut_rows(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Language::En => &[
                ("Tab", "Switch pane"),
                ("Ctrl+T / Ctrl+W", "New tab / close tab"),
                ("Ctrl+Tab", "Next tab"),
                ("Enter / Backspace", "Open / up one level"),
                ("Space / Insert", "Select and move down"),
                ("Ctrl+A / Ctrl+Shift+A", "Select all / clear selection"),
                ("Ctrl+D", "Favorites"),
                ("Ctrl+C / Ctrl+X / Ctrl+V", "Copy / cut / paste files"),
                ("Shift+right-click", "Windows context menu"),
                ("F2", "Rename"),
                ("Ctrl+M", "Rename several"),
                ("F3 / F4", "View / edit"),
                ("Shift+F3", "Compare files"),
                ("F5 / F6", "Copy / move to other pane"),
                ("F7", "New folder"),
                ("F8 / Shift+F8", "Recycle / delete permanently"),
                ("Ctrl+F / Alt+F7", "Search files"),
                ("Ctrl+R / Ctrl+U", "Refresh / swap panes"),
            ],
            Language::Sv => &[
                ("Tab", "Byt panel"),
                ("Ctrl+T / Ctrl+W", "Ny flik / stäng flik"),
                ("Ctrl+Tab", "Nästa flik"),
                ("Enter / Backspace", "Öppna / upp en nivå"),
                ("Space / Insert", "Markera och gå nedåt"),
                ("Ctrl+A / Ctrl+Shift+A", "Markera alla / avmarkera"),
                ("Ctrl+D", "Favoriter"),
                ("Ctrl+C / Ctrl+X / Ctrl+V", "Kopiera / klipp ut / klistra in filer"),
                ("Skift+högerklick", "Windows egen meny"),
                ("F2", "Byt namn"),
                ("Ctrl+M", "Byt namn på flera"),
                ("F3 / F4", "Visa / redigera"),
                ("Shift+F3", "Jämför filer"),
                ("F5 / F6", "Kopiera / flytta till andra panelen"),
                ("F7", "Ny mapp"),
                ("F8 / Shift+F8", "Papperskorg / ta bort permanent"),
                ("Ctrl+F / Alt+F7", "Sök filer"),
                ("Ctrl+R / Ctrl+U", "Uppdatera / byt plats på panelerna"),
            ],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_language_is_english() {
        assert_eq!(Language::default(), Language::En);
        assert_eq!(Language::En.display_name(), "English");
        assert_eq!(Language::Sv.display_name(), "Svenska");
    }
}
