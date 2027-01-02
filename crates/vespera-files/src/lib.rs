mod canvas;
mod dnd;
mod icons;
mod ops;
mod render;
mod state;
mod watcher;

use canvas::Canvas;
use ops::WorkerMsg;
use render::{LayoutData, ROW_H};
use smooth_core::edit::Move;
use state::{
    default_home_dir, parent_dir, parse_cli_args, ActiveOpProgress, CliAction, ContextAction,
    DropHighlight, DropTargetZone, DupRow, ExplorerState, FileOpKind, FileSettings, HitId,
    InlineInputMode, MarqueeState, NtfsAlgo, TabMode,
};
use std::cell::Cell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::Instant;
use windows::core::{BOOL, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWINDOWATTRIBUTE};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, ScreenToClient, HDC, PAINTSTRUCT};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForWindow, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent, TME_LEAVE,
    TRACKMOUSEEVENT, VIRTUAL_KEY, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE,
    VK_F2, VK_F5, VK_HOME, VK_LEFT, VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT,
    VK_TAB, VK_UP,
};
use windows::Win32::UI::Shell::{
    DragAcceptFiles, DragFinish, SetCurrentProcessExplicitAppUserModelID, HDROP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    FindWindowW, GetClientRect, GetMessageW, GetSystemMetrics, GetWindowLongPtrW,
    GetWindowThreadProcessId, IsIconic, LoadCursorW, LoadIconW, LoadImageW, PostQuitMessage,
    RegisterClassExW, SendMessageW, SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow,
    KillTimer, TranslateMessage, CS_DBLCLKS, CW_USEDEFAULT, FAPPCOMMAND_MASK, GWL_STYLE, HICON,
    ICON_BIG, ICON_SMALL, IDC_ARROW, IMAGE_ICON, LR_DEFAULTCOLOR, LR_SHARED, MINMAXINFO, MSG,
    SIZE_MINIMIZED, SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON, SWP_NOZORDER, SW_RESTORE,
    SW_SHOW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APPCOMMAND, WM_CHAR, WM_CLOSE, WM_COPYDATA,
    WM_DESTROY, WM_DPICHANGED, WM_DROPFILES, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_KEYDOWN,
    WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WM_PRINTCLIENT, WM_RBUTTONUP, WM_SETICON, WM_SIZE,
    WM_SYSKEYDOWN, WM_TIMER, WM_XBUTTONUP, WNDCLASSEXW, WS_OVERLAPPEDWINDOW, XBUTTON1, XBUTTON2,
};

const TIMER_SEARCH_DEBOUNCE: usize = 77;
const SEARCH_DEBOUNCE_MS: u32 = 120;

const COPYDATA_MAGIC: usize = 0x5646_494C; // "VFIL"
const COPYDATA_MAX_BYTES: usize = 32 * 1024;

const WM_MOUSELEAVE: u32 = 0x02A3;
const APPCOMMAND_BROWSER_BACKWARD: u16 = 1;
const APPCOMMAND_BROWSER_FORWARD: u16 = 2;

static APP_PTR: AtomicPtr<App> = AtomicPtr::new(std::ptr::null_mut());

thread_local! {
    static IN_MSG: Cell<bool> = const { Cell::new(false) };
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn lo_word(l: LPARAM) -> i32 {
    (l.0 as u32 & 0xFFFF) as u16 as i16 as i32
}

fn hi_word(l: LPARAM) -> i32 {
    ((l.0 as u32 >> 16) & 0xFFFF) as u16 as i16 as i32
}

fn key_held(vk: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(i32::from(vk.0)) < 0 }
}

fn decode_utf16_unit(unit: u16, pending_high: &mut Option<u16>) -> Option<char> {
    if (0xD800..=0xDBFF).contains(&unit) {
        *pending_high = Some(unit);
        return None;
    }
    if (0xDC00..=0xDFFF).contains(&unit) {
        let high = pending_high.take()?;
        let scalar = 0x10000 + ((u32::from(high) - 0xD800) << 10) + (u32::from(unit) - 0xDC00);
        return char::from_u32(scalar);
    }
    *pending_high = None;
    char::from_u32(u32::from(unit))
}

fn load_app_icons(instance: HINSTANCE) -> (HICON, HICON) {
    let load_metric = |res_id: usize, cx: i32, cy: i32| -> Option<HICON> {
        let handle = unsafe {
            LoadImageW(
                Some(instance),
                PCWSTR(std::ptr::without_provenance::<u16>(res_id)),
                IMAGE_ICON,
                cx.max(16),
                cy.max(16),
                LR_DEFAULTCOLOR | LR_SHARED,
            )
        }
        .ok()?;
        (!handle.0.is_null()).then_some(HICON(handle.0))
    };

    let big_w = unsafe { GetSystemMetrics(SM_CXICON) }.max(32);
    let big_h = unsafe { GetSystemMetrics(SM_CYICON) }.max(32);
    let sm_w = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16);
    let sm_h = unsafe { GetSystemMetrics(SM_CYSMICON) }.max(16);

    let fallback = unsafe {
        LoadIconW(
            Some(instance),
            PCWSTR(std::ptr::without_provenance::<u16>(2)),
        )
        .or_else(|_| {
            LoadIconW(
                Some(instance),
                PCWSTR(std::ptr::without_provenance::<u16>(1)),
            )
        })
    }
    .unwrap_or_default();

    let big = load_metric(2, big_w, big_h)
        .or_else(|| load_metric(1, big_w, big_h))
        .unwrap_or(fallback);
    let small = load_metric(2, sm_w, sm_h)
        .or_else(|| load_metric(1, sm_w, sm_h))
        .unwrap_or(big);
    (big, small)
}

fn apply_dark_dwm(hwnd: HWND) {
    let dark = BOOL(1);
    if unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWINDOWATTRIBUTE(20),
            &dark as *const _ as *const core::ffi::c_void,
            size_of::<BOOL>() as u32,
        )
    }
    .is_err()
    {
        let _ = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWINDOWATTRIBUTE(19),
                &dark as *const _ as *const core::ffi::c_void,
                size_of::<BOOL>() as u32,
            )
        };
    }

    // Windows 11-only DWM attributes (33..=36); errors are ignored on Windows 10 Build 19045.
    let corner: u32 = 2;
    let border = COLORREF(0x002D2D2D);
    let caption = COLORREF(0x00141414);
    let text = COLORREF(0x00FFFFFF);
    for (attr, ptr) in [
        (33, &corner as *const u32 as *const core::ffi::c_void),
        (34, &border as *const COLORREF as *const core::ffi::c_void),
        (35, &caption as *const COLORREF as *const core::ffi::c_void),
        (36, &text as *const COLORREF as *const core::ffi::c_void),
    ] {
        let _ = unsafe { DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(attr), ptr, 4) };
    }
}

struct App {
    hwnd: HWND,
    dpi: u32,
    canvas: Canvas,
    shell_icons: icons::ShellIconCache,
    state: ExplorerState,
    layout: Option<LayoutData>,
    tx: Sender<WorkerMsg>,
    rx: Receiver<WorkerMsg>,
    dup_cancel: Arc<AtomicBool>,
    dup_scan_id: u64,
    op_cancel: Arc<AtomicBool>,
    next_op_id: u64,
    pending_high_surrogate: Option<u16>,
    dragging_scroll: bool,
    drag_start_y: f32,
    drag_start_scroll: f32,
    watcher: Option<watcher::DirWatcher>,
    drop_registered: bool,
    pending_row_click: Option<usize>,
    pending_drag_start: Option<(f32, f32, Vec<PathBuf>)>,
    pending_do_drag_drop: Option<Vec<PathBuf>>,
}

impl App {
    fn new(cli: CliAction, start_this_pc: bool) -> Self {
        let initial_dir = match &cli {
            CliAction::OpenDir(d) => {
                if d.is_dir() {
                    d.clone()
                } else {
                    default_home_dir()
                }
            }
            CliAction::RevealFile(f) => parent_dir(f)
                .filter(|p| p.is_dir())
                .unwrap_or_else(default_home_dir),
            CliAction::OpenDuplicates(d) => {
                if d.is_dir() {
                    d.clone()
                } else {
                    default_home_dir()
                }
            }
        };

        let settings = ops::load_settings();
        let mut state = ExplorerState::new(initial_dir.clone());
        state.show_hidden = settings.show_hidden;
        state.quick_access = ops::load_quick_access();
        match cli {
            CliAction::RevealFile(target) => {
                state.active_mut().pending_reveal = Some(target);
            }
            CliAction::OpenDuplicates(dir) => {
                state.active_mut().mode = TabMode::Duplicates;
                state.active_mut().title = "Duplicates".into();
                state.dup.root = dir;
            }
            CliAction::OpenDir(_) => {
                if start_this_pc {
                    state.active_mut().open_this_pc();
                }
            }
        }

        let (tx, rx) = mpsc::channel();
        Self {
            hwnd: HWND::default(),
            dpi: 96,
            canvas: Canvas::new(),
            shell_icons: icons::ShellIconCache::new(),
            state,
            layout: None,
            tx,
            rx,
            dup_cancel: Arc::new(AtomicBool::new(false)),
            dup_scan_id: 0,
            op_cancel: Arc::new(AtomicBool::new(false)),
            next_op_id: 0,
            pending_high_surrogate: None,
            dragging_scroll: false,
            drag_start_y: 0.0,
            drag_start_scroll: 0.0,
            watcher: None,
            drop_registered: false,
            pending_row_click: None,
            pending_drag_start: None,
            pending_do_drag_drop: None,
        }
    }

    fn hwnd_raw(&self) -> isize {
        self.hwnd.0 as isize
    }

