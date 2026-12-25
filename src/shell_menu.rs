//! The classic Windows context menu, the one Explorer shows under "Show more options".
//!
//! It runs on a thread of its own with a hidden window. The menu needs a message loop while it
//! is open, and shell extensions can be slow; neither may stall the main window.

use std::path::PathBuf;
use std::sync::mpsc::Receiver;

/// What the menu is opened for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuFor {
    /// Files and folders in the same folder.
    Items(Vec<PathBuf>),
    /// The empty area inside a folder.
    Background(PathBuf),
}

/// Opens the menu at the mouse pointer. The receiver gets a message whenever a command may have
/// changed files, or an error text, and disconnects once the menu is done. `wake` is called
/// after each of these.
pub fn open(target: MenuFor, wake: impl Fn() + Send + 'static) -> Receiver<Result<(), String>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        #[cfg(windows)]
        {
            let report = |result: windows::core::Result<()>| {
                let _ = tx.send(result.map_err(|e| e.message()));
                wake();
            };
            if let Err(err) = win::run(&target, &report) {
                report(Err(err));
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (target, tx.send(Err("Windows only".to_string())));
        }
        drop(tx);
        wake();
    });
    rx
}

#[cfg(windows)]
mod win {
    use super::MenuFor;
    use std::cell::RefCell;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Ole::{OleFlushClipboard, OleInitialize, OleUninitialize};
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{
        BHID_SFUIObject, BHID_SFViewObject, CMF_NORMAL, CMIC_MASK_PTINVOKE, CMINVOKECOMMANDINFO,
        CMINVOKECOMMANDINFOEX, IContextMenu, IContextMenu2, IContextMenu3, ILFree, IShellItem,
        SHCreateItemFromParsingName, SHCreateShellItemArrayFromIDLists, SHCreateThreadRef,
        SHParseDisplayName, SHSetThreadRef,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
        DispatchMessageW, GetCursorPos, GetForegroundWindow, GetMessageW, HMENU, MSG, PostMessageW,
        RegisterClassW, SW_SHOWNORMAL, SetForegroundWindow, SetTimer, TPM_RETURNCMD,
        TPM_RIGHTBUTTON, TrackPopupMenuEx, TranslateMessage, WM_DRAWITEM, WM_INITMENUPOPUP,
        WM_MEASUREITEM, WM_MENUCHAR, WM_NULL, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
    };
    use windows::core::{HRESULT, IUnknown, Interface, PCSTR, PCWSTR, Result, w};

    const FIRST_ID: u32 = 1;
    const LAST_ID: u32 = 0x7FFF;
    const CMIC_MASK_UNICODE: u32 = 0x4000;

    /// The user backed out, for example by answering No to a delete question.
    const CANCELLED: [HRESULT; 3] = [
        HRESULT(0x800704C7u32 as i32), // ERROR_CANCELLED
        HRESULT(0x80270000u32 as i32), // COPYENGINE_E_USER_CANCELLED
        HRESULT(0x80004004u32 as i32), // E_ABORT
    ];

    thread_local! {
        /// The open menu, which draws some of its items and fills submenus on demand.
        static OPEN_MENU: RefCell<Option<IContextMenu>> = const { RefCell::new(None) };
    }

    struct Ole;

    impl Ole {
        fn new() -> Result<Self> {
            unsafe { OleInitialize(None)? };
            Ok(Self)
        }
    }

    impl Drop for Ole {
        fn drop(&mut self) {
            unsafe {
                // Files copied from the menu would otherwise vanish with this thread.
                let _ = OleFlushClipboard();
                OleUninitialize();
            }
        }
    }

    struct Pidl(*mut ITEMIDLIST);

    impl Drop for Pidl {
        fn drop(&mut self) {
            unsafe { ILFree(Some(self.0)) };
        }
    }

    struct Menu(HMENU);

    impl Drop for Menu {
        fn drop(&mut self) {
            let _ = unsafe { DestroyMenu(self.0) };
        }
    }

    struct Window(HWND);