    fn repaint(&self) {
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    fn update_layout(&mut self) {
        let data = render::compute_layout(&self.state, &mut self.canvas);
        self.layout = Some(data);
    }

    fn sync_watcher(&mut self) {
        if self.hwnd.0.is_null() {
            self.watcher = None;
            return;
        }
        let tab = self.state.active();
        if tab.mode == TabMode::Browse && tab.cwd.is_dir() {
            if self
                .watcher
                .as_ref()
                .is_some_and(|w| w.matches(tab.id, &tab.cwd))
            {
                return;
            }
            self.watcher = None;
            self.watcher = watcher::DirWatcher::start(self.hwnd_raw(), tab.id, tab.cwd.clone());
        } else {
            self.watcher = None;
        }
    }

    fn finish_drag_drop(&mut self) {
        self.state.in_drag_drop = false;
        self.state.drop_highlight = None;
        self.pending_drag_start = None;
        self.pending_row_click = None;
        self.repaint();
    }

    fn open_this_pc(&mut self) {
        self.state.cancel_input();
        self.state.context_menu.visible = false;
        self.state.typeahead.clear();
        self.state.quick_access = ops::load_quick_access();
        self.state.active_mut().open_this_pc();
        self.state.status_msg = "Ready".into();
        self.sync_watcher();
        self.repaint();
    }

    fn open_recent(&mut self) {
        self.state.cancel_input();
        self.state.context_menu.visible = false;
        self.state.typeahead.clear();
        self.state.active_mut().open_recent();
        self.state.status_msg = "Loading recent files...".into();
        self.sync_watcher();
        let tab_id = self.state.active().id;
        ops::request_recent(self.hwnd_raw(), self.tx.clone(), tab_id);
        self.repaint();
    }

    fn open_in_new_tab(&mut self, dir: PathBuf) {
        if !dir.is_dir() {
            return;
        }
        self.state.new_tab(dir);
        self.refresh_active_dir(None, false);
        self.sync_watcher();
    }

    fn nav_up(&mut self) {
        match self.state.active().mode {
            TabMode::ThisPc | TabMode::Recent => {}
            TabMode::Browse => {
                if parent_dir(&self.state.active().cwd).is_none() {
                    self.open_this_pc();
                } else if self.state.active_mut().go_up().is_some() {
                    self.state.typeahead.clear();
                    self.refresh_active_dir(None, false);
                }
            }
            TabMode::SearchResults => {
                let cwd = self.state.active().cwd.clone();
                if parent_dir(&cwd).is_none() {
                    self.open_this_pc();
                } else if self.state.active_mut().go_up().is_some() {
                    self.state.typeahead.clear();
                    self.refresh_active_dir(None, false);
                }
            }
            TabMode::Duplicates => {
                if self.state.active_mut().go_up().is_some() {
                    self.state.typeahead.clear();
                    self.refresh_active_dir(None, false);
                }
            }
        }
    }

    fn refresh_active_dir(&mut self, reveal: Option<PathBuf>, preserve_selection: bool) {
        let mode = self.state.active().mode;
        if mode == TabMode::ThisPc {
            self.state.quick_access = ops::load_quick_access();
            self.state.status_msg = "Ready".into();
            self.sync_watcher();
            self.repaint();
            return;
        }
        if mode == TabMode::Recent {
            self.open_recent();
            return;
        }
        let show_hidden = self.state.show_hidden;
        let tab = self.state.active_mut();
        tab.loading = true;
        tab.error = None;
        tab.pending_watch_refresh = false;
        if let Some(r) = reveal {
            tab.pending_reveal = Some(r);
        }
        let tab_id = tab.id;
        let cwd = tab.cwd.clone();
        let rev = tab.pending_reveal.clone();
        ops::request_read_dir(
            self.hwnd_raw(),
            self.tx.clone(),
            tab_id,
            cwd,
            rev,
            show_hidden,
            preserve_selection,
        );
        self.sync_watcher();
        self.repaint();
    }

    fn navigate_to(&mut self, dir: PathBuf, reveal: Option<PathBuf>) {
        if !dir.is_dir() {
            self.state.active_mut().error = Some(format!("Folder not found: {}", dir.display()));
            self.repaint();
            return;
        }
        self.state.cancel_input();
        self.state.context_menu.visible = false;
        self.state.typeahead.clear();
        let tab = self.state.active_mut();
        tab.navigate_to(dir);
        tab.pending_reveal = reveal;
        self.refresh_active_dir(None, false);
    }

    fn toggle_hidden_files(&mut self) {
        self.state.show_hidden = !self.state.show_hidden;
        ops::save_settings(&FileSettings {
            show_hidden: self.state.show_hidden,
        });
        self.state.status_msg = if self.state.show_hidden {
            "Showing hidden & system files".into()
        } else {
            "Hiding hidden & system files".into()
        };
        if self.state.active().mode == TabMode::Browse {
            self.refresh_active_dir(None, true);
        } else {
            self.repaint();
        }
    }

    fn copy_paths_to_clipboard(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let formatted = ops::format_copy_paths(&paths);
        ops::set_clipboard_text(self.hwnd, &formatted);
        self.state.status_msg = format!(
            "Copied {} path{} to clipboard",
            paths.len(),
            if paths.len() == 1 { "" } else { "s" }
        );
        self.repaint();
    }

    fn open_terminal_at(&mut self, dir: PathBuf) {
        if ops::open_in_terminal(&dir) {
            self.state.status_msg = format!("Opened terminal in {}", dir.display());
        } else {
            self.state.status_msg = format!("Could not launch terminal for {}", dir.display());
        }
        self.repaint();
    }

    fn show_properties_for(&mut self, paths: Vec<PathBuf>) {
        if !ops::show_properties(self.hwnd, &paths) {
            self.state.status_msg = "Failed to open Properties dialog.".into();
            self.repaint();
        }
    }

    fn start_folder_sizes_if_enabled(&mut self) {
        let tab = self.state.active_mut();
        if tab.folder_sizes_enabled && tab.mode == TabMode::Browse {
            tab.folder_sizes_busy = true;
            let tab_id = tab.id;
            let path = tab.cwd.clone();
            ops::request_folder_sizes(self.hwnd_raw(), self.tx.clone(), tab_id, path);
        }
    }

    fn trigger_search(&mut self) {
        let query = if self.state.input_mode == InlineInputMode::SearchBar {
            self.state.text_box.text.clone()
        } else {
            self.state.active().search_query.clone()
        };
        let words = state::parse_filename_query(&query);
        let tab = self.state.active_mut();
        tab.search_query = query.clone();
        if words.is_empty() {
            if tab.mode == TabMode::SearchResults {
                tab.mode = TabMode::Browse;
                tab.search_results.clear();
                tab.search_busy = false;
            }
            self.sync_watcher();
            self.repaint();
            return;
        }

        if matches!(tab.mode, TabMode::ThisPc | TabMode::Recent) {
            tab.cwd = default_home_dir();
        }
        tab.mode = TabMode::SearchResults;
        tab.search_busy = true;
        tab.search_gen = tab.search_gen.wrapping_add(1);
        let search_gen = tab.search_gen;
        tab.selected.clear();
        tab.focus_idx = None;
        tab.scroll_y = 0.0;
        let tab_id = tab.id;
        let root = tab.cwd.clone();
        self.sync_watcher();
        ops::request_search(self.hwnd_raw(), self.tx.clone(), tab_id, search_gen, root, query);
        self.repaint();
    }

    fn schedule_search_debounce(&mut self) {
        if self.hwnd.0.is_null() {
            self.trigger_search();
            return;
        }
        unsafe {
            let _ = SetTimer(Some(self.hwnd), TIMER_SEARCH_DEBOUNCE, SEARCH_DEBOUNCE_MS, None);
        }
    }

    fn start_duplicate_scan(&mut self) {
        if self.state.dup.scanning {
            self.dup_cancel.store(true, Ordering::Relaxed);
            self.dup_scan_id = self.dup_scan_id.wrapping_add(1);
            self.state.dup.scanning = false;
            self.state.dup.status = "Scan cancelled.".into();
            self.repaint();
            return;
        }
        let root = self.state.dup.root.clone();
        if !root.is_dir() {
            self.state.dup.status = format!("Folder not found: {}", root.display());
            self.repaint();
            return;
        }
        self.dup_cancel = Arc::new(AtomicBool::new(false));
        self.dup_scan_id = self.dup_scan_id.wrapping_add(1);
        let scan_id = self.dup_scan_id;
        self.state.dup.scanning = true;
        self.state.dup.groups.clear();
        self.state.dup.selected_paths.clear();
        self.state.dup.focused_path = None;
        self.state.dup.preview_bitmap = None;
        self.state.dup.preview_meta.clear();
        self.state.dup.status = format!("Scanning {}...", root.display());
        ops::request_duplicates(
            self.hwnd_raw(),
            self.tx.clone(),
            scan_id,
            root,
            self.state.dup.min_size,
            self.dup_cancel.clone(),
        );
        self.repaint();
    }

    fn toggle_duplicates_mode(&mut self, root_override: Option<PathBuf>) {
        self.state.cancel_input();
        self.state.context_menu.visible = false;
        self.state.typeahead.clear();
        if self.state.active().mode == TabMode::Duplicates && root_override.is_none() {
            let cwd = self.state.active().cwd.clone();
            self.state.active_mut().mode = TabMode::Browse;
            self.state.active_mut().title = state::dir_title(&cwd);
            self.refresh_active_dir(None, false);
        } else {
            let root = root_override.unwrap_or_else(|| self.state.active().cwd.clone());
            self.state.active_mut().mode = TabMode::Duplicates;
            self.state.active_mut().title = "Duplicates".into();
            self.state.dup.root = root;
            self.sync_watcher();
            self.repaint();
        }
    }

    fn open_selected(&mut self) {
        let items = self.state.active().selected_items();
        let Some(first) = items.first().cloned().cloned() else {
            return;
        };
        if first.is_dir {
            self.navigate_to(first.path, None);
        } else {
            ops::open_item(&first.path);
        }
    }

    fn copy_or_cut(&mut self, is_cut: bool) {
        let paths = self.state.active().selected_paths();
        if paths.is_empty() {
            return;
        }
        let ok = ops::write_clipboard_files(self.hwnd, &paths, is_cut);
        self.state.clipboard = Some(state::ClipboardState {
            paths: paths.clone(),
            is_cut,
        });
        let verb = if is_cut { "Cut" } else { "Copied" };
        self.state.status_msg = if ok {
            format!("{verb} {} item(s) to clipboard", paths.len())
        } else {
            format!("{verb} {} item(s)", paths.len())
        };
        self.repaint();
    }

    fn begin_op(&mut self, op_kind: FileOpKind) -> Option<ops::OpTarget> {
        if self.state.active_op.is_some() {
            self.state.status_msg = "An operation is already running.".into();
            self.repaint();
            return None;
        }
        self.next_op_id = self.next_op_id.wrapping_add(1).max(1);
        let op_id = self.next_op_id;
        self.op_cancel = Arc::new(AtomicBool::new(false));
        self.state.active_op = Some(ActiveOpProgress {
            op_id,
            op_kind,
            current_file: String::new(),
            files_done: 0,
            files_total: 0,
            bytes_done: 0,
            bytes_total: 0,
            throughput_bps: 0,
            cancelling: false,
        });
        Some(ops::OpTarget {
            hwnd_raw: self.hwnd_raw(),
            tx: self.tx.clone(),
            op_id,
            tab_id: self.state.active().id,
            cancel: self.op_cancel.clone(),
        })
    }

    fn cancel_active_op(&mut self) {
        self.op_cancel.store(true, Ordering::Relaxed);
        if let Some(op) = &mut self.state.active_op {
            op.cancelling = true;
        }
        self.state.status_msg = "Cancelling operation...".into();
        self.repaint();
    }

    /// Whether the copy or move has begun. Only one runs at a time.
    fn start_paste(&mut self, sources: Vec<PathBuf>, dest_dir: PathBuf, is_cut: bool) -> bool {
        if sources.is_empty() || !dest_dir.is_dir() {
            return false;
        }
        let op_kind = if is_cut {
            FileOpKind::Move
        } else {
            FileOpKind::Copy
        };
        let Some(target) = self.begin_op(op_kind) else {
            return false;
        };
        self.state.status_msg = if is_cut {
            "Moving items...".into()
        } else {
            "Copying items...".into()
        };
        ops::request_paste(target, dest_dir, sources, is_cut);
        self.repaint();
        true
    }

    fn paste_into_dir(&mut self, dest_dir: PathBuf) {
        if !dest_dir.is_dir() {
            return;
        }
        let (sources, is_cut, from_win_clipboard) =
            if let Some((paths, cut)) = ops::read_clipboard_files(self.hwnd) {
                (paths, cut, true)
            } else if let Some(clip) = &self.state.clipboard {
                (clip.paths.clone(), clip.is_cut, false)
            } else {
                self.state.status_msg = "Clipboard has no files.".into();
                self.repaint();
                return;
            };

        // Keep cut clipboard intact until WorkerMsg::OpDone confirms success.
        let _ = (from_win_clipboard, self.start_paste(sources, dest_dir, is_cut));
    }

    fn paste_into_cwd(&mut self) {
        if self.state.active().mode != TabMode::Browse {
            return;
        }
        let dest_dir = self.state.active().cwd.clone();
        self.paste_into_dir(dest_dir);
    }

    fn prompt_fast_delete(&mut self) {
        if self.state.active_op.is_some() {
            self.state.status_msg = "Wait for current operation to finish.".into();
            self.repaint();
            return;
        }
        if matches!(
            self.state.active().mode,
            TabMode::Duplicates | TabMode::ThisPc
        ) {
            return;
        }
        let paths = self.state.active().selected_paths();
        if paths.is_empty() {
            return;
        }
        self.state.start_fast_delete_confirm(paths);
        self.repaint();
    }

    fn confirm_fast_delete(&mut self) {
        let Some(confirm) = self.state.fast_delete_confirm.take() else {
            return;
        };
        let Some(target) = self.begin_op(FileOpKind::FastDelete) else {
            return;
        };
        let refresh_dir = self.state.active().cwd.clone();
        self.state.status_msg = format!("Fast deleting {} item(s)...", confirm.paths.len());
        ops::request_fast_delete(target, refresh_dir, confirm.paths);
        self.repaint();
    }

    fn start_compact(&mut self, algo: Option<NtfsAlgo>) {
        if matches!(
            self.state.active().mode,
            TabMode::Duplicates | TabMode::ThisPc
        ) {
            return;
        }
        let selected = self.state.active().selected_paths();
        let targets = if !selected.is_empty() {
            selected
        } else if self.state.active().mode == TabMode::Browse
            && parent_dir(&self.state.active().cwd).is_some()
        {
            vec![self.state.active().cwd.clone()]
        } else {
            self.state.status_msg = "Select a file or folder (non-root) to compress.".into();
            self.repaint();
            return;
        };
        let op_kind = match algo {
            Some(a) => FileOpKind::NtfsCompress(a),
            None => FileOpKind::NtfsUncompress,
        };
        let Some(target) = self.begin_op(op_kind) else {
            return;
        };
        let refresh_dir = self.state.active().cwd.clone();
        self.state.status_msg = match algo {
            Some(a) => format!("Compressing with NTFS {}...", a.label()),
            None => "Uncompressing NTFS target...".into(),
        };
        ops::request_compact(target, refresh_dir, targets, algo);
        self.repaint();
    }

    fn delete_selected_to_recycle(&mut self) {
        if self.state.active().mode == TabMode::Duplicates {
            let paths: Vec<PathBuf> = self.state.dup.selected_paths.iter().cloned().collect();
            if paths.is_empty() {
                return;
            }
            let tab_id = self.state.active().id;
            self.state.status_msg = format!("Moving {} duplicate(s) to Recycle Bin...", paths.len());
            ops::request_recycle(self.hwnd_raw(), self.tx.clone(), tab_id, paths, true, None);
            self.repaint();
            return;
        }
        let paths = self.state.active().selected_paths();
        if paths.is_empty() {
            return;
        }
        let tab_id = self.state.active().id;
        let cwd = self.state.active().cwd.clone();
        self.state.status_msg = format!("Moving {} item(s) to Recycle Bin...", paths.len());
        ops::request_recycle(
            self.hwnd_raw(),
            self.tx.clone(),
            tab_id,
            paths,
            false,
            Some(cwd),
        );
        self.repaint();
    }

    fn zip_selected(&mut self) {
        let paths = self.state.active().selected_paths();
        if paths.is_empty() {
            return;
        }
        let tab_id = self.state.active().id;
        let dest_dir = self.state.active().cwd.clone();
        self.state.status_msg = "Creating ZIP archive...".into();
        ops::request_zip(self.hwnd_raw(), self.tx.clone(), tab_id, dest_dir, paths);
        self.repaint();
    }

    fn extract_selected(&mut self) {
        let items = self.state.active().selected_items();
        if items.len() != 1 || items[0].is_dir || !items[0].name.to_ascii_lowercase().ends_with(".zip") {
            return;
        }
        let zip_path = items[0].path.clone();
        let tab_id = self.state.active().id;
        let refresh_dir = self.state.active().cwd.clone();
        self.state.status_msg = "Extracting ZIP archive...".into();
        ops::request_extract(
            self.hwnd_raw(),
            self.tx.clone(),
            tab_id,
            zip_path,
            refresh_dir,
        );
        self.repaint();
    }

    fn handle_worker_messages(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                WorkerMsg::DirLoaded {
                    tab_id,
                    path,
                    entries,
                    reveal,
                    preserve_selection,
                    error,
                } => {
                    let table_h = self
                        .layout
                        .as_ref()
                        .map_or(500.0, |l| l.table_body.h.max(60.0));
                    let mut should_size = false;
                    let renaming = matches!(self.state.input_mode, InlineInputMode::Rename { .. });
                    let hwnd_raw = self.hwnd_raw();
                    if let Some(tab) = self.state.tabs.iter_mut().find(|t| t.id == tab_id) {
                        if tab.cwd == path {
                            tab.loading = false;
                            if !renaming && std::mem::take(&mut tab.pending_watch_refresh) {
                                watcher::post_dir_changed(hwnd_raw, tab_id);
                            }
                            tab.error = error;
                            if preserve_selection {
                                tab.set_entries_preserving_selection(entries);
                                let max_s = (tab.visible_entries().len() as f32 * ROW_H - table_h).max(0.0);
                                tab.scroll_y = tab.scroll_y.clamp(0.0, max_s);
                            } else {
                                tab.set_entries(entries);
                            }
                            let pending = tab.pending_reveal.take();
                            if let Some(rev) = reveal.or(pending) {
                                tab.reveal_and_scroll(&rev, table_h, ROW_H);
                            }
                            should_size = tab.folder_sizes_enabled && tab.error.is_none();
                        }
                    }
                    if should_size {
                        self.start_folder_sizes_if_enabled();
                    }
                    self.state.status_msg = "Ready".into();
                }
                WorkerMsg::RecentLoaded { tab_id, entries } => {
                    if let Some(tab) = self.state.tabs.iter_mut().find(|t| t.id == tab_id) {
                        if tab.mode == TabMode::Recent {
                            tab.loading = false;
                            tab.error = None;
                            tab.set_entries(entries);
                        }
                    }
                    self.state.status_msg = "Ready".into();
                }
                WorkerMsg::FolderSizes {
                    tab_id,
                    path,
                    sizes,
                } => {
                    if let Some(tab) = self.state.tabs.iter_mut().find(|t| t.id == tab_id) {
                        if tab.cwd == path {
                            tab.folder_sizes_busy = false;
                            if tab.folder_sizes_enabled {
                                tab.apply_folder_sizes(sizes);
                            }
                        }
                    }
                }
                WorkerMsg::SearchDone {
                    tab_id,
                    search_gen,
                    query,
                    results,
                } => {
                    if let Some(tab) = self.state.tabs.iter_mut().find(|t| t.id == tab_id) {
                        if tab.mode == TabMode::SearchResults
                            && tab.search_gen == search_gen
                            && tab.search_query == query
                        {
                            let prev_selected: std::collections::HashSet<String> = tab
                                .selected
                                .iter()
                                .filter_map(|&i| {
                                    tab.search_results.get(i).map(|e| state::path_cmp_key(&e.path))
                                })
                                .collect();
                            let prev_anchor = tab
                                .anchor
                                .and_then(|i| tab.search_results.get(i))
                                .map(|e| state::path_cmp_key(&e.path));

                            tab.search_busy = false;
                            tab.search_results = results;
                            tab.selected.clear();
                            tab.anchor = None;
                            tab.focus_idx = None;
                            if !prev_selected.is_empty() {
                                for (idx, item) in tab.search_results.iter().enumerate() {
                                    let key = state::path_cmp_key(&item.path);
                                    if prev_selected.contains(&key) {
                                        tab.selected.insert(idx);
                                    }
                                    if prev_anchor.as_ref() == Some(&key) {
                                        tab.anchor = Some(idx);
                                        tab.focus_idx = Some(idx);
                                    }
                                }
                                if tab.anchor.is_none() {
                                    tab.anchor = tab.selected.iter().next().copied();
                                    tab.focus_idx = tab.anchor;
                                }
                            }
                            tab.sort_entries();
                        }
                    }
                }
                WorkerMsg::DuplicatesDone {
                    scan_id,
                    root,
                    groups,
                } => {
                    if scan_id == self.dup_scan_id
                        && self.state.dup.root == root
                        && !self.dup_cancel.load(Ordering::Relaxed)
                    {
                        self.state.dup.scanning = false;
                        self.state.dup.set_groups(groups);
                        if let Some(first) = self.state.dup.focused_path.clone() {
                            ops::request_preview(self.hwnd_raw(), self.tx.clone(), first);
                        }
                    }
                }
                WorkerMsg::PreviewLoaded { path, bitmap, meta } => {
                    if self.state.dup.focused_path.as_ref() == Some(&path) {
                        self.state.dup.preview_bitmap = bitmap;
                        self.state.dup.preview_meta = meta;
                    }
                }
                WorkerMsg::Recycled {
                    tab_id,
                    paths,
                    from_dup,
                    ok,
                    refresh_dir,
                } => {
                    if ok {
                        if from_dup {
                            self.state.dup.remove_recycled(&paths);
                            if let Some(next) = self.state.dup.focused_path.clone() {
                                ops::request_preview(self.hwnd_raw(), self.tx.clone(), next);
                            }
                        } else if let Some(tab) = self.state.tabs.iter_mut().find(|t| t.id == tab_id) {
                            tab.remove_search_results(&paths);
                            if tab.mode == TabMode::Recent {
                                tab.entries.retain(|e| !paths.iter().any(|p| p == &e.path));
                                tab.selected.clear();
                            }
                            if tab.mode == TabMode::Browse {
                                if let Some(dir) = refresh_dir {
                                    if tab.cwd == dir {
                                        ops::request_read_dir(
                                            self.hwnd_raw(),
                                            self.tx.clone(),
                                            tab_id,
                                            dir,
                                            None,
                                            self.state.show_hidden,
                                            false,
                                        );
                                    }
                                }
                            }
                        }
                        self.state.status_msg = format!("Moved {} item(s) to Recycle Bin", paths.len());
                    } else {
                        self.state.status_msg = "Recycle Bin operation cancelled or failed.".into();
                    }
                }
                WorkerMsg::OpProgress {
                    op_id,
                    op_kind,
                    current_file,
                    files_done,
                    files_total,
                    bytes_done,
                    bytes_total,
                    throughput_bps,
                } => {
                    if let Some(op) = &mut self.state.active_op {
                        if op.op_id == op_id {
                            op.op_kind = op_kind;
                            op.current_file = current_file;
                            op.files_done = files_done;
                            op.files_total = files_total;
                            op.bytes_done = bytes_done;
                            op.bytes_total = bytes_total;
                            op.throughput_bps = throughput_bps;
                        }
                    }
                }
                WorkerMsg::OpDone {
                    op_id,
                    tab_id,
                    refresh_dir,
                    old_path,
                    reveal_path,
                    deleted_paths,
                    message,
                    error,
                } => {
                    if op_id != 0
                        && self
                            .state
                            .active_op
                            .as_ref()
                            .is_some_and(|op| op.op_id == op_id)
                    {
                        self.state.active_op = None;
                    }
                    if let Some(err) = error {
                        self.state.status_msg = err.clone();
                        if let Some(tab) = self.state.tabs.iter_mut().find(|t| t.id == tab_id) {
                            tab.error = Some(err);
                        }
                    } else {
                        let was_move = message.starts_with("Moved ");
                        self.state.status_msg = message;
                        if was_move && self.state.clipboard.as_ref().is_some_and(|c| c.is_cut) {
                            self.state.clipboard = None;
                            ops::clear_clipboard(self.hwnd);
                        }
                        let mut search_to_rerun: Option<(u64, PathBuf, String)> = None;
                        if let Some(tab) = self.state.tabs.iter_mut().find(|t| t.id == tab_id) {
                            tab.error = None;
                            if !deleted_paths.is_empty() {
                                tab.remove_search_results(&deleted_paths);
                            }
                            if let (Some(old), Some(new)) = (old_path.as_deref(), reveal_path.as_deref()) {
                                tab.rename_search_result(old, new);
                            }
                            if tab.mode == TabMode::SearchResults && tab.cwd == refresh_dir {
                                let query = tab.search_query.clone();
                                if !state::parse_filename_query(&query).is_empty() {
                                    tab.search_busy = true;
                                    tab.search_gen = tab.search_gen.wrapping_add(1);
                                    search_to_rerun = Some((tab.search_gen, tab.cwd.clone(), query));
                                }
                            } else if tab.cwd == refresh_dir && tab.mode == TabMode::Browse {
                                tab.pending_reveal = reveal_path.clone();
                                ops::request_read_dir(
                                    self.hwnd_raw(),
                                    self.tx.clone(),
                                    tab_id,
                                    refresh_dir,
                                    reveal_path,
                                    self.state.show_hidden,
                                    false,
                                );
                            }
                        }
                        if let Some((search_gen, root, query)) = search_to_rerun {
                            ops::request_search(self.hwnd_raw(), self.tx.clone(), tab_id, search_gen, root, query);
                        }
                    }
                }
            }
        }
        self.repaint();
    }

    fn commit_input(&mut self) {
        let mode = self.state.input_mode.clone();
        let text = self.state.text_box.text.trim().to_string();
        self.state.cancel_input();
        match mode {
            InlineInputMode::None => {}
            InlineInputMode::AddressBar => {
                if !text.is_empty() {
                    let p = PathBuf::from(&text);
                    if p.is_dir() {
                        self.navigate_to(p, None);
                    } else if p.is_file() {
                        if let Some(parent) = parent_dir(&p) {
                            self.navigate_to(parent, Some(p));
                        }
                    } else {
                        self.state.active_mut().error = Some(format!("Path not found: {text}"));
                    }
                }
            }
            InlineInputMode::SearchBar => {
                self.state.active_mut().search_query = text;
                self.trigger_search();
            }
            InlineInputMode::Rename { target } => {
                if !text.is_empty() {
                    let tab_id = self.state.active().id;
                    let cwd = self.state.active().cwd.clone();
                    self.state.active_mut().pending_watch_refresh = false;
                    ops::request_rename(
                        self.hwnd_raw(),
                        self.tx.clone(),
                        tab_id,
                        target,
                        text,
                        cwd,
                    );
                } else if self.state.active().pending_watch_refresh {
                    self.refresh_active_dir(None, true);
                }
            }
            InlineInputMode::NewFolder => {
                if !text.is_empty() {
                    let tab_id = self.state.active().id;
                    let cwd = self.state.active().cwd.clone();
                    ops::request_create_folder(
                        self.hwnd_raw(),
                        self.tx.clone(),
                        tab_id,
                        cwd,
                        text,
                    );
                }
            }
            InlineInputMode::DupRoot => {
                if !text.is_empty() {
                    let p = PathBuf::from(&text);
                    if p.is_dir() {
                        self.state.dup.root = p;
                        self.start_duplicate_scan();
                    } else {
                        self.state.dup.status = format!("Folder not found: {text}");
                    }
                }
            }
        }
        self.repaint();
    }

    fn execute_context_action(&mut self, action: ContextAction) {
        let from_sel = self.state.context_menu.from_selection;
        let ctx_target = self.state.context_menu.target_path.clone();
        let ctx_is_dir = self.state.context_menu.target_is_dir;
        self.state.context_menu.visible = false;
        match action {
            ContextAction::Open => {
                if from_sel {
                    self.open_selected();
                } else if let Some(p) = ctx_target {
                    if ctx_is_dir {
                        self.navigate_to(p, None);
                    } else {
                        ops::open_item(&p);
                    }
                }
            }
            ContextAction::OpenInNewTab => {
                let target = if from_sel {
                    self.state
                        .active()
                        .selected_items()
                        .first()
                        .filter(|i| i.is_dir)
                        .map(|i| i.path.clone())
                } else {
                    ctx_target.filter(|p| p.is_dir())
                };
                if let Some(dir) = target {
                    self.open_in_new_tab(dir);
                }
            }
            ContextAction::OpenContainingFolder => {
                let target = if from_sel {
                    self.state.active().selected_paths().into_iter().next()
                } else {
                    ctx_target
                };
                if let Some(p) = target {
                    if let Some(parent) = parent_dir(&p) {
                        self.navigate_to(parent, Some(p));
                    }
                }
            }
            ContextAction::OpenInTerminal => {
                let dir = if from_sel {
                    self.state
                        .active()
                        .selected_items()
                        .first()
                        .filter(|i| i.is_dir)
                        .map(|i| i.path.clone())
                } else if ctx_is_dir {
                    ctx_target
                } else if self.state.active().mode == TabMode::Browse {
                    Some(self.state.active().cwd.clone())
                } else {
                    None
                };
                if let Some(d) = dir {
                    self.open_terminal_at(d);
                }
            }
            ContextAction::Copy => self.copy_or_cut(false),
            ContextAction::CopyPath => {
                let paths = if from_sel {
                    self.state.active().selected_paths()
                } else if let Some(p) = ctx_target {
                    vec![p]
                } else if self.state.active().mode == TabMode::Browse {
                    vec![self.state.active().cwd.clone()]
                } else {
                    Vec::new()
                };
                self.copy_paths_to_clipboard(paths);
            }
            ContextAction::Cut => self.copy_or_cut(true),
            ContextAction::Paste => {
                if from_sel && ctx_is_dir {
                    if let Some(dest) = ctx_target {
                        self.paste_into_dir(dest);
                        return;
                    }
                }
                self.paste_into_cwd();
            }
            ContextAction::Rename => {
                self.state.start_rename();
                self.repaint();
            }
            ContextAction::Zip => self.zip_selected(),
            ContextAction::Extract => self.extract_selected(),
            ContextAction::CompactXpress8k => self.start_compact(Some(NtfsAlgo::Xpress8k)),
            ContextAction::CompactLzx => self.start_compact(Some(NtfsAlgo::Lzx)),
            ContextAction::Uncompress => self.start_compact(None),
            ContextAction::Delete => self.delete_selected_to_recycle(),
            ContextAction::FastDelete => self.prompt_fast_delete(),
            ContextAction::NewFolder => {
                self.state.start_new_folder();
                self.repaint();
            }
            ContextAction::ToggleHidden => self.toggle_hidden_files(),
            ContextAction::Refresh => self.refresh_active_dir(None, true),
            ContextAction::Properties => {
                let paths = if from_sel {
                    self.state.active().selected_paths()
                } else if let Some(p) = ctx_target {
                    vec![p]
                } else if self.state.active().mode == TabMode::Browse {
                    vec![self.state.active().cwd.clone()]
                } else {
                    Vec::new()
                };
                self.show_properties_for(paths);
            }
            ContextAction::ScanDuplicates => {
                let target = if from_sel {
                    self.state
                        .active()
                        .selected_items()
                        .first()
                        .filter(|i| i.is_dir)
                        .map(|i| i.path.clone())
                        .unwrap_or_else(|| self.state.active().cwd.clone())
                } else {
                    ctx_target.unwrap_or_else(|| self.state.active().cwd.clone())
                };
                self.toggle_duplicates_mode(Some(target));
                self.start_duplicate_scan();
            }
        }
    }

    fn handle_click(&mut self, x: f32, y: f32, dbl: bool) {
        self.update_layout();
        let Some(layout) = self.layout.clone() else {
            return;
        };
        let hit = render::hit_test(&layout, &self.state, x, y);

        if self.state.context_menu.visible {
            if let HitId::ContextItem(idx) = hit {
                if let Some(item) = self.state.context_menu.items.get(idx).cloned() {
                    if item.enabled {
                        self.execute_context_action(item.action);
                        return;
                    }
                }
            }
            self.state.context_menu.visible = false;
            self.repaint();
            return;
        }

        // If user clicks outside active text input, cancel inline edit cleanly.
        let keep_input = matches!(
            (&self.state.input_mode, hit),
            (InlineInputMode::AddressBar, HitId::AddressBar)
                | (InlineInputMode::SearchBar, HitId::SearchBar)
                | (InlineInputMode::DupRoot, HitId::DupRootEdit)
        );
        if self.state.input_mode != InlineInputMode::None && !keep_input {
            self.state.cancel_input();
        }

        match hit {
            HitId::Tab(idx) => {
                self.state.switch_tab(idx);
                self.sync_watcher();
            }
            HitId::TabClose(idx) => {
                if self.state.close_tab(idx) {
                    self.sync_watcher();
                }
            }
            HitId::NewTab => {
                let fallback = self.state.active().cwd.clone();
                self.state.new_tab_this_pc(fallback);
                self.state.quick_access = ops::load_quick_access();
                self.sync_watcher();
            }
            HitId::BtnDuplicates => {
                self.toggle_duplicates_mode(None);
            }
            HitId::NavBack => {
                if self.state.active_mut().go_back().is_some() {
                    self.state.typeahead.clear();
                    self.refresh_active_dir(None, false);
                }
            }
            HitId::NavForward => {
                if self.state.active_mut().go_forward().is_some() {
                    self.state.typeahead.clear();
                    self.refresh_active_dir(None, false);
                }
            }
            HitId::NavUp => {
                self.nav_up();
            }
            HitId::NavRefresh => {
                if self.state.active().mode == TabMode::Duplicates {
                    self.start_duplicate_scan();
                } else {
                    self.refresh_active_dir(None, true);
                }
            }
            HitId::Breadcrumb(seg_idx) => {
                if self.state.active().mode == TabMode::ThisPc {
                    self.open_this_pc();
                } else if self.state.active().mode == TabMode::Recent {
                    self.open_recent();
                } else if let Some(seg) = state::breadcrumbs(&self.state.active().cwd).get(seg_idx).cloned() {
                    self.navigate_to(seg.path, None);
                }
            }
            HitId::AddressBar => self.state.start_address_edit(),
            HitId::SearchBar => self.state.start_search_edit(),
            HitId::BtnNewFolder => self.state.start_new_folder(),
            HitId::BtnCut => self.copy_or_cut(true),
            HitId::BtnCopy => self.copy_or_cut(false),
            HitId::BtnPaste => self.paste_into_cwd(),
            HitId::BtnRename => {
                self.state.start_rename();
            }
            HitId::BtnDelete => self.delete_selected_to_recycle(),
            HitId::BtnZip => self.zip_selected(),
            HitId::BtnExtract => self.extract_selected(),
            HitId::BtnCompact => self.start_compact(Some(NtfsAlgo::Xpress8k)),
            HitId::BtnCancelOp => self.cancel_active_op(),
            HitId::BtnConfirmFastDelete => self.confirm_fast_delete(),
            HitId::BtnCancelFastDelete => {
                self.state.fast_delete_confirm = None;
            }
            HitId::BtnFolderSizes => {
                if self.state.active().mode == TabMode::Browse {
                    let tab = self.state.active_mut();
                    tab.folder_sizes_enabled = !tab.folder_sizes_enabled;
                    if tab.folder_sizes_enabled {
                        self.start_folder_sizes_if_enabled();
                    } else {
                        tab.folder_sizes_busy = false;
                        for item in &mut tab.entries {
                            item.folder_bytes = None;
                        }
                    }
                }
            }
            HitId::BtnShowHidden => {
                self.toggle_hidden_files();
            }
            HitId::SidebarRecent => {
                self.open_recent();
            }
            HitId::ThisPcNav => {
                self.open_this_pc();
            }
            HitId::ThisPcCard(idx) | HitId::SidebarItem(idx) => {
                if let Some(qa) = self.state.quick_access.get(idx).cloned() {
                    self.navigate_to(qa.path, None);
                }
            }
            HitId::ColHeader(col) => {
                self.state.active_mut().set_sort(col);
            }
            HitId::FileRow(idx) => {
                if dbl {
                    self.pending_row_click = None;
                    self.pending_drag_start = None;
                    self.state.active_mut().select_single(idx);
                    self.open_selected();
                } else {
                    if key_held(VK_CONTROL) {
                        self.pending_row_click = None;
                        self.state.active_mut().toggle_select(idx);
                    } else if key_held(VK_SHIFT) {
                        self.pending_row_click = None;
                        self.state.active_mut().range_select(idx);
                    } else if self.state.active().selected.contains(&idx) {
                        self.pending_row_click = Some(idx);
                    } else {
                        self.pending_row_click = None;
                        self.state.active_mut().select_single(idx);
                    }
                    if !self.state.in_drag_drop && self.state.input_mode == InlineInputMode::None {
                        let paths = self.state.active().selected_paths();
                        if !paths.is_empty() {
                            self.pending_drag_start = Some((x, y, paths));
                        }
                    }
                }
            }
            HitId::FileTableEmpty => {
                if !dbl {
                    if !key_held(VK_CONTROL) && !key_held(VK_SHIFT) {
                        self.state.active_mut().selected.clear();
                    }
                    if matches!(
                        self.state.active().mode,
                        TabMode::Browse | TabMode::SearchResults | TabMode::Recent
                    ) {
                        self.state.marquee = Some(MarqueeState {
                            active: true,
                            anchor_x: x,
                            anchor_y: y,
                            current_x: x,
                            current_y: y,
                        });
                        unsafe {
                            SetCapture(self.hwnd);
                        }
                    }
                }
            }
            HitId::ScrollbarTrack => {
                let total_h = layout.total_content_h;
                let track = if self.state.active().mode == TabMode::Duplicates {
                    layout.dup_list
                } else {
                    layout.table_body
                };
                if total_h > track.h {
                    self.dragging_scroll = true;
                    self.drag_start_y = y;
                    self.drag_start_scroll = if self.state.active().mode == TabMode::Duplicates {
                        self.state.dup.scroll_y
                    } else {
                        self.state.active().scroll_y
                    };
                    unsafe {
                        SetCapture(self.hwnd);
                    }
                }
            }
            HitId::DupRootEdit => {
                self.state.input_mode = InlineInputMode::DupRoot;
                self.state.text_box = smooth_core::edit::TextBox::new(
                    &self.state.dup.root.to_string_lossy(),
                );
                self.state.text_box.select_all();
            }
            HitId::DupScanBtn => self.start_duplicate_scan(),
            HitId::DupSelectAllExceptFirst => {
                self.state.dup.select_all_except_first();
            }
            HitId::DupMoveToRecycle => {
                self.delete_selected_to_recycle();
            }
            HitId::DupRow(row_idx) => {
                if let Some(DupRow::FileItem { group_idx, file_idx }) =
                    self.state.dup.rows().get(row_idx).cloned()
                {
                    if let Some(path) = self
                        .state
                        .dup
                        .groups
                        .get(group_idx)
                        .and_then(|g| g.paths.get(file_idx))
                        .cloned()
                    {
                        self.state.dup.toggle_path(&path);
                        ops::request_preview(self.hwnd_raw(), self.tx.clone(), path);
                    }
                }
            }
            HitId::ContextItem(_) | HitId::None => {}
        }
        self.repaint();
    }

    fn handle_middle_click(&mut self, x: f32, y: f32) {
        self.update_layout();
        let Some(layout) = self.layout.clone() else {
            return;
        };
        let hit = render::hit_test(&layout, &self.state, x, y);
        match hit {
            HitId::FileRow(idx) => {
                if let Some(item) = self.state.active().visible_entries().get(idx).cloned() {
                    if item.is_dir {
                        self.open_in_new_tab(item.path);
                    }
                }
            }
            HitId::SidebarItem(idx) | HitId::ThisPcCard(idx) => {
                if let Some(qa) = self.state.quick_access.get(idx).cloned() {
                    self.open_in_new_tab(qa.path);
                }
            }
            HitId::Breadcrumb(seg_idx) => {
                if !matches!(
                    self.state.active().mode,
                    TabMode::ThisPc | TabMode::Recent
                ) {
                    if let Some(seg) = state::breadcrumbs(&self.state.active().cwd)
                        .get(seg_idx)
                        .cloned()
                    {
                        self.open_in_new_tab(seg.path);
                    }
                }
            }
            HitId::ThisPcNav => {
                let fallback = self.state.active().cwd.clone();
                self.state.new_tab_this_pc(fallback);
                self.state.quick_access = ops::load_quick_access();
                self.sync_watcher();
                self.repaint();
            }
            HitId::SidebarRecent => {
                let fallback = self.state.active().cwd.clone();
                let idx = self.state.new_tab_recent(fallback);
                let tab_id = self.state.tabs[idx].id;
                self.sync_watcher();
                ops::request_recent(self.hwnd_raw(), self.tx.clone(), tab_id);
                self.repaint();
            }
            HitId::Tab(idx) => {
                if self.state.close_tab(idx) {
                    self.sync_watcher();
                    self.repaint();
                }
            }
            _ => {}
        }
    }

    fn handle_right_click(&mut self, x: f32, y: f32) {
        self.update_layout();
        let Some(layout) = self.layout.clone() else {
            return;
        };
        let hit = render::hit_test(&layout, &self.state, x, y);
        let has_clipboard = self
            .state
            .clipboard
            .as_ref()
            .is_some_and(|c| !c.paths.is_empty())
            || ops::has_clipboard_files(self.hwnd);

        match hit {
            HitId::ThisPcCard(idx) | HitId::SidebarItem(idx) => {
                if let Some(qa) = self.state.quick_access.get(idx).cloned() {
                    self.state
                        .open_target_context_menu(x, y, qa.path, qa.is_drive);
                    self.repaint();
                }
            }
            HitId::FileRow(idx) if self.state.active().mode != TabMode::Duplicates => {
                self.state
                    .open_context_menu(x, y, Some(idx), has_clipboard);
                self.repaint();
            }
            HitId::FileTableEmpty
                if matches!(self.state.active().mode, TabMode::Browse | TabMode::Recent) =>
            {
                self.state.open_context_menu(x, y, None, has_clipboard);
                self.repaint();
            }
            _ if self.state.active().mode == TabMode::ThisPc
                && layout.main_area.contains(x, y) =>
            {
                self.state.open_empty_this_pc_menu(x, y);
                self.repaint();
            }
            _ => {
                self.state.context_menu.visible = false;
                self.repaint();
            }
        }
    }

    fn handle_wheel(&mut self, delta: i32, pt_x: f32) {
        let Some(layout) = &self.layout else {
            return;
        };
        let step = -(delta as f32 / 120.0) * (ROW_H * 3.0);
        if pt_x < layout.sidebar.right() {
            let max_s = (layout.sidebar_content_h - layout.sidebar.h).max(0.0);
            self.state.sidebar_scroll_y = (self.state.sidebar_scroll_y + step).clamp(0.0, max_s);
        } else if self.state.active().mode == TabMode::Duplicates {
            let max_s = (layout.total_content_h - layout.dup_list.h).max(0.0);
            self.state.dup.scroll_y = (self.state.dup.scroll_y + step).clamp(0.0, max_s);
        } else if self.state.active().mode == TabMode::ThisPc {
            let max_s = (layout.total_content_h - layout.main_area.h).max(0.0);
            let tab = self.state.active_mut();
            tab.scroll_y = (tab.scroll_y + step).clamp(0.0, max_s);
        } else {
            let max_s = (layout.total_content_h - layout.table_body.h).max(0.0);
            let tab = self.state.active_mut();
            tab.scroll_y = (tab.scroll_y + step).clamp(0.0, max_s);
        }
        self.repaint();
    }

    fn handle_keydown(&mut self, vk: VIRTUAL_KEY) -> bool {
        let ctrl = key_held(VK_CONTROL);
        let shift = key_held(VK_SHIFT);
        let alt = key_held(VK_MENU);

        // Global shortcuts that work anywhere
        if ctrl && !alt {
            match vk.0 as u8 {
                b'T' => {
                    let fallback = self.state.active().cwd.clone();
                    self.state.new_tab_this_pc(fallback);
                    self.state.quick_access = ops::load_quick_access();
                    self.sync_watcher();
                    self.repaint();
                    return true;
                }
                b'W' => {
                    let idx = self.state.active_tab;
                    if self.state.close_tab(idx) {
                        self.sync_watcher();
                        self.repaint();
                    }
                    return true;
                }
                b'L' => {
                    self.state.start_address_edit();
                    self.repaint();
                    return true;
                }
                b'F' => {
                    self.state.start_search_edit();
                    self.repaint();
                    return true;
                }
                b'H' => {
                    self.toggle_hidden_files();
                    return true;
                }
                b'N' if shift => {
                    self.state.start_new_folder();
                    self.repaint();
                    return true;
                }
                _ => {}
            }
            if vk == VK_TAB {
                self.state.next_tab();
                self.sync_watcher();
                self.repaint();
                return true;
            }
        }

        if self.state.input_mode != InlineInputMode::None {
            match vk {
                VK_ESCAPE => {
                    let was_rename = matches!(self.state.input_mode, InlineInputMode::Rename { .. });
                    self.state.cancel_input();
                    if was_rename && self.state.active().pending_watch_refresh {
                        self.refresh_active_dir(None, true);
                    } else {
                        self.repaint();
                    }
                    return true;
                }
                VK_RETURN => {
                    self.commit_input();
                    return true;
                }
                VK_LEFT => {
                    self.state.text_box.go(
                        if ctrl { Move::WordLeft } else { Move::Left },
                        shift,
                    );
                    self.repaint();
                    return true;
                }
                VK_RIGHT => {
                    self.state.text_box.go(
                        if ctrl { Move::WordRight } else { Move::Right },
                        shift,
                    );
                    self.repaint();
                    return true;
                }
                VK_HOME => {
                    self.state.text_box.go(Move::Start, shift);
                    self.repaint();
                    return true;
                }
                VK_END => {
                    self.state.text_box.go(Move::End, shift);
                    self.repaint();
                    return true;
                }
                VK_BACK => {
                    self.state
                        .text_box
                        .delete(if ctrl { Move::WordLeft } else { Move::Left });
                    if self.state.input_mode == InlineInputMode::SearchBar {
                        self.schedule_search_debounce();
                    } else {
                        self.repaint();
                    }
                    return true;
                }
                VK_DELETE => {
                    self.state
                        .text_box
                        .delete(if ctrl { Move::WordRight } else { Move::Right });
                    if self.state.input_mode == InlineInputMode::SearchBar {
                        self.schedule_search_debounce();
                    } else {
                        self.repaint();
                    }
                    return true;
                }
                _ => {}
            }

            if ctrl && !alt {
                match vk.0 as u8 {
                    b'A' => {
                        self.state.text_box.select_all();
                        self.repaint();
                        return true;
                    }
                    b'C' => {
                        let sel = self.state.text_box.selected();
                        if !sel.is_empty() {
                            ops::set_clipboard_text(self.hwnd, &sel);
                        }
                        return true;
                    }
                    b'X' => {
                        let sel = self.state.text_box.selected();
                        if !sel.is_empty() {
                            ops::set_clipboard_text(self.hwnd, &sel);
                            self.state.text_box.insert("");
                            if self.state.input_mode == InlineInputMode::SearchBar {
                                self.trigger_search();
                            } else {
                                self.repaint();
                            }
                        }
                        return true;
                    }
                    b'V' => {
                        if let Some(pasted) = ops::read_clipboard_text(self.hwnd) {
                            self.state.text_box.insert(&pasted);
                            if self.state.input_mode == InlineInputMode::SearchBar {
                                self.trigger_search();
                            } else {
                                self.repaint();
                            }
                        }
                        return true;
                    }
                    _ => {}
                }
            }
            return true;
        }

        // Navigation & file shortcuts
        if alt && !ctrl {
            match vk {
                VK_LEFT => {
                    if self.state.active_mut().go_back().is_some() {
                        self.state.typeahead.clear();
                        self.refresh_active_dir(None, false);
                    }
                    return true;
                }
                VK_RIGHT => {
                    if self.state.active_mut().go_forward().is_some() {
                        self.state.typeahead.clear();
                        self.refresh_active_dir(None, false);
                    }
                    return true;
                }
                VK_UP => {
                    self.nav_up();
                    return true;
                }
                VK_RETURN => {
                    let paths = if matches!(
                        self.state.active().mode,
                        TabMode::Browse | TabMode::SearchResults | TabMode::Recent
                    ) {
                        let sel = self.state.active().selected_paths();
                        if !sel.is_empty() {
                            sel
                        } else if self.state.active().mode == TabMode::Browse {
                            vec![self.state.active().cwd.clone()]
                        } else {
                            Vec::new()
                        }
                    } else {
                        Vec::new()
                    };
                    if !paths.is_empty() {
                        self.show_properties_for(paths);
                    }
                    return true;
                }
                _ => return false,
            }
        }

        if ctrl && !alt {
            match vk.0 as u8 {
                b'C' if shift => {
                    let paths = if matches!(
                        self.state.active().mode,
                        TabMode::Browse | TabMode::SearchResults | TabMode::Recent
                    ) {
                        let sel = self.state.active().selected_paths();
                        if !sel.is_empty() {
                            sel
                        } else if self.state.active().mode == TabMode::Browse {
                            vec![self.state.active().cwd.clone()]
                        } else {
                            Vec::new()
                        }
                    } else {
                        Vec::new()
                    };
                    self.copy_paths_to_clipboard(paths);
                    return true;
                }
                b'C' => {
                    self.copy_or_cut(false);
                    return true;
                }
                b'X' => {
                    self.copy_or_cut(true);
                    return true;
                }
                b'V' => {
                    self.paste_into_cwd();
                    return true;
                }
                b'A' => {
                    if self.state.active().mode == TabMode::Duplicates {
                        self.state.dup.select_all_except_first();
                    } else {
                        self.state.active_mut().select_all();
                    }
                    self.repaint();
                    return true;
                }
                _ => {}
            }
        }

        match vk {
            VK_BACK => {
                self.nav_up();
                true
            }
            VK_F5 => {
                if self.state.active().mode == TabMode::Duplicates {
                    self.start_duplicate_scan();
                } else {
                    self.refresh_active_dir(None, true);
                }
                true
            }
            VK_F2 => {
                self.state.start_rename();
                self.repaint();
                true
            }
            VK_DELETE => {
                if shift {
                    self.prompt_fast_delete();
                } else {
                    self.delete_selected_to_recycle();
                }
                true
            }
            VK_RETURN => {
                if self.state.fast_delete_confirm.is_some() {
                    self.confirm_fast_delete();
                } else {
                    self.open_selected();
                }
                true
            }
            VK_ESCAPE => {
                self.state.typeahead.clear();
                if self.state.context_menu.visible {
                    self.state.context_menu.visible = false;
                } else if self.state.fast_delete_confirm.is_some() {
                    self.state.fast_delete_confirm = None;
                } else if self.state.active_op.is_some() {
                    self.cancel_active_op();
                    return true;
                } else if self.state.active().mode == TabMode::SearchResults {
                    let tab = self.state.active_mut();
                    tab.mode = TabMode::Browse;
                    tab.search_query.clear();
                    tab.search_results.clear();
                    self.sync_watcher();
                }
                self.repaint();
                true
            }
            VK_UP | VK_DOWN | VK_HOME | VK_END | VK_PRIOR | VK_NEXT => {
                self.navigate_rows_by_key(vk, shift);
                true
            }
            _ => false,
        }
    }

    fn navigate_rows_by_key(&mut self, vk: VIRTUAL_KEY, shift: bool) {
        if matches!(
            self.state.active().mode,
            TabMode::Duplicates | TabMode::ThisPc
        ) {
            return;
        }
        let len = self.state.active().visible_entries().len();
        if len == 0 {
            return;
        }
        let viewport_h = self
            .layout
            .as_ref()
            .map_or(400.0, |l| l.table_body.h.max(60.0));
        let page_rows = (viewport_h / ROW_H).floor().max(1.0) as usize;
        let cur = self
            .state
            .active()
            .focus_idx
            .filter(|&i| i < len)
            .or_else(|| self.state.active().selected.iter().next().copied())
            .unwrap_or(0);
        let next = match vk {
            VK_UP => cur.saturating_sub(1),
            VK_DOWN => (cur + 1).min(len - 1),
            VK_HOME => 0,
            VK_END => len - 1,
            VK_PRIOR => cur.saturating_sub(page_rows),
            VK_NEXT => (cur + page_rows).min(len - 1),
            _ => cur,
        };
        let tab = self.state.active_mut();
        if shift {
            tab.range_select(next);
        } else {
            tab.select_single(next);
        }
        tab.ensure_row_visible(next, viewport_h, ROW_H);
        self.repaint();
    }

    fn handle_char(&mut self, unit: u16) {
        let Some(ch) = decode_utf16_unit(unit, &mut self.pending_high_surrogate) else {
            return;
        };
        if ch.is_control() {
            return;
        }
        if self.state.input_mode == InlineInputMode::None {
            if ch == ' ' || key_held(VK_CONTROL) || key_held(VK_MENU) {
                return;
            }
            if !matches!(
                self.state.active().mode,
                TabMode::Browse | TabMode::SearchResults | TabMode::Recent
            ) {
                return;
            }
            let viewport_h = self
                .layout
                .as_ref()
                .map_or(400.0, |l| l.table_body.h.max(60.0));
            let current_sel = self.state.active().selected.iter().next().copied();
            let hit = {
                let entries = self.state.tabs[self.state.active_tab].visible_entries();
                self.state
                    .typeahead
                    .push_char(ch, Instant::now(), entries, current_sel)
            };
            if let Some(idx) = hit {
                let tab = self.state.active_mut();
                tab.select_single(idx);
                tab.ensure_row_visible(idx, viewport_h, ROW_H);
                self.repaint();
            }
            return;
        }
        let mut buf = [0u8; 4];
        let s = ch.encode_utf8(&mut buf);
        self.state.text_box.insert(s);
        if self.state.input_mode == InlineInputMode::SearchBar {
            self.schedule_search_debounce();
        } else {
            self.repaint();
        }
    }

    fn resolve_drop_target(
        &mut self,
        client_x_px: i32,
        client_y_px: i32,
        key_state: u32,
        src_paths: &[PathBuf],
    ) -> Option<DropHighlight> {
        if src_paths.is_empty() {
            return None;
        }
        self.update_layout();
        let layout = self.layout.clone()?;
        let scale = self.dpi.max(96) as f32 / 96.0;
        let x = client_x_px as f32 / scale;
        let y = client_y_px as f32 / scale;
        let hit = render::hit_test(&layout, &self.state, x, y);
        let tab = self.state.active();

        let (zone, dest_dir) = match hit {
            HitId::FileRow(idx) if tab.mode != TabMode::Duplicates => {
                {
                    let item = tab.visible_entries().get(idx)?;
                    if item.is_dir {
                        (DropTargetZone::FileRow(idx), item.path.clone())
                    } else if tab.mode == TabMode::Browse {
                        (DropTargetZone::ActiveFolder, tab.cwd.clone())
                    } else {
                        return None;
                    }
                }
            }
            HitId::SidebarItem(idx) => {
                let qa = self.state.quick_access.get(idx)?;
                (DropTargetZone::SidebarItem(idx), qa.path.clone())
            }
            HitId::ThisPcCard(idx) => {
                let qa = self.state.quick_access.get(idx)?;
                (DropTargetZone::ThisPcCard(idx), qa.path.clone())
            }
            HitId::Breadcrumb(seg_idx) => {
                if matches!(tab.mode, TabMode::ThisPc | TabMode::Recent) {
                    return None;
                }
                let seg = state::breadcrumbs(&tab.cwd).get(seg_idx)?.clone();
                (DropTargetZone::Breadcrumb(seg_idx), seg.path)
            }
            HitId::FileTableEmpty => {
                if tab.mode == TabMode::Browse {
                    (DropTargetZone::ActiveFolder, tab.cwd.clone())
                } else {
                    return None;
                }
            }
            _ => {
                if tab.mode == TabMode::Browse && layout.main_area.contains(x, y) {
                    (DropTargetZone::ActiveFolder, tab.cwd.clone())
                } else {
                    return None;
                }
            }
        };

        if !dest_dir.is_dir() {
            return None;
        }
        let effect = dnd::resolve_drag_effect(key_state, src_paths, &dest_dir);
        if effect == 0 {
            return None;
        }
        Some(DropHighlight {
            zone,
            dest_dir,
            effect,
        })
    }

    fn paint(&mut self, supplied: Option<HDC>) {
        let mut ps = PAINTSTRUCT::default();
        let dc = match supplied {
            Some(dc) => dc,
            None => unsafe { BeginPaint(self.hwnd, &mut ps) },
        };

        let mut bounds = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut bounds);
        }
        let scale = self.dpi.max(96) as f32 / 96.0;
        self.state.width = ((bounds.right - bounds.left) as f32 / scale).max(640.0);
        self.state.height = ((bounds.bottom - bounds.top) as f32 / scale).max(420.0);
        self.update_layout();

        let began = if supplied.is_none() {
            self.canvas.begin_window(self.hwnd, bounds, self.dpi)
                || self.canvas.begin(dc, bounds, self.dpi)
        } else {
            self.canvas.begin(dc, bounds, self.dpi)
        };
        if began {
            if let Some(layout) = &self.layout {
                render::draw(&mut self.canvas, &self.state, layout, &mut self.shell_icons);
            }
            let _ = self.canvas.end();
        }

        if supplied.is_none() {
            unsafe {
                let _ = EndPaint(self.hwnd, &ps);
            }
        }
    }

    fn handle_message(&mut self, hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        match msg {
            ops::WM_APP_WORKER => {
                self.handle_worker_messages();
                LRESULT(0)
            }
            watcher::WM_APP_DIR_CHANGED => {
                let tab_id = w.0 as u64;
                if self.watcher.as_ref().is_some_and(|w| w.ended()) {
                    self.sync_watcher();
                }
                let mut reload: Option<PathBuf> = None;
                if let Some(tab) = self.state.tabs.iter_mut().find(|t| t.id == tab_id) {
                    if tab.mode == TabMode::Browse {
                        if matches!(self.state.input_mode, InlineInputMode::Rename { .. }) {
                            tab.pending_watch_refresh = true;
                        } else if tab.loading {
                            // What is being read may be older than this change.
                            tab.pending_watch_refresh = true;
                        } else {
                            tab.loading = true;
                            reload = Some(tab.cwd.clone());
                        }
                    }
                }
                if let Some(dir) = reload {
                    ops::request_read_dir(
                        self.hwnd_raw(),
                        self.tx.clone(),
                        tab_id,
                        dir,
                        None,
                        self.state.show_hidden,
                        true,
                    );
                }
                LRESULT(0)
            }
            dnd::WM_APP_DND_OVER => {
                if l.0 == 0 {
                    return LRESULT(0);
                }
                let q = unsafe { &*(l.0 as *const dnd::DndOverQuery<'_>) };
                let next =
                    self.resolve_drop_target(q.client_x_px, q.client_y_px, q.key_state, q.src_paths);
                let eff = next.as_ref().map_or(0, |h| h.effect);
                if self.state.drop_highlight != next {
                    self.state.drop_highlight = next;
                    self.repaint();
                }
                LRESULT(eff as isize)
            }
            dnd::WM_APP_DND_LEAVE => {
                if self.state.drop_highlight.take().is_some() {
                    self.repaint();
                }
                LRESULT(0)
            }
            dnd::WM_APP_DND_DROP => {
                if l.0 == 0 {
                    return LRESULT(0);
                }
                let p = unsafe { &*(l.0 as *const dnd::DndDropPayload<'_>) };
                let resolved =
                    self.resolve_drop_target(p.client_x_px, p.client_y_px, p.key_state, p.src_paths);
                self.state.drop_highlight = None;
                self.repaint();
                if let Some(hl) = resolved {
                    let is_cut = (hl.effect & 2) != 0;
                    let started = self.start_paste(p.src_paths.to_vec(), hl.dest_dir, is_cut);
                    return LRESULT(dnd::reply_to_source(started, hl.effect) as isize);
                }
                LRESULT(0)
            }
            WM_DROPFILES => {
                let hdrop = HDROP(w.0 as *mut core::ffi::c_void);
                let paths = dnd::extract_hdrop_paths(hdrop);
                unsafe {
                    DragFinish(hdrop);
                }
                if self.state.active().mode == TabMode::Browse && !paths.is_empty() {
                    let dest_dir = self.state.active().cwd.clone();
                    self.start_paste(paths, dest_dir, false);
                }
                LRESULT(0)
            }
            WM_GETMINMAXINFO => {
                let info = unsafe { &mut *(l.0 as *mut MINMAXINFO) };
                let scale = self.dpi.max(96) as f32 / 96.0;
                let mut bounds = RECT {
                    left: 0,
                    top: 0,
                    right: (760.0 * scale) as i32,
                    bottom: (500.0 * scale) as i32,
                };
                let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32;
                let _ = unsafe {
                    AdjustWindowRectExForDpi(
                        &mut bounds,
                        WINDOW_STYLE(style),
                        false,
                        WINDOW_EX_STYLE(0),
                        self.dpi.max(96),
                    )
                };
                info.ptMinTrackSize.x = (bounds.right - bounds.left).max(760);
                info.ptMinTrackSize.y = (bounds.bottom - bounds.top).max(500);
                LRESULT(0)
            }
            WM_SIZE => {
                if w.0 as u32 != SIZE_MINIMIZED {
                    self.dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
                    self.repaint();
                }
                LRESULT(0)
            }
            WM_DPICHANGED => {
                self.dpi = ((w.0 as u32) >> 16) & 0xFFFF;
                let rect = unsafe { &*(l.0 as *const RECT) };
                unsafe {
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        rect.left,
                        rect.top,
                        rect.right - rect.left,
                        rect.bottom - rect.top,
                        SWP_NOZORDER,
                    );
                }
                self.repaint();
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                self.paint(None);
                LRESULT(0)
            }
            WM_PRINTCLIENT => {
                self.paint(Some(HDC(w.0 as *mut core::ffi::c_void)));
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let scale = self.dpi.max(96) as f32 / 96.0;
                let x = lo_word(l) as f32 / scale;
                let y = hi_word(l) as f32 / scale;
                if self.dragging_scroll {
                    if let Some(layout) = &self.layout {
                        let (track_h, total_h) = if self.state.active().mode == TabMode::Duplicates {
                            (layout.dup_list.h, layout.total_content_h)
                        } else {
                            (layout.table_body.h, layout.total_content_h)
                        };
                        if track_h > 10.0 && total_h > track_h {
                            let dy = y - self.drag_start_y;
                            let ratio = total_h / track_h;
                            let next = (self.drag_start_scroll + dy * ratio)
                                .clamp(0.0, (total_h - track_h).max(0.0));
                            if self.state.active().mode == TabMode::Duplicates {
                                self.state.dup.scroll_y = next;
                            } else {
                                self.state.active_mut().scroll_y = next;
                            }
                            self.repaint();
                        }
                    }
                    return LRESULT(0);
                }
                if let Some(mut m) = self.state.marquee {
                    if let Some(layout) = &self.layout {
                        let tb = layout.table_body;
                        m.current_x = x.clamp(tb.x, tb.right());
                        m.current_y = y.clamp(tb.y, tb.bottom());
                        self.state.marquee = Some(m);
                        let mr = m.rect();
                        let tab = self.state.active_mut();
                        let scroll = tab.scroll_y;
                        let count = tab.visible_entries().len();
                        tab.selected.clear();
                        for idx in 0..count {
                            let ry = tb.y + idx as f32 * ROW_H - scroll;
                            let rr = smooth_core::rect(tb.x + 4.0, ry, tb.w - 8.0, ROW_H - 1.0);
                            if mr.x < rr.right()
                                && mr.right() > rr.x
                                && mr.y < rr.bottom()
                                && mr.bottom() > rr.y
                            {
                                tab.selected.insert(idx);
                            }
                        }
                        tab.anchor = tab.selected.iter().next().copied();
                        self.repaint();
                    }
                    return LRESULT(0);
                }
                if !self.state.in_drag_drop
                    && self.state.input_mode == InlineInputMode::None
                    && (w.0 & 1) != 0
                {
                    if let Some((sx, sy, _)) = &self.pending_drag_start {
                        if (x - sx).hypot(y - sy) >= 5.0 {
                            self.pending_row_click = None;
                            if let Some((_, _, paths)) = self.pending_drag_start.take() {
                                if !paths.is_empty() {
                                    self.state.in_drag_drop = true;
                                    self.pending_do_drag_drop = Some(paths);
                                    return LRESULT(0);
                                }
                            }
                        }
                    }
                }
                if let Some(layout) = &self.layout {
                    let hit = render::hit_test(layout, &self.state, x, y);
                    if hit != self.state.hover {
                        self.state.hover = hit;
                        self.repaint();
                    }
                }
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                unsafe {
                    let _ = TrackMouseEvent(&mut tme);
                }
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                if self.state.hover != HitId::None {
                    self.state.hover = HitId::None;
                    self.repaint();
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                unsafe {
                    let _ = SetFocus(Some(hwnd));
                }
                let scale = self.dpi.max(96) as f32 / 96.0;
                self.handle_click(lo_word(l) as f32 / scale, hi_word(l) as f32 / scale, false);
                LRESULT(0)
            }
            WM_LBUTTONDBLCLK => {
                let scale = self.dpi.max(96) as f32 / 96.0;
                self.handle_click(lo_word(l) as f32 / scale, hi_word(l) as f32 / scale, true);
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                self.pending_drag_start = None;
                if let Some(idx) = self.pending_row_click.take() {
                    self.state.active_mut().select_single(idx);
                    self.repaint();
                }
                let had_marquee = self.state.marquee.take().is_some();
                if self.dragging_scroll || had_marquee {
                    self.dragging_scroll = false;
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    self.repaint();
                }
                LRESULT(0)
            }
            WM_MBUTTONUP => {
                let scale = self.dpi.max(96) as f32 / 96.0;
                self.handle_middle_click(lo_word(l) as f32 / scale, hi_word(l) as f32 / scale);
                LRESULT(0)
            }
            WM_XBUTTONUP => {
                let xbutton = ((w.0 >> 16) & 0xFFFF) as u16;
                if xbutton == XBUTTON1 {
                    if self.state.active_mut().go_back().is_some() {
                        self.state.typeahead.clear();
                        self.refresh_active_dir(None, false);
                    }
                    return LRESULT(1);
                } else if xbutton == XBUTTON2 {
                    if self.state.active_mut().go_forward().is_some() {
                        self.state.typeahead.clear();
                        self.refresh_active_dir(None, false);
                    }
                    return LRESULT(1);
                }
                LRESULT(0)
            }
            WM_APPCOMMAND => {
                let cmd = ((l.0 as usize >> 16) as u16) & !(FAPPCOMMAND_MASK as u16);
                if cmd == APPCOMMAND_BROWSER_BACKWARD {
                    if self.state.active_mut().go_back().is_some() {
                        self.state.typeahead.clear();
                        self.refresh_active_dir(None, false);
                    }
                    return LRESULT(1);
                } else if cmd == APPCOMMAND_BROWSER_FORWARD {
                    if self.state.active_mut().go_forward().is_some() {
                        self.state.typeahead.clear();
                        self.refresh_active_dir(None, false);
                    }
                    return LRESULT(1);
                }
                unsafe { DefWindowProcW(hwnd, msg, w, l) }
            }
            WM_RBUTTONUP => {
                let scale = self.dpi.max(96) as f32 / 96.0;
                self.handle_right_click(lo_word(l) as f32 / scale, hi_word(l) as f32 / scale);
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let delta = ((w.0 >> 16) as u16 as i16) as i32;
                let mut pt = windows::Win32::Foundation::POINT {
                    x: lo_word(l),
                    y: hi_word(l),
                };
                unsafe {
                    let _ = ScreenToClient(hwnd, &mut pt);
                }
                let scale = self.dpi.max(96) as f32 / 96.0;
                self.handle_wheel(delta, pt.x as f32 / scale);
                LRESULT(0)
            }
            WM_TIMER => {
                if w.0 == TIMER_SEARCH_DEBOUNCE {
                    unsafe {
                        let _ = KillTimer(Some(hwnd), TIMER_SEARCH_DEBOUNCE);
                    }
                    self.trigger_search();
                    LRESULT(0)
                } else {
                    unsafe { DefWindowProcW(hwnd, msg, w, l) }
                }
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let vk = VIRTUAL_KEY(w.0 as u16);
                if self.handle_keydown(vk) {
                    LRESULT(0)
                } else {
                    unsafe { DefWindowProcW(hwnd, msg, w, l) }
                }
            }
            WM_CHAR => {
                self.handle_char(w.0 as u16);
                LRESULT(0)
            }
            WM_COPYDATA => {
                if l.0 != 0 {
                    let cds = unsafe { &*(l.0 as *const COPYDATASTRUCT) };
                    if cds.dwData == COPYDATA_MAGIC
                        && !cds.lpData.is_null()
                        && (cds.cbData as usize) <= COPYDATA_MAX_BYTES
                    {
                        let bytes = unsafe {
                            std::slice::from_raw_parts(
                                cds.lpData as *const u8,
                                cds.cbData as usize,
                            )
                        };
                        if let Ok(payload) = std::str::from_utf8(bytes) {
                            self.handle_external_command(payload);
                        }
                        return LRESULT(1);
                    }
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                self.dup_cancel.store(true, Ordering::Relaxed);
                self.op_cancel.store(true, Ordering::Relaxed);
                self.watcher = None;
                if self.drop_registered {
                    dnd::revoke_drop_target(hwnd);
                    self.drop_registered = false;
                }
                self.canvas.release_all();
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                self.dup_cancel.store(true, Ordering::Relaxed);
                self.op_cancel.store(true, Ordering::Relaxed);
                self.watcher = None;
                if self.drop_registered {
                    dnd::revoke_drop_target(hwnd);
                    self.drop_registered = false;
                }
                self.canvas.release_all();
                unsafe {
                    PostQuitMessage(0);
                }
                LRESULT(0)
            }
            WM_NCDESTROY => {
                unsafe {
                    PostQuitMessage(0);
                }
                unsafe { DefWindowProcW(hwnd, msg, w, l) }
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
        }
    }
    fn handle_external_command(&mut self, payload: &str) {
        if let Some(action) = decode_single_instance_payload(payload) {
            match action {
                SingleInstanceCmd::Focus => {}
                SingleInstanceCmd::OpenDir(dir) => {
                    if dir.is_dir() {
                        self.state.new_tab(dir);
                        self.refresh_active_dir(None, false);
                    }
                }
                SingleInstanceCmd::RevealFile(file) => {
                    let dir = parent_dir(&file)
                        .filter(|p| p.is_dir())
                        .unwrap_or_else(default_home_dir);
                    self.state.new_tab(dir);
                    self.state.active_mut().pending_reveal = Some(file);
                    self.refresh_active_dir(None, false);
                }
                SingleInstanceCmd::OpenDuplicates(dir) => {
                    let root = if dir.is_dir() { dir } else { default_home_dir() };
                    self.state.new_tab(root.clone());
                    self.state.active_mut().mode = TabMode::Duplicates;
                    self.state.active_mut().title = "Duplicates".into();
                    self.state.dup.root = root;
                    self.sync_watcher();
                    self.start_duplicate_scan();
                }
            }
        }
        unsafe {
            if IsIconic(self.hwnd).as_bool() {
                let _ = ShowWindow(self.hwnd, SW_RESTORE);
            } else {
                let _ = ShowWindow(self.hwnd, SW_SHOW);
            }
            let _ = SetForegroundWindow(self.hwnd);
        }
        self.repaint();
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum SingleInstanceCmd {
    Focus,
    OpenDir(PathBuf),
    RevealFile(PathBuf),
    OpenDuplicates(PathBuf),
}

fn encode_single_instance_payload(cli: &CliAction, start_this_pc: bool) -> String {
    if start_this_pc {
        return "focus".into();
    }
    match cli {
        CliAction::OpenDir(p) => format!("dir:{}", p.to_string_lossy()),
        CliAction::RevealFile(p) => format!("reveal:{}", p.to_string_lossy()),
        CliAction::OpenDuplicates(p) => format!("dups:{}", p.to_string_lossy()),
    }
}

fn decode_single_instance_payload(raw: &str) -> Option<SingleInstanceCmd> {
    if raw == "focus" {
        return Some(SingleInstanceCmd::Focus);
    }
    if let Some(p) = raw.strip_prefix("dir:").filter(|s| !s.is_empty()) {
        return Some(SingleInstanceCmd::OpenDir(PathBuf::from(p)));
    }
    if let Some(p) = raw.strip_prefix("reveal:").filter(|s| !s.is_empty()) {
        return Some(SingleInstanceCmd::RevealFile(PathBuf::from(p)));
    }
    if let Some(p) = raw.strip_prefix("dups:").filter(|s| !s.is_empty()) {
        return Some(SingleInstanceCmd::OpenDuplicates(PathBuf::from(p)));
    }
    None
}

fn strip_new_window_flag(args: &[String]) -> (bool, Vec<String>) {
    let new_window = args
        .iter()
        .skip(1)
        .any(|a| a.eq_ignore_ascii_case("--new-window"));
    let filtered = args
        .iter()
        .enumerate()
        .filter(|(i, a)| *i == 0 || !a.eq_ignore_ascii_case("--new-window"))
        .map(|(_, a)| a.clone())
        .collect();
    (new_window, filtered)
}

fn try_handoff_existing_window(cli: &CliAction, start_this_pc: bool) -> bool {
    let class_name = to_wide("VesperaFilesWindow");
    let Ok(existing) = (unsafe { FindWindowW(PCWSTR(class_name.as_ptr()), None) }) else {
        return false;
    };
    if existing.0.is_null() {
        return false;
    }
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(existing, Some(&mut pid));
        if pid != 0 {
            let _ = AllowSetForegroundWindow(pid);
        }
        if IsIconic(existing).as_bool() {
            let _ = ShowWindow(existing, SW_RESTORE);
        } else {
            let _ = ShowWindow(existing, SW_SHOW);
        }
        let _ = SetForegroundWindow(existing);
    }
    let payload = encode_single_instance_payload(cli, start_this_pc);
    let cds = COPYDATASTRUCT {
        dwData: COPYDATA_MAGIC,
        cbData: payload.len() as u32,
        lpData: payload.as_ptr() as *mut core::ffi::c_void,
    };
    unsafe {
        let mut res = 0usize;
        let _ = windows::Win32::UI::WindowsAndMessaging::SendMessageTimeoutW(
            existing,
            WM_COPYDATA,
            WPARAM(0),
            LPARAM(&cds as *const COPYDATASTRUCT as isize),
            windows::Win32::UI::WindowsAndMessaging::SMTO_ABORTIFHUNG,
            2000,
            Some(&mut res),
        );
    }
    true
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        return unsafe { DefWindowProcW(hwnd, msg, w, l) };
    }
    let ptr = APP_PTR.load(Ordering::Acquire);
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, w, l) };
    }
    if IN_MSG.with(|c| c.get()) {
        if matches!(msg, WM_CLOSE | WM_DESTROY | WM_NCDESTROY) {
            unsafe {
                PostQuitMessage(0);
            }
        }
        return unsafe { DefWindowProcW(hwnd, msg, w, l) };
    }
    let (res, pending_drag) = {
        IN_MSG.with(|c| c.set(true));
        let app = unsafe { &mut *ptr };
        let res = app.handle_message(hwnd, msg, w, l);
        let drag = app.pending_do_drag_drop.take();
        IN_MSG.with(|c| c.set(false));
        (res, drag)
    };
    if let Some(paths) = pending_drag {
        let _effect = dnd::run_do_drag_drop(&paths);
        let ptr_after = APP_PTR.load(Ordering::Acquire);
        if !ptr_after.is_null() && !IN_MSG.with(|c| c.get()) {
            IN_MSG.with(|c| c.set(true));
            let app = unsafe { &mut *ptr_after };
            if unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(app.hwnd)).as_bool() } {
            app.finish_drag_drop();
        }
            IN_MSG.with(|c| c.set(false));
        }
    }
    res
}

pub fn run_files(args: Vec<String>) -> i32 {
    let (new_window, filtered_args) = strip_new_window_flag(&args);
    let start_this_pc = filtered_args.len() <= 1;
    let cli = parse_cli_args(&filtered_args);

    if !new_window && try_handoff_existing_window(&cli, start_this_pc) {
        return 0;
    }

    unsafe {
        let _ = SetCurrentProcessExplicitAppUserModelID(windows::core::w!("Vespera.Files"));
    }

    let _ole = dnd::OleGuard::init();

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let Ok(module) = (unsafe { GetModuleHandleW(None) }) else {
        return 1;
    };
    let instance = HINSTANCE(module.0);
    let (big_icon, small_icon) = load_app_icons(instance);

    let class_name = to_wide("VesperaFilesWindow");
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: CS_DBLCLKS,
        lpfnWndProc: Some(window_proc),
        hInstance: instance,
        hIcon: big_icon,
        hIconSm: small_icon,
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(),
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..Default::default()
    };
    if unsafe { RegisterClassExW(&wc) } == 0 {
        return 1;
    }

    let mut app = Box::new(App::new(cli.clone(), start_this_pc));
    APP_PTR.store(&mut *app as *mut App, Ordering::Release);

    let title = to_wide("Vespera Files");
    let Ok(hwnd) = (unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1180,
            760,
            None,
            None,
            Some(instance),
            None,
        )
    }) else {
        APP_PTR.store(std::ptr::null_mut(), Ordering::Release);
        return 1;
    };

    app.hwnd = hwnd;
    app.dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    if !big_icon.0.is_null() {
        unsafe {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(ICON_BIG as usize)),
                Some(LPARAM(big_icon.0 as isize)),
            );
        }
    }
    if !small_icon.0.is_null() {
        unsafe {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(ICON_SMALL as usize)),
                Some(LPARAM(small_icon.0 as isize)),
            );
        }
    }
    apply_dark_dwm(hwnd);
    if dnd::register_drop_target(hwnd) {
        app.drop_registered = true;
    } else {
        unsafe {
            DragAcceptFiles(hwnd, true);
        }
    }

    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetFocus(Some(hwnd));
    }

    match cli {
        CliAction::OpenDuplicates(_) => app.start_duplicate_scan(),
        CliAction::OpenDir(_) if start_this_pc => app.repaint(),
        CliAction::OpenDir(_) | CliAction::RevealFile(_) => app.refresh_active_dir(None, false),
    }

    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    APP_PTR.store(std::ptr::null_mut(), Ordering::Release);
    0
}