    impl Drop for Window {
        fn drop(&mut self) {
            OPEN_MENU.set(None);
            let _ = unsafe { DestroyWindow(self.0) };
        }
    }

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain([0]).collect()
    }

    fn context_menu(target: &MenuFor) -> Result<IContextMenu> {
        unsafe {
            match target {
                MenuFor::Items(paths) => {
                    let mut ids = Vec::with_capacity(paths.len());
                    for path in paths {
                        let mut id = std::ptr::null_mut();
                        SHParseDisplayName(PCWSTR(wide(path).as_ptr()), None, &mut id, 0, None)?;
                        ids.push(Pidl(id));
                    }
                    let list: Vec<*const ITEMIDLIST> = ids.iter().map(|id| id.0.cast_const()).collect();
                    SHCreateShellItemArrayFromIDLists(&list)?.BindToHandler(None, &BHID_SFUIObject)
                }
                MenuFor::Background(dir) => {
                    let item: IShellItem =
                        SHCreateItemFromParsingName(PCWSTR(wide(dir).as_ptr()), None)?;
                    item.BindToHandler(None, &BHID_SFViewObject)
                }
            }
        }
    }

    /// Fills a new popup menu. Rename is left out, as it only works inside Explorer.
    fn fill(menu: &IContextMenu) -> Result<Menu> {
        unsafe {
            let popup = Menu(CreatePopupMenu()?);
            menu.QueryContextMenu(popup.0, 0, FIRST_ID, LAST_ID, CMF_NORMAL).ok()?;
            Ok(popup)
        }
    }

    unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if matches!(msg, WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR) {
            // Cloned so that nothing is borrowed if the handler causes further messages.
            if let Some(menu) = OPEN_MENU.with_borrow(Clone::clone) {
                let mut result = LRESULT(0);
                if let Ok(menu) = menu.cast::<IContextMenu3>() {
                    if unsafe { menu.HandleMenuMsg2(msg, w, l, Some(&mut result)) }.is_ok() {
                        return result;
                    }
                } else if msg != WM_MENUCHAR
                    && let Ok(menu) = menu.cast::<IContextMenu2>()
                    && unsafe { menu.HandleMenuMsg(msg, w, l) }.is_ok()
                {
                    return LRESULT((msg != WM_INITMENUPOPUP) as isize);
                }
            }
        }
        unsafe { DefWindowProcW(hwnd, msg, w, l) }
    }

    fn hidden_window(at: POINT) -> Result<Window> {
        unsafe {
            let instance = GetModuleHandleW(None)?.into();
            let class = w!("RustCommanderShellMenu");
            // Fails harmlessly when the class exists from an earlier menu.
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                lpszClassName: class,
                ..Default::default()
            });
            let (style, ex_style) = (WS_POPUP, WS_EX_TOOLWINDOW);
            CreateWindowExW(
                ex_style, class, None, style, at.x, at.y, 0, 0, None, None, Some(instance), None,
            )
            .map(Window)
        }
    }

    pub fn run(target: &MenuFor, report: &dyn Fn(Result<()>)) -> Result<()> {
        let _ole = Ole::new()?;
        unsafe {
            // Commands that keep working in the background hold a reference to this thread.
            let mut references = 0i32;
            let mut thread_ref: Option<IUnknown> = None;
            SHCreateThreadRef(&mut references, &mut thread_ref)?;
            SHSetThreadRef(thread_ref.as_ref())?;

            let result = show(target, report);

            drop(thread_ref);
            if std::ptr::read_volatile(&references) > 0 {
                // The timer makes sure the count is looked at even if no messages arrive.
                SetTimer(None, 0, 200, None);
                let mut msg = MSG::default();
                while std::ptr::read_volatile(&references) > 0
                    && GetMessageW(&mut msg, None, 0, 0).0 > 0
                {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                report(Ok(()));
            }
            let _ = SHSetThreadRef(None);
            result
        }
    }

    fn show(target: &MenuFor, report: &dyn Fn(Result<()>)) -> Result<()> {
        unsafe {
            let mut at = POINT::default();
            GetCursorPos(&mut at)?;
            let main_window = GetForegroundWindow();
            let menu = context_menu(target)?;
            let popup = fill(&menu)?;
            let window = hidden_window(at)?;
            OPEN_MENU.set(Some(menu.clone()));

            // Without this the menu would stay open when the user clicks elsewhere.
            let _ = SetForegroundWindow(window.0);
            let flags = (TPM_RETURNCMD | TPM_RIGHTBUTTON).0;
            let id = TrackPopupMenuEx(popup.0, flags, at.x, at.y, window.0, None).0 as u32;
            let _ = PostMessageW(Some(window.0), WM_NULL, WPARAM(0), LPARAM(0));
            // Give the keyboard back, unless the user has moved on to another window.
            if GetForegroundWindow() == window.0 {
                let _ = SetForegroundWindow(main_window);
            }
            if id < FIRST_ID {
                return Ok(());
            }

            let verb = (id - FIRST_ID) as usize;
            let dir = match target {
                MenuFor::Items(paths) => paths.first().and_then(|p| p.parent()),
                MenuFor::Background(dir) => Some(dir.as_path()),
            };
            let dir = wide(dir.unwrap_or(Path::new("")));
            let info = CMINVOKECOMMANDINFOEX {
                cbSize: size_of::<CMINVOKECOMMANDINFOEX>() as u32,
                fMask: CMIC_MASK_UNICODE | CMIC_MASK_PTINVOKE,
                hwnd: window.0,
                lpVerb: PCSTR(verb as *const u8),
                lpVerbW: PCWSTR(verb as *const u16),
                lpDirectoryW: PCWSTR(dir.as_ptr()),
                nShow: SW_SHOWNORMAL.0,
                ptInvoke: at,
                ..Default::default()
            };
            let result = menu.InvokeCommand((&raw const info).cast::<CMINVOKECOMMANDINFO>());
            report(result.or_else(|e| if CANCELLED.contains(&e.code()) { Ok(()) } else { Err(e) }));
            Ok(())
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows::Win32::UI::Shell::GCS_VERBW;
        use windows::Win32::UI::WindowsAndMessaging::{
            FindWindowW, GetMenuItemCount, GetMenuItemID, WM_CANCELMODE,
        };
        use windows::core::PSTR;

        /// Language-independent names of the commands in the menu.
        fn verbs(target: &MenuFor) -> Vec<String> {
            let _ole = Ole::new().unwrap();
            let menu = context_menu(target).unwrap();
            let popup = fill(&menu).unwrap();
            (0..unsafe { GetMenuItemCount(Some(popup.0)) })
                .filter_map(|i| {
                    let id = unsafe { GetMenuItemID(popup.0, i) };
                    if !(FIRST_ID..=LAST_ID).contains(&id) {
                        return None; // separator or submenu
                    }
                    let mut buf = [0u16; 128];
                    let text = PSTR(buf.as_mut_ptr().cast());
                    let id = (id - FIRST_ID) as usize;
                    unsafe { menu.GetCommandString(id, GCS_VERBW, None, text, 127) }.ok()?;
                    let len = buf.iter().position(|c| *c == 0)?;
                    Some(String::from_utf16_lossy(&buf[..len]))
                })
                .collect()
        }

        fn test_dir(name: &str) -> std::path::PathBuf {
            let dir = std::env::temp_dir().join(format!("rust_cmd_shell_{name}_{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            for file in ["a & b.txt", "åäö.txt"] {
                std::fs::write(dir.join(file), "x").unwrap();
            }
            dir
        }

        #[test]
        fn windows_menu_is_built_for_files_and_folder_background() {
            let dir = test_dir("build");
            let files = MenuFor::Items(vec![dir.join("a & b.txt"), dir.join("åäö.txt")]);
            let items = verbs(&files);
            for verb in ["copy", "delete", "properties"] {
                assert!(items.iter().any(|v| v == verb), "{verb} missing in {items:?}");
            }
            assert!(!items.iter().any(|v| v == "rename"), "{items:?}");

            let background = verbs(&MenuFor::Background(dir.clone()));
            // Paste is missing here: Windows only offers it inside Explorer. Our own menu has it.
            assert!(background.iter().any(|v| v == "properties"), "{background:?}");
            assert!(!background.iter().any(|v| v == "delete"), "{background:?}");

            assert!(context_menu(&MenuFor::Items(vec![dir.join("missing.txt")])).is_err());
            std::fs::remove_dir_all(&dir).unwrap();
        }

        /// Shows a real menu for three seconds, so it only runs when asked for.
        #[test]
        #[ignore = "opens a menu on the desktop"]
        fn real_menu_opens_and_closes_without_side_effects() {
            let dir = test_dir("real");
            let rx = super::super::open(MenuFor::Items(vec![dir.join("a & b.txt")]), || {});
            std::thread::sleep(std::time::Duration::from_secs(3));
            let shown = unsafe { FindWindowW(w!("#32768"), None) }.is_ok();
            let owner = unsafe { FindWindowW(w!("RustCommanderShellMenu"), None) }.unwrap();
            unsafe { PostMessageW(Some(owner), WM_CANCELMODE, WPARAM(0), LPARAM(0)) }.unwrap();
            let end = rx.recv_timeout(std::time::Duration::from_secs(5));
            assert!(shown);
            assert_eq!(end, Err(std::sync::mpsc::RecvTimeoutError::Disconnected));
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }
}