#[cfg(test)]
mod single_instance_tests {
    use super::{
        decode_single_instance_payload, encode_single_instance_payload, strip_new_window_flag,
        SingleInstanceCmd,
    };
    use crate::state::CliAction;
    use std::path::PathBuf;

    #[test]
    fn single_instance_payload_round_trips_all_actions() {
        let p = encode_single_instance_payload(&CliAction::OpenDir(PathBuf::from(r"D:\Work")), true);
        assert_eq!(decode_single_instance_payload(&p), Some(SingleInstanceCmd::Focus));

        let p = encode_single_instance_payload(&CliAction::OpenDir(PathBuf::from(r"D:\Work")), false);
        assert_eq!(
            decode_single_instance_payload(&p),
            Some(SingleInstanceCmd::OpenDir(PathBuf::from(r"D:\Work")))
        );

        let p = encode_single_instance_payload(
            &CliAction::RevealFile(PathBuf::from(r"D:\Work\demo.txt")),
            false,
        );
        assert_eq!(
            decode_single_instance_payload(&p),
            Some(SingleInstanceCmd::RevealFile(PathBuf::from(r"D:\Work\demo.txt")))
        );

        let p = encode_single_instance_payload(
            &CliAction::OpenDuplicates(PathBuf::from(r"D:\Downloads")),
            false,
        );
        assert_eq!(
            decode_single_instance_payload(&p),
            Some(SingleInstanceCmd::OpenDuplicates(PathBuf::from(r"D:\Downloads")))
        );

        assert_eq!(decode_single_instance_payload("dir:"), None);
        assert_eq!(decode_single_instance_payload("unknown:foo"), None);
    }

    #[test]
    fn strip_new_window_flag_preserves_exe_and_path_args() {
        let args = vec![
            "Vespera.exe".into(),
            "--new-window".into(),
            r"D:\Downloads".into(),
        ];
        let (nw, rest) = strip_new_window_flag(&args);
        assert!(nw);
        assert_eq!(rest, vec!["Vespera.exe".to_string(), r"D:\Downloads".to_string()]);

        let plain = vec!["Vespera.exe".into()];
        let (nw2, rest2) = strip_new_window_flag(&plain);
        assert!(!nw2);
        assert_eq!(rest2, plain);
    }
}
