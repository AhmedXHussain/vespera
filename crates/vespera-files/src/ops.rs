use crate::state::{
    file_kind_label, format_bytes, format_local_timestamp, normalize_display_path, path_cmp_key,
    EntryItem, FileOpKind, FileSettings, NtfsAlgo, PreviewBitmap, QuickAccessItem,
};
use smooth_platform::archive::{compress_to_zip, extract_zip};
use smooth_platform::disk_tools::{find_duplicates, largest_folders, search_files_fast, DuplicateGroup};
use smooth_platform::{image as plat_image, stats, util};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::os::windows::fs::MetadataExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};
use windows::core::{w, Interface, HSTRING, PCWSTR};
use windows::Win32::Foundation::{
    GetLastError, GlobalFree, ERROR_SUCCESS, HANDLE, HGLOBAL, HWND, LPARAM, MAX_PATH, WPARAM,
};
use windows::Win32::Storage::FileSystem::{
    CopyFileExW, GetCompressedFileSizeW, COPYFILE_FLAGS, COPYPROGRESSROUTINE_PROGRESS,
    FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_SYSTEM, INVALID_FILE_SIZE,
    LPPROGRESS_ROUTINE_CALLBACK_REASON, PROGRESS_CANCEL, PROGRESS_CONTINUE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, IDataObject, IPersistFile,
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, STGM_READ,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows::Win32::System::Ole::CF_HDROP;
use windows::Win32::UI::Shell::{
    Common::ITEMIDLIST, BHID_DataObject, DragQueryFileW, FOLDERID_Desktop, FOLDERID_Documents,
    FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures, FOLDERID_RoamingAppData,
    FOLDERID_Videos, ILCreateFromPathW, ILFree, IShellItemArray, IShellLinkW, KF_FLAG_DEFAULT,
    SHCreateShellItemArrayFromIDLists, SHGetKnownFolderPath, SHMultiFileProperties, ShellExecuteExW,
    ShellLink, HDROP, SEE_MASK_INVOKEIDLIST, SEE_MASK_UNICODE, SHELLEXECUTEINFOW, SLGP_RAWPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, SW_SHOW, WM_APP};

pub const WM_APP_WORKER: u32 = WM_APP + 10;
const LARGE_FILE_THRESHOLD: u64 = 4 * 1024 * 1024;
const STREAM_BUF_SIZE: usize = 1024 * 1024;
const CREATE_NO_WINDOW_FLAG: u32 = 0x0800_0000;
const PROGRESS_EMIT_INTERVAL_MS: u64 = 50;
const RECENT_MAX_ENTRIES: usize = 150;
const RECENT_SCAN_LIMIT: usize = 450;

#[derive(Clone)]
pub struct OpTarget {
    pub hwnd_raw: isize,
    pub tx: Sender<WorkerMsg>,
    pub op_id: u64,
    pub tab_id: u64,
    pub cancel: Arc<AtomicBool>,
}

#[derive(Debug)]
pub enum WorkerMsg {
    DirLoaded {
        tab_id: u64,
        path: PathBuf,
        entries: Vec<EntryItem>,
        reveal: Option<PathBuf>,
        preserve_selection: bool,
        error: Option<String>,
    },
    RecentLoaded {
        tab_id: u64,
        entries: Vec<EntryItem>,
    },
    FolderSizes {
        tab_id: u64,
        path: PathBuf,
        sizes: HashMap<PathBuf, u64>,
    },
    SearchDone {
        tab_id: u64,
        search_gen: u64,
        query: String,
        results: Vec<EntryItem>,
    },
    DuplicatesDone {
        scan_id: u64,
        root: PathBuf,
        groups: Vec<DuplicateGroup>,
    },
    PreviewLoaded {
        path: PathBuf,
        bitmap: Option<PreviewBitmap>,
        meta: String,
    },
    Recycled {
        tab_id: u64,
        paths: Vec<PathBuf>,
        from_dup: bool,
        ok: bool,
        refresh_dir: Option<PathBuf>,
    },
    OpProgress {
        op_id: u64,
        op_kind: FileOpKind,
        current_file: String,
        files_done: usize,
        files_total: usize,
        bytes_done: u64,
        bytes_total: u64,
        throughput_bps: u64,
    },
    OpDone {
        op_id: u64,
        tab_id: u64,
        refresh_dir: PathBuf,
        old_path: Option<PathBuf>,
        reveal_path: Option<PathBuf>,
        deleted_paths: Vec<PathBuf>,
        message: String,
        error: Option<String>,
    },
}

fn post_worker_wakeup(hwnd_raw: isize) {
    if hwnd_raw != 0 {
        unsafe {
            let _ = PostMessageW(
                Some(HWND(hwnd_raw as *mut core::ffi::c_void)),
                WM_APP_WORKER,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

fn spawn_worker<F>(name: &str, hwnd_raw: isize, tx: Sender<WorkerMsg>, f: F)
where
    F: FnOnce() -> WorkerMsg + Send + 'static,
{
    let res = std::thread::Builder::new()
        .name(name.into())
        .stack_size(1024 * 1024)
        .spawn(move || {
            struct ComThreadGuard(bool);
            impl Drop for ComThreadGuard {
                fn drop(&mut self) {
                    if self.0 {
                        unsafe {
                            CoUninitialize();
                        }
                    }
                }
            }
            let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
            let _com = ComThreadGuard(com_ok);
            if let Ok(msg) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
                let _ = tx.send(msg);
                post_worker_wakeup(hwnd_raw);
            }
        });
    if let Err(e) = res {
        eprintln!("spawn_worker({name}) failed: {e}");
    }
}

struct OpDoneGuard {
    op_id: u64,
    tab_id: u64,
    hwnd_raw: isize,
    tx: Sender<WorkerMsg>,
    refresh_dir: PathBuf,
    completed: bool,
}

impl OpDoneGuard {
    fn new(target: &OpTarget, refresh_dir: PathBuf) -> Self {
        Self {
            op_id: target.op_id,
            tab_id: target.tab_id,
            hwnd_raw: target.hwnd_raw,
            tx: target.tx.clone(),
            refresh_dir,
            completed: false,
        }
    }

    fn disarm(&mut self) {
        self.completed = true;
    }
}

impl Drop for OpDoneGuard {
    fn drop(&mut self) {
        if !self.completed {
            let _ = self.tx.send(WorkerMsg::OpDone {
                op_id: self.op_id,
                tab_id: self.tab_id,
                refresh_dir: self.refresh_dir.clone(),
                old_path: None,
                reveal_path: None,
                deleted_paths: Vec::new(),
                message: String::new(),
                error: Some("Operation aborted due to an unexpected error.".into()),
            });
            post_worker_wakeup(self.hwnd_raw);
        }
    }
}

pub fn request_read_dir(
    hwnd_raw: isize,
    tx: Sender<WorkerMsg>,
    tab_id: u64,
    path: PathBuf,
    reveal: Option<PathBuf>,
    show_hidden: bool,
    preserve_selection: bool,
) {
    spawn_worker("vf-readdir", hwnd_raw, tx, move || {
        match read_directory(&path, show_hidden) {
            Ok(entries) => WorkerMsg::DirLoaded {
                tab_id,
                path,
                entries,
                reveal,
                preserve_selection,
                error: None,
            },
            Err(e) => WorkerMsg::DirLoaded {
                tab_id,
                path,
                entries: Vec::new(),
                reveal,
                preserve_selection,
                error: Some(e),
            },
        }
    });
}

pub fn request_recent(hwnd_raw: isize, tx: Sender<WorkerMsg>, tab_id: u64) {
    spawn_worker("vf-recent", hwnd_raw, tx, move || {
        let entries = load_recent_entries();
        WorkerMsg::RecentLoaded { tab_id, entries }
    });
}

pub fn request_folder_sizes(
    hwnd_raw: isize,
    tx: Sender<WorkerMsg>,
    tab_id: u64,
    path: PathBuf,
) {
    spawn_worker("vf-foldersize", hwnd_raw, tx, move || {
        let found = largest_folders(&path, 500, Duration::from_secs(4));
        let mut sizes = HashMap::with_capacity(found.len());
        for f in found {
            sizes.insert(f.path, f.bytes);
        }
        WorkerMsg::FolderSizes {
            tab_id,
            path,
            sizes,
        }
    });
}

pub fn request_search(
    hwnd_raw: isize,
    tx: Sender<WorkerMsg>,
    tab_id: u64,
    search_gen: u64,
    root: PathBuf,
    query: String,
) {
    spawn_worker("vf-search", hwnd_raw, tx, move || {
        let hits = search_files_fast(Some(&root), &query, 300);
        let results = hits
            .into_iter()
            .map(|h| {
                let kind_label = file_kind_label(&h.name, h.is_dir);
                let local_mod = if h.modified > 0 {
                    util::to_local(h.modified as i64)
                } else {
                    0
                };
                EntryItem {
                    name: h.name,
                    path: h.path,
                    is_dir: h.is_dir,
                    size: h.size,
                    modified: local_mod,
                    kind_label,
                    folder_bytes: None,
                }
            })
            .collect();
        WorkerMsg::SearchDone {
            tab_id,
            search_gen,
            query,
            results,
        }
    });
}

pub fn request_duplicates(
    hwnd_raw: isize,
    tx: Sender<WorkerMsg>,
    scan_id: u64,
    root: PathBuf,
    min_size: u64,
    cancel: Arc<AtomicBool>,
) {
    spawn_worker("vf-dups", hwnd_raw, tx, move || {
        let groups = find_duplicates(&root, min_size, Some(&cancel));
        WorkerMsg::DuplicatesDone {
            scan_id,
            root,
            groups,
        }
    });
}

pub fn request_preview(hwnd_raw: isize, tx: Sender<WorkerMsg>, path: PathBuf) {
    spawn_worker("vf-preview", hwnd_raw, tx, move || {
        let meta_info = match fs::metadata(&path) {
            Ok(m) => {
                let utc = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs() as i64);
                let local = if utc > 0 { util::to_local(utc) } else { 0 };
                format!(
                    "{} · Modified {}",
                    format_bytes(m.len()),
                    format_local_timestamp(local)
                )
            }
            Err(_) => "Unavailable".into(),
        };

        let is_img = is_image_extension(&path);
        let bitmap = if is_img {
            plat_image::load(&path.to_string_lossy(), 420)
                .ok()
                .map(|px| PreviewBitmap {
                    id: hash_path_u64(&path),
                    width: px.w,
                    height: px.h,
                    premultiplied: true,
                    pixels: px.bgra,
                })
        } else {
            None
        };

        WorkerMsg::PreviewLoaded {
            path,
            bitmap,
            meta: meta_info,
        }
    });
}

pub fn request_recycle(
    hwnd_raw: isize,
    tx: Sender<WorkerMsg>,
    tab_id: u64,
    paths: Vec<PathBuf>,
    from_dup: bool,
    refresh_dir: Option<PathBuf>,
) {
    spawn_worker("vf-recycle", hwnd_raw, tx, move || {
        let strs: Vec<String> = paths
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        let ok = util::recycle(&strs);
        WorkerMsg::Recycled {
            tab_id,
            paths,
            from_dup,
            ok,
            refresh_dir,
        }
    });
}

pub fn request_paste(target: OpTarget, dest_dir: PathBuf, sources: Vec<PathBuf>, is_cut: bool) {
    let hwnd_raw = target.hwnd_raw;
    let tx = target.tx.clone();
    let mut guard = OpDoneGuard::new(&target, dest_dir.clone());
    spawn_worker("vf-paste", hwnd_raw, tx, move || {
        let msg = match fast_paste_items(
            &sources,
            &dest_dir,
            is_cut,
            &target.cancel,
            target.op_id,
            target.hwnd_raw,
            Some(&target.tx),
        ) {
            Ok((count, last_dest)) => {
                let verb = if is_cut { "Moved" } else { "Copied" };
                WorkerMsg::OpDone {
                    op_id: target.op_id,
                    tab_id: target.tab_id,
                    refresh_dir: dest_dir,
                    old_path: None,
                    reveal_path: last_dest,
                    deleted_paths: Vec::new(),
                    message: format!("{verb} {count} item{}", if count == 1 { "" } else { "s" }),
                    error: None,
                }
            }
            Err(e) => WorkerMsg::OpDone {
                op_id: target.op_id,
                tab_id: target.tab_id,
                refresh_dir: dest_dir,
                old_path: None,
                reveal_path: None,
                deleted_paths: Vec::new(),
                message: String::new(),
                error: Some(e),
            },
        };
        guard.disarm();
        msg
    });
}

pub fn request_fast_delete(target: OpTarget, refresh_dir: PathBuf, paths: Vec<PathBuf>) {
    let hwnd_raw = target.hwnd_raw;
    let tx = target.tx.clone();
    let mut guard = OpDoneGuard::new(&target, refresh_dir.clone());
    spawn_worker("vf-fastdel", hwnd_raw, tx, move || {
        let msg = match fast_delete_items(
            &paths,
            &target.cancel,
            target.op_id,
            target.hwnd_raw,
            Some(&target.tx),
        ) {
            Ok(count) => WorkerMsg::OpDone {
                op_id: target.op_id,
                tab_id: target.tab_id,
                refresh_dir,
                old_path: None,
                reveal_path: None,
                deleted_paths: paths,
                message: format!(
                    "Permanently deleted {count} item{}",
                    if count == 1 { "" } else { "s" }
                ),
                error: None,
            },
            Err(e) => WorkerMsg::OpDone {
                op_id: target.op_id,
                tab_id: target.tab_id,
                refresh_dir,
                old_path: None,
                reveal_path: None,
                deleted_paths: Vec::new(),
                message: String::new(),
                error: Some(e),
            },
        };
        guard.disarm();
        msg
    });
}

pub fn request_compact(
    target: OpTarget,
    refresh_dir: PathBuf,
    targets: Vec<PathBuf>,
    algo: Option<NtfsAlgo>,
) {
    let hwnd_raw = target.hwnd_raw;
    let tx = target.tx.clone();
    let mut guard = OpDoneGuard::new(&target, refresh_dir.clone());
    spawn_worker("vf-compact", hwnd_raw, tx, move || {
        let msg = match run_compact_op(
            &targets,
            algo,
            &target.cancel,
            target.op_id,
            target.hwnd_raw,
            Some(&target.tx),
        ) {
            Ok((summary, reveal_path)) => WorkerMsg::OpDone {
                op_id: target.op_id,
                tab_id: target.tab_id,
                refresh_dir,
                old_path: None,
                reveal_path,
                deleted_paths: Vec::new(),
                message: summary,
                error: None,
            },
            Err(e) => WorkerMsg::OpDone {
                op_id: target.op_id,
                tab_id: target.tab_id,
                refresh_dir,
                old_path: None,
                reveal_path: None,
                deleted_paths: Vec::new(),
                message: String::new(),
                error: Some(e),
            },
        };
        guard.disarm();
        msg
    });
}

pub fn request_rename(
    hwnd_raw: isize,
    tx: Sender<WorkerMsg>,
    tab_id: u64,
    old_path: PathBuf,
    new_name: String,
    refresh_dir: PathBuf,
) {
    spawn_worker("vf-rename", hwnd_raw, tx, move || {
        match rename_item(&old_path, &new_name) {
            Ok(dest) => WorkerMsg::OpDone {
                op_id: 0,
                tab_id,
                refresh_dir,
                old_path: Some(old_path),
                reveal_path: Some(dest),
                deleted_paths: Vec::new(),
                message: format!("Renamed to {new_name}"),
                error: None,
            },
            Err(e) => WorkerMsg::OpDone {
                op_id: 0,
                tab_id,
                refresh_dir,
                old_path: None,
                reveal_path: None,
                deleted_paths: Vec::new(),
                message: String::new(),
                error: Some(e),
            },
        }
    });
}

pub fn request_create_folder(
    hwnd_raw: isize,
    tx: Sender<WorkerMsg>,
    tab_id: u64,
    parent_dir: PathBuf,
    name: String,
) {
    spawn_worker("vf-mkdir", hwnd_raw, tx, move || {
        match create_folder(&parent_dir, &name) {
            Ok(created) => WorkerMsg::OpDone {
                op_id: 0,
                tab_id,
                refresh_dir: parent_dir,
                old_path: None,
                reveal_path: Some(created),
                deleted_paths: Vec::new(),
                message: format!("Created folder {name}"),
                error: None,
            },
            Err(e) => WorkerMsg::OpDone {
                op_id: 0,
                tab_id,
                refresh_dir: parent_dir,
                old_path: None,
                reveal_path: None,
                deleted_paths: Vec::new(),
                message: String::new(),
                error: Some(e),
            },
        }
    });
}

pub fn request_zip(
    hwnd_raw: isize,
    tx: Sender<WorkerMsg>,
    tab_id: u64,
    dest_dir: PathBuf,
    sources: Vec<PathBuf>,
) {
    spawn_worker("vf-zip", hwnd_raw, tx, move || {
        let dest_zip = unique_zip_path(&sources, &dest_dir);
        match compress_to_zip(&sources, &dest_zip) {
            Ok(summary) => {
                let name = summary
                    .output
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "archive.zip".into());
                WorkerMsg::OpDone {
                    op_id: 0,
                    tab_id,
                    refresh_dir: dest_dir,
                    old_path: None,
                    reveal_path: Some(summary.output),
                    deleted_paths: Vec::new(),
                    message: format!("Created {name} ({} files)", summary.files),
                    error: None,
                }
            }
            Err(e) => WorkerMsg::OpDone {
                op_id: 0,
                tab_id,
                refresh_dir: dest_dir,
                old_path: None,
                reveal_path: None,
                deleted_paths: Vec::new(),
                message: String::new(),
                error: Some(e),
            },
        }
    });
}

pub fn request_extract(
    hwnd_raw: isize,
    tx: Sender<WorkerMsg>,
    tab_id: u64,
    zip_path: PathBuf,
    refresh_dir: PathBuf,
) {
    spawn_worker("vf-unzip", hwnd_raw, tx, move || {
        let out_dir = unique_extract_dir(&zip_path);
        match extract_zip(&zip_path, &out_dir) {
            Ok(summary) => WorkerMsg::OpDone {
                op_id: 0,
                tab_id,
                refresh_dir,
                old_path: None,
                reveal_path: Some(summary.output),
                deleted_paths: Vec::new(),
                message: format!("Extracted {} files", summary.files),
                error: None,
            },
            Err(e) => WorkerMsg::OpDone {
                op_id: 0,
                tab_id,
                refresh_dir,
                old_path: None,
                reveal_path: None,
                deleted_paths: Vec::new(),
                message: String::new(),
                error: Some(e),
            },
        }
    });
}

pub fn should_include_entry(attrs: u32, show_hidden: bool) -> bool {
    if show_hidden {
        return true;
    }
    (attrs & (FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0)) == 0
}

pub fn read_directory(dir: &Path, show_hidden: bool) -> std::result::Result<Vec<EntryItem>, String> {
    let rd = fs::read_dir(dir)
        .map_err(|e| format!("Cannot open {}: {e}", dir.display()))?;
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.is_empty() {
            continue;
        }
        let Ok(meta) = entry.metadata().or_else(|_| fs::symlink_metadata(&path)) else {
            continue;
        };
        if !should_include_entry(meta.file_attributes(), show_hidden) {
            continue;
        }
        let is_dir = meta.is_dir();
        let size = if is_dir { 0 } else { meta.len() };
        let utc = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs() as i64);
        let modified = if utc > 0 { util::to_local(utc) } else { 0 };
        let kind_label = file_kind_label(&name, is_dir);
        out.push(EntryItem {
            name,
            path,
            is_dir,
            size,
            modified,
            kind_label,
            folder_bytes: None,
        });
    }
    Ok(out)
}

pub fn settings_path() -> PathBuf {
    util::data_dir().join("files-settings.json")
}

pub fn load_settings() -> FileSettings {
    let path = settings_path();
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<FileSettings>(&s).ok())
        .unwrap_or_default()
}

pub fn save_settings(settings: &FileSettings) {
    let path = settings_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(settings) {
        let tmp = path.with_extension("json.tmp");
        if fs::write(&tmp, json.as_bytes()).is_ok() {
            let _ = fs::rename(&tmp, &path);
        }
    }
}

pub fn is_unc_path(path: &Path) -> bool {
    let s = path.to_string_lossy();
    (s.starts_with(r"\\") && !s.starts_with(r"\\?\")) || s.starts_with(r"\\?\UNC\")
}

pub fn parse_lnk_target_raw(lnk_path: &Path) -> Option<PathBuf> {
    let link: IShellLinkW =
        unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }.ok()?;
    let persist: IPersistFile = link.cast().ok()?;
    let lnk_w: Vec<u16> = lnk_path
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe { persist.Load(PCWSTR(lnk_w.as_ptr()), STGM_READ) }.ok()?;
    let mut target = [0u16; MAX_PATH as usize * 2];
    // Strictly pass SLGP_RAWPATH and NEVER call Resolve() to avoid hanging on offline shares/drives.
    unsafe { link.GetPath(&mut target, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32) }.ok()?;
    let len = target.iter().position(|&c| c == 0).unwrap_or(target.len());
    if len == 0 {
        return None;
    }
    let raw = String::from_utf16_lossy(&target[..len]);
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(PathBuf::from(trimmed))
    }
}

#[derive(Clone, Debug)]
pub struct RecentCandidate {
    pub target: PathBuf,
    pub lnk_mtime_local: i64,
}

#[derive(Clone, Copy, Debug)]
pub struct TargetProbe {
    pub is_dir: bool,
    pub size: u64,
}

pub fn build_recent_entries<F>(
    mut candidates: Vec<RecentCandidate>,
    max_entries: usize,
    probe: F,
) -> Vec<EntryItem>
where
    F: Fn(&Path) -> Option<TargetProbe>,
{
    candidates.sort_by_key(|c| std::cmp::Reverse(c.lnk_mtime_local));
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for cand in candidates {
        if out.len() >= max_entries {
            break;
        }
        if is_unc_path(&cand.target) {
            continue;
        }
        let target = normalize_display_path(&cand.target);
        let key = path_cmp_key(&target);
        if key.is_empty() || !seen.insert(key) {
            continue;
        }
        let Some(info) = probe(&target) else {
            continue;
        };
        let name = target
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| target.to_string_lossy().into_owned());
        let kind_label = file_kind_label(&name, info.is_dir);
        out.push(EntryItem {
            name,
            path: target,
            is_dir: info.is_dir,
            size: if info.is_dir { 0 } else { info.size },
            modified: cand.lnk_mtime_local,
            kind_label,
            folder_bytes: None,
        });
    }
    out
}

pub fn load_recent_entries() -> Vec<EntryItem> {
    let Some(roaming) = unsafe { SHGetKnownFolderPath(&FOLDERID_RoamingAppData, KF_FLAG_DEFAULT, None) }
        .ok()
        .map(util::take)
        .filter(|s| !s.is_empty())
    else {
        return Vec::new();
    };
    let recent_dir = PathBuf::from(roaming).join(r"Microsoft\Windows\Recent");
    let Ok(rd) = fs::read_dir(&recent_dir) else {
        return Vec::new();
    };

    let mut lnk_files: Vec<(PathBuf, i64)> = Vec::new();
    for entry in rd.flatten() {
        let p = entry.path();
        if !p
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
        {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let utc = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs() as i64);
        let local = if utc > 0 { util::to_local(utc) } else { 0 };
        lnk_files.push((p, local));
    }

    lnk_files.sort_by_key(|f| std::cmp::Reverse(f.1));
    lnk_files.truncate(RECENT_SCAN_LIMIT);

    let mut candidates = Vec::with_capacity(lnk_files.len());
    for (lnk, mtime) in lnk_files {
        if let Some(target) = parse_lnk_target_raw(&lnk) {
            candidates.push(RecentCandidate {
                target,
                lnk_mtime_local: mtime,
            });
        }
    }

    build_recent_entries(candidates, RECENT_MAX_ENTRIES, |target| {
        let meta = fs::metadata(target).ok()?;
        Some(TargetProbe {
            is_dir: meta.is_dir(),
            size: meta.len(),
        })
    })
}

pub fn format_copy_paths(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|p| format!("\"{}\"", normalize_display_path(p).display()))
        .collect::<Vec<_>>()
        .join("\r\n")
}

pub fn sanitize_terminal_dir(dir: &Path) -> String {
    let norm = normalize_display_path(dir);
    let s = norm.to_string_lossy().replace('/', "\\");
    let bytes = s.as_bytes();
    if bytes.len() == 3 && bytes[1] == b':' && bytes[2] == b'\\' {
        // Drive root like `C:\`: use `C:\.` so trailing `\` never breaks quoted `-d` args in wt.exe.
        return format!("{}\\.", &s[..2]);
    }
    if s.len() > 3 {
        s.trim_end_matches('\\').to_string()
    } else {
        s
    }
}

pub fn open_in_terminal(dir: &Path) -> bool {
    let norm = normalize_display_path(dir);
    if !norm.is_dir() {
        return false;
    }
    let arg_dir = sanitize_terminal_dir(&norm);
    if Command::new("wt.exe")
        .args(["-d", &arg_dir])
        .current_dir(&norm)
        .spawn()
        .is_ok()
    {
        return true;
    }
    if Command::new("pwsh.exe")
        .args(["-NoExit", "-WorkingDirectory", &arg_dir])
        .current_dir(&norm)
        .spawn()
        .is_ok()
    {
        return true;
    }
    let ps_cmd = format!("Set-Location -LiteralPath '{}'", arg_dir.replace('\'', "''"));
    if Command::new("powershell.exe")
        .args(["-NoExit", "-Command", &ps_cmd])
        .current_dir(&norm)
        .spawn()
        .is_ok()
    {
        return true;
    }
    Command::new("cmd.exe")
        .args(["/K", "cd", "/d", &arg_dir])
        .current_dir(&norm)
        .spawn()
        .is_ok()
}

pub fn show_properties(hwnd: HWND, paths: &[PathBuf]) -> bool {
    if paths.is_empty() {
        return false;
    }
    if paths.len() > 1 {
        unsafe {
            let mut ids: Vec<*const ITEMIDLIST> = Vec::with_capacity(paths.len());
            for p in paths {
                let norm = normalize_display_path(p).to_string_lossy().replace('/', "\\");
                let pidl = ILCreateFromPathW(&HSTRING::from(norm)) as *const ITEMIDLIST;
                if !pidl.is_null() {
                    ids.push(pidl);
                }
            }
            if !ids.is_empty() {
                let arr: windows::core::Result<IShellItemArray> =
                    SHCreateShellItemArrayFromIDLists(&ids);
                for pidl in ids {
                    ILFree(Some(pidl));
                }
                if let Ok(items) = arr {
                    if let Ok(data_obj) = items.BindToHandler::<_, IDataObject>(None, &BHID_DataObject) {
                        if SHMultiFileProperties(&data_obj, 0).is_ok() {
                            return true;
                        }
                    }
                }
            }
        }
    }

    let target = normalize_display_path(&paths[0])
        .to_string_lossy()
        .replace('/', "\\");
    let wide: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
    let mut sei = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_INVOKEIDLIST | SEE_MASK_UNICODE,
        hwnd,
        lpVerb: w!("properties"),
        lpFile: PCWSTR(wide.as_ptr()),
        nShow: SW_SHOW.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut sei).is_ok() }
}

pub fn open_item(path: &Path) -> bool {
    let s = path.to_string_lossy();
    util::open(&s)
}

pub fn load_quick_access() -> Vec<QuickAccessItem> {
    let mut items = Vec::new();
    let known = [
        ("Desktop", &FOLDERID_Desktop),
        ("Documents", &FOLDERID_Documents),
        ("Downloads", &FOLDERID_Downloads),
        ("Music", &FOLDERID_Music),
        ("Pictures", &FOLDERID_Pictures),
        ("Videos", &FOLDERID_Videos),
    ];
    for (label, id) in known {
        if let Some(p) = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) }
            .ok()
            .map(util::take)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
        {
            if p.is_dir() {
                items.push(QuickAccessItem {
                    label: label.into(),
                    path: p,
                    is_drive: false,
                    free_bytes: 0,
                    total_bytes: 0,
                });
            }
        }
    }

    for d in stats::disks() {
        let label = if d.label.trim().is_empty() {
            format!("({}:) Local Disk", d.letter)
        } else {
            format!("({}:) {}", d.letter, d.label.trim())
        };
        items.push(QuickAccessItem {
            label,
            path: PathBuf::from(format!("{}:\\", d.letter)),
            is_drive: true,
            free_bytes: d.free,
            total_bytes: d.total,
        });
    }

    items
}

fn is_image_extension(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "ico" | "tif" | "tiff"
    )
}

fn hash_path_u64(path: &Path) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for b in path.to_string_lossy().as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

pub fn validate_entry_name(name: &str) -> std::result::Result<&str, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return Err("Name cannot be empty.".into());
    }
    if trimmed.ends_with('.') {
        return Err("Name cannot end with a period.".into());
    }
    if trimmed
        .chars()
        .any(|c| matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control())
    {
        return Err("Name contains invalid filename characters.".into());
    }
    let stem = trimmed.split('.').next().unwrap_or(trimmed).to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    ) {
        return Err("Name is reserved by Windows.".into());
    }
    Ok(trimmed)
}

pub fn create_folder(parent: &Path, raw_name: &str) -> std::result::Result<PathBuf, String> {
    let name = validate_entry_name(raw_name)?;
    let target = unique_paste_path_with(name, parent, true, path_exists_any);
    fs::create_dir(&target)
        .map_err(|e| format!("Failed to create folder {}: {e}", target.display()))?;
    Ok(target)
}

pub fn rename_item(old_path: &Path, raw_new_name: &str) -> std::result::Result<PathBuf, String> {
    let new_name = validate_entry_name(raw_new_name)?;
    let Some(parent) = old_path.parent() else {
        return Err("Cannot rename a root drive.".into());
    };
    let dest = parent.join(new_name);
    if same_path(old_path, &dest) {
        if old_path.file_name().and_then(|n| n.to_str()) == Some(new_name) {
            return Ok(dest);
        }
        // Case-only rename on Windows NTFS
        fs::rename(old_path, &dest).map_err(|e| format!("Rename failed: {e}"))?;
        return Ok(dest);
    }
    if path_exists_any(&dest) {
        return Err(format!("An item named \"{new_name}\" already exists."));
    }
    fs::rename(old_path, &dest).map_err(|e| format!("Rename failed: {e}"))?;
    Ok(dest)
}

fn path_exists_any(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn canonical_cmp_key(path: &Path) -> String {
    let norm = normalize_display_path(path);
    norm.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

pub fn same_path(a: &Path, b: &Path) -> bool {
    if canonical_cmp_key(a) == canonical_cmp_key(b) {
        return true;
    }
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => canonical_cmp_key(&ca) == canonical_cmp_key(&cb),
        _ => false,
    }
}

/// Checks if `dest` is `src` itself or lies inside `src` (self/descendant guard).
pub fn is_self_or_descendant(src: &Path, dest: &Path) -> bool {
    let check_keys = |s: &Path, d: &Path| -> bool {
        let sk = canonical_cmp_key(s);
        let dk = canonical_cmp_key(d);
        if sk.is_empty() || dk.is_empty() {
            return false;
        }
        if dk == sk {
            return true;
        }
        let prefix = if sk.ends_with('\\') {
            sk
        } else {
            format!("{sk}\\")
        };
        dk.starts_with(&prefix)
    };

    if check_keys(src, dest) {
        return true;
    }
    if let (Ok(cs), Ok(cd)) = (fs::canonicalize(src), fs::canonicalize(dest)) {
        return check_keys(&cs, &cd);
    }
    false
}

pub fn unique_paste_path_with<F>(
    src_name: &str,
    dest_dir: &Path,
    is_dir: bool,
    exists: F,
) -> PathBuf
where
    F: Fn(&Path) -> bool,
{
    let direct = dest_dir.join(src_name);
    if !exists(&direct) {
        return direct;
    }

    let (stem, ext) = if is_dir {
        (src_name.to_string(), String::new())
    } else {
        match Path::new(src_name).file_stem().and_then(|s| s.to_str()) {
            Some(st) if !st.is_empty() => {
                let ex = Path::new(src_name)
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| format!(".{e}"))
                    .unwrap_or_default();
                (st.to_string(), ex)
            }
            _ => (src_name.to_string(), String::new()),
        }
    };

    let first_copy = dest_dir.join(format!("{stem} - Copy{ext}"));
    if !exists(&first_copy) {
        return first_copy;
    }

    for n in 2..=10_000u32 {
        let candidate = dest_dir.join(format!("{stem} - Copy ({n}){ext}"));
        if !exists(&candidate) {
            return candidate;
        }
    }
    dest_dir.join(format!("{stem} - Copy ({}){ext}", std::process::id()))
}

pub fn unique_zip_path(sources: &[PathBuf], dest_dir: &Path) -> PathBuf {
    unique_zip_path_with(sources, dest_dir, path_exists_any)
}

pub fn unique_zip_path_with<F>(sources: &[PathBuf], dest_dir: &Path, exists: F) -> PathBuf
where
    F: Fn(&Path) -> bool,
{
    let base = if sources.len() == 1 {
        let src = &sources[0];
        if src.is_dir() {
            src.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Archive".into())
        } else {
            src.file_stem()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Archive".into())
        }
    } else {
        "Archive".into()
    };

    let first = dest_dir.join(format!("{base}.zip"));
    if !exists(&first) {
        return first;
    }
    for n in 2..=10_000u32 {
        let cand = dest_dir.join(format!("{base} ({n}).zip"));
        if !exists(&cand) {
            return cand;
        }
    }
    dest_dir.join(format!("{base} ({}).zip", std::process::id()))
}

pub fn unique_extract_dir(zip_path: &Path) -> PathBuf {
    unique_extract_dir_with(zip_path, path_exists_any)
}

pub fn unique_extract_dir_with<F>(zip_path: &Path, exists: F) -> PathBuf
where
    F: Fn(&Path) -> bool,
{
    let parent = zip_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stem = zip_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Extracted".into());

    let first = parent.join(&stem);
    if !exists(&first) {
        return first;
    }
    for n in 2..=10_000u32 {
        let cand = parent.join(format!("{stem} ({n})"));
        if !exists(&cand) {
            return cand;
        }
    }
    parent.join(format!("{stem} ({})", std::process::id()))
}

fn is_reparse_or_symlink(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}

struct ProgressEmitter {
    op_id: u64,
    op_kind: FileOpKind,
    hwnd_raw: isize,
    tx: Mutex<Sender<WorkerMsg>>,
    start: Instant,
    last_emit_ms: AtomicU64,
    files_done: AtomicUsize,
    files_total: usize,
    bytes_done: AtomicU64,
    bytes_total: u64,
    current_file: Mutex<String>,
}

impl ProgressEmitter {
    fn new(
        op_id: u64,
        op_kind: FileOpKind,
        hwnd_raw: isize,
        tx: &Sender<WorkerMsg>,
        files_total: usize,
        bytes_total: u64,
    ) -> Self {
        Self {
            op_id,
            op_kind,
            hwnd_raw,
            tx: Mutex::new(tx.clone()),
            start: Instant::now(),
            last_emit_ms: AtomicU64::new(0),
            files_done: AtomicUsize::new(0),
            files_total,
            bytes_done: AtomicU64::new(0),
            bytes_total,
            current_file: Mutex::new(String::new()),
        }
    }

    fn add_bytes(&self, delta: u64) {
        if delta > 0 {
            self.bytes_done.fetch_add(delta, Ordering::Relaxed);
        }
    }

    fn add_file_done(&self) {
        self.files_done.fetch_add(1, Ordering::Relaxed);
    }

    fn maybe_emit(&self, file_name: &str, force: bool) {
        let elapsed_ms = self.start.elapsed().as_millis() as u64;
        if !force {
            let prev = self.last_emit_ms.load(Ordering::Relaxed);
            if elapsed_ms.saturating_sub(prev) < PROGRESS_EMIT_INTERVAL_MS {
                return;
            }
            if self
                .last_emit_ms
                .compare_exchange(prev, elapsed_ms, Ordering::Relaxed, Ordering::Relaxed)
                .is_err()
            {
                return;
            }
        } else {
            self.last_emit_ms.store(elapsed_ms, Ordering::Relaxed);
        }

        let cur = if let Ok(mut guard) = self.current_file.lock() {
            if !file_name.is_empty() {
                *guard = file_name.to_string();
            }
            guard.clone()
        } else {
            file_name.to_string()
        };

        let files_done = self.files_done.load(Ordering::Relaxed).min(self.files_total);
        let bytes_done = self.bytes_done.load(Ordering::Relaxed).min(self.bytes_total);
        let throughput_bps = bytes_done.saturating_mul(1000).checked_div(elapsed_ms).unwrap_or(0);

        if let Ok(sender) = self.tx.lock() {
            let _ = sender.send(WorkerMsg::OpProgress {
                op_id: self.op_id,
                op_kind: self.op_kind,
                current_file: cur,
                files_done,
                files_total: self.files_total,
                bytes_done,
                bytes_total: self.bytes_total,
                throughput_bps,
            });
        }
        post_worker_wakeup(self.hwnd_raw);
    }
}

struct CopyExCtx {
    expected_size: u64,
    reported: AtomicU64,
    cancel: *const AtomicBool,
    emitter: *const ProgressEmitter,
    file_name: String,
}

unsafe extern "system" fn copy_ex_progress_cb(
    _total_file_size: i64,
    total_bytes_transferred: i64,
    _stream_size: i64,
    _stream_bytes_transferred: i64,
    _dw_stream_number: u32,
    _dw_callback_reason: LPPROGRESS_ROUTINE_CALLBACK_REASON,
    _h_source_file: HANDLE,
    _h_destination_file: HANDLE,
    lp_data: *const core::ffi::c_void,
) -> COPYPROGRESSROUTINE_PROGRESS {
    if lp_data.is_null() {
        return PROGRESS_CONTINUE;
    }
    let ctx = unsafe { &*(lp_data as *const CopyExCtx) };
    let cancel = unsafe { &*ctx.cancel };
    if cancel.load(Ordering::Relaxed) {
        return PROGRESS_CANCEL;
    }
    let transferred = (total_bytes_transferred.max(0) as u64).min(ctx.expected_size);
    let mut prev = ctx.reported.load(Ordering::Relaxed);
    while transferred > prev {
        match ctx.reported.compare_exchange_weak(
            prev,
            transferred,
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            Ok(_) => {
                if !ctx.emitter.is_null() {
                    let emitter = unsafe { &*ctx.emitter };
                    emitter.add_bytes(transferred - prev);
                    emitter.maybe_emit(&ctx.file_name, false);
                }
                break;
            }
            Err(actual) => prev = actual,
        }
    }
    PROGRESS_CONTINUE
}

fn copy_file_ex_with_progress(
    src: &Path,
    dst: &Path,
    expected_size: u64,
    emitter: Option<&ProgressEmitter>,
    cancel: &AtomicBool,
) -> std::result::Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Operation cancelled.".into());
    }
    let file_name = src
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let emitter_ptr: *const ProgressEmitter = match emitter {
        Some(em) => em as *const ProgressEmitter,
        None => std::ptr::null(),
    };
    let ctx = CopyExCtx {
        expected_size,
        reported: AtomicU64::new(0),
        cancel: cancel as *const AtomicBool,
        emitter: emitter_ptr,
        file_name: file_name.clone(),
    };
    let src_w = HSTRING::from(src.as_os_str());
    let dst_w = HSTRING::from(dst.as_os_str());
    let res = unsafe {
        CopyFileExW(
            &src_w,
            &dst_w,
            Some(copy_ex_progress_cb),
            Some((&ctx as *const CopyExCtx).cast()),
            None,
            COPYFILE_FLAGS(0),
        )
    };
    if let Err(e) = res {
        let _ = fs::remove_file(dst);
        if cancel.load(Ordering::Relaxed) {
            return Err("Operation cancelled.".into());
        }
        return Err(format!("Copy {} failed: {e}", src.display()));
    }
    if let Some(em) = emitter {
        let accounted = ctx.reported.load(Ordering::Relaxed);
        if expected_size > accounted {
            em.add_bytes(expected_size - accounted);
        }
        em.add_file_done();
        em.maybe_emit(&file_name, false);
    }
    Ok(())
}

fn copy_file_buffered(
    src: &Path,
    dst: &Path,
    expected_size: u64,
    buf: &mut [u8],
    emitter: Option<&ProgressEmitter>,
    cancel: &AtomicBool,
) -> std::result::Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Operation cancelled.".into());
    }
    let src_meta = fs::metadata(src).ok();
    let mut reader =
        fs::File::open(src).map_err(|e| format!("Open {} failed: {e}", src.display()))?;
    let mut writer =
        fs::File::create(dst).map_err(|e| format!("Create {} failed: {e}", dst.display()))?;
    let file_name = src
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();

    let mut copied = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            drop(writer);
            let _ = fs::remove_file(dst);
            return Err("Operation cancelled.".into());
        }
        let n = reader
            .read(buf)
            .map_err(|e| format!("Read {} failed: {e}", src.display()))?;
        if n == 0 {
            break;
        }
        if let Err(e) = writer.write_all(&buf[..n]) {
            drop(writer);
            let _ = fs::remove_file(dst);
            return Err(format!("Write {} failed: {e}", dst.display()));
        }
        let delta = (n as u64).min(expected_size.saturating_sub(copied));
        copied = copied.saturating_add(delta);
        if let Some(em) = emitter {
            em.add_bytes(delta);
            em.maybe_emit(&file_name, false);
        }
    }

    if let Some(meta) = src_meta {
        if let Ok(mtime) = meta.modified() {
            let _ = writer.set_modified(mtime);
        }
        if meta.permissions().readonly() {
            if let Ok(mut perms) = writer.metadata().map(|m| m.permissions()) {
                perms.set_readonly(true);
                let _ = fs::set_permissions(dst, perms);
            }
        }
    }
    drop(writer);

    if let Some(em) = emitter {
        if expected_size > copied {
            em.add_bytes(expected_size - copied);
        }
        em.add_file_done();
        em.maybe_emit(&file_name, false);
    }
    Ok(())
}

#[derive(Clone)]
struct CopyTask {
    src: PathBuf,
    dst: PathBuf,
    size: u64,
}

fn prescan_copy_pair(
    src: &Path,
    dst: &Path,
    dirs_to_create: &mut Vec<PathBuf>,
    tasks: &mut Vec<CopyTask>,
    total_bytes: &mut u64,
    cancel: &AtomicBool,
) -> std::result::Result<bool, String> {
    let mut skipped_reparse = false;
    let mut stack = vec![(src.to_path_buf(), dst.to_path_buf())];
    while let Some((cur_src, cur_dst)) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            return Err("Operation cancelled.".into());
        }
        let meta = fs::symlink_metadata(&cur_src)
            .map_err(|e| format!("Cannot inspect {}: {e}", cur_src.display()))?;
        if is_reparse_or_symlink(&meta) {
            skipped_reparse = true;
            continue;
        }
        if meta.is_file() {
            let sz = meta.len();
            *total_bytes = total_bytes.saturating_add(sz);
            tasks.push(CopyTask {
                src: cur_src,
                dst: cur_dst,
                size: sz,
            });
        } else if meta.is_dir() {
            dirs_to_create.push(cur_dst.clone());
            let entries = fs::read_dir(&cur_src)
                .map_err(|e| format!("Read directory {} failed: {e}", cur_src.display()))?;
            for entry in entries.flatten() {
                stack.push((entry.path(), cur_dst.join(entry.file_name())));
            }
        }
    }
    Ok(skipped_reparse)
}

fn execute_copy_tasks(
    dirs_to_create: &[PathBuf],
    tasks: &[CopyTask],
    emitter: Option<&ProgressEmitter>,
    cancel: &AtomicBool,
) -> std::result::Result<(), String> {
    for dir in dirs_to_create {
        if cancel.load(Ordering::Relaxed) {
            return Err("Operation cancelled.".into());
        }
        fs::create_dir_all(dir)
            .map_err(|e| format!("Create directory {} failed: {e}", dir.display()))?;
    }
    if tasks.is_empty() {
        return Ok(());
    }
    if tasks.len() == 1 {
        let task = &tasks[0];
        if task.size >= LARGE_FILE_THRESHOLD {
            return copy_file_ex_with_progress(&task.src, &task.dst, task.size, emitter, cancel);
        }
        let buf_len = (task.size as usize).clamp(4096, STREAM_BUF_SIZE);
        let mut buf = vec![0u8; buf_len];
        return copy_file_buffered(&task.src, &task.dst, task.size, &mut buf, emitter, cancel);
    }

    let worker_count = std::thread::available_parallelism()
        .map_or(2, |n| n.get())
        .clamp(2, 4)
        .min(tasks.len());
    let next_idx = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let first_err: Mutex<Option<String>> = Mutex::new(None);

    std::thread::scope(|s| {
        for _ in 0..worker_count {
            s.spawn(|| {
                let mut buf = vec![0u8; STREAM_BUF_SIZE];
                loop {
                    if stop.load(Ordering::Relaxed) || cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                    let Some(task) = tasks.get(idx) else {
                        break;
                    };
                    let res = if task.size >= LARGE_FILE_THRESHOLD {
                        copy_file_ex_with_progress(&task.src, &task.dst, task.size, emitter, cancel)
                    } else {
                        copy_file_buffered(&task.src, &task.dst, task.size, &mut buf, emitter, cancel)
                    };
                    if let Err(err) = res {
                        stop.store(true, Ordering::Relaxed);
                        if let Ok(mut g) = first_err.lock() {
                            if g.is_none() {
                                *g = Some(err);
                            }
                        }
                        break;
                    }
                }
            });
        }
    });

    if let Ok(mut g) = first_err.lock() {
        if let Some(err) = g.take() {
            return Err(err);
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return Err("Operation cancelled.".into());
    }
    Ok(())
}

#[cfg(test)]
pub fn copy_recursive(src: &Path, dst: &Path) -> std::result::Result<(), String> {
    if is_self_or_descendant(src, dst) {
        return Err(format!(
            "Cannot copy \"{}\" into itself or a subfolder.",
            src.display()
        ));
    }
    let cancel = AtomicBool::new(false);
    let mut dirs_to_create = Vec::new();
    let mut tasks = Vec::new();
    let mut total_bytes = 0u64;
    let _ = prescan_copy_pair(
        src,
        dst,
        &mut dirs_to_create,
        &mut tasks,
        &mut total_bytes,
        &cancel,
    )?;
    execute_copy_tasks(&dirs_to_create, &tasks, None, &cancel)
}

fn remove_source_tree(src: &Path) -> std::result::Result<(), String> {
    let meta = fs::symlink_metadata(src)
        .map_err(|e| format!("Failed to inspect {}: {e}", src.display()))?;
    if meta.is_dir() && !is_reparse_or_symlink(&meta) {
        fs::remove_dir_all(src)
            .map_err(|e| format!("Failed to remove source folder {}: {e}", src.display()))
    } else if meta.is_dir() {
        fs::remove_dir(src)
            .map_err(|e| format!("Failed to remove source link {}: {e}", src.display()))
    } else {
        fs::remove_file(src)
            .map_err(|e| format!("Failed to remove source file {}: {e}", src.display()))
    }
}

#[cfg(test)]
pub fn move_item(src: &Path, dst: &Path) -> std::result::Result<(), String> {
    if is_self_or_descendant(src, dst) {
        return Err(format!(
            "Cannot move \"{}\" into itself or a subfolder.",
            src.display()
        ));
    }
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    // Cross-volume move fallback: copy recursively first, then remove source only after copy succeeds.
    copy_recursive(src, dst)?;
    remove_source_tree(src)
}

pub fn fast_paste_items(
    sources: &[PathBuf],
    dest_dir: &Path,
    is_cut: bool,
    cancel: &AtomicBool,
    op_id: u64,
    hwnd_raw: isize,
    tx: Option<&Sender<WorkerMsg>>,
) -> std::result::Result<(usize, Option<PathBuf>), String> {
    if sources.is_empty() {
        return Err("Clipboard has no files.".into());
    }
    if !dest_dir.is_dir() {
        return Err(format!("Destination {} is not a folder.", dest_dir.display()));
    }

    let mut pending_copies: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut move_sources_to_delete: Vec<PathBuf> = Vec::new();
    let mut reserved: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut count = 0usize;
    let mut last_dest = None;

    for src in sources {
        if cancel.load(Ordering::Relaxed) {
            return Err("Operation cancelled.".into());
        }
        if !path_exists_any(src) {
            continue;
        }
        if is_self_or_descendant(src, dest_dir) {
            return Err(format!(
                "Cannot {} \"{}\" into itself or a subfolder.",
                if is_cut { "move" } else { "copy" },
                src.display()
            ));
        }
        if is_cut && src.parent().is_some_and(|p| same_path(p, dest_dir)) {
            last_dest = Some(src.clone());
            continue;
        }
        let Some(name) = src.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        let is_dir = fs::symlink_metadata(src).is_ok_and(|m| m.is_dir());
        let dest = unique_paste_path_with(&name, dest_dir, is_dir, |p| {
            path_exists_any(p) || reserved.contains(&p.to_string_lossy().to_lowercase())
        });
        reserved.insert(dest.to_string_lossy().to_lowercase());
        if is_cut && fs::rename(src, &dest).is_ok() {
            last_dest = Some(dest);
            count += 1;
            continue;
        }
        if is_cut {
            move_sources_to_delete.push(src.clone());
        }
        last_dest = Some(dest.clone());
        pending_copies.push((src.clone(), dest));
        count += 1;
    }

    if !pending_copies.is_empty() {
        let mut dirs_to_create = Vec::new();
        let mut tasks = Vec::new();
        let mut total_bytes = 0u64;
        let mut sources_with_reparse: std::collections::HashSet<PathBuf> =
            std::collections::HashSet::new();
        for (src, dst) in &pending_copies {
            let skipped = prescan_copy_pair(
                src,
                dst,
                &mut dirs_to_create,
                &mut tasks,
                &mut total_bytes,
                cancel,
            )?;
            if skipped {
                sources_with_reparse.insert(src.clone());
            }
        }

        let op_kind = if is_cut {
            FileOpKind::Move
        } else {
            FileOpKind::Copy
        };
        let emitter = tx.map(|sender| {
            ProgressEmitter::new(op_id, op_kind, hwnd_raw, sender, tasks.len(), total_bytes)
        });
        if let Some(em) = &emitter {
            em.maybe_emit("", true);
        }

        execute_copy_tasks(&dirs_to_create, &tasks, emitter.as_ref(), cancel)?;

        for src in &move_sources_to_delete {
            if sources_with_reparse.contains(src) {
                return Err(format!(
                    "Copied \"{}\", but kept original because it contains symlinks/junctions.",
                    src.display()
                ));
            }
            remove_source_tree(src)?;
        }
        if let Some(em) = &emitter {
            em.maybe_emit("", true);
        }
    }

    Ok((count, last_dest))
}

#[cfg(test)]
pub fn paste_items(
    sources: &[PathBuf],
    dest_dir: &Path,
    is_cut: bool,
) -> std::result::Result<(usize, Option<PathBuf>), String> {
    let cancel = AtomicBool::new(false);
    fast_paste_items(sources, dest_dir, is_cut, &cancel, 0, 0, None)
}

struct DeleteFileTask {
    path: PathBuf,
    size: u64,
}

fn unlink_file_fast(path: &Path) -> std::result::Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            if let Ok(mut perms) = fs::symlink_metadata(path).map(|m| m.permissions()) {
                if perms.readonly() {
                    // On Windows this is only the attribute.
                    #[allow(clippy::permissions_set_readonly_false)]
                    perms.set_readonly(false);
                    let _ = fs::set_permissions(path, perms);
                }
            }
            fs::remove_file(path)
                .map_err(|err| format!("Delete {} failed: {err}", path.display()))
        }
        Err(e) => Err(format!("Delete {} failed: {e}", path.display())),
    }
}

pub fn fast_delete_items(
    paths: &[PathBuf],
    cancel: &AtomicBool,
    op_id: u64,
    hwnd_raw: isize,
    tx: Option<&Sender<WorkerMsg>>,
) -> std::result::Result<usize, String> {
    if paths.is_empty() {
        return Ok(0);
    }

    let mut files = Vec::new();
    let mut dirs = Vec::new();
    let mut total_bytes = 0u64;
    let mut top_count = 0usize;

    for root in paths {
        if cancel.load(Ordering::Relaxed) {
            return Err("Operation cancelled.".into());
        }
        if root.parent().is_none() || root.file_name().is_none() {
            return Err(format!("Refusing to delete root path {}", root.display()));
        }
        let Ok(root_meta) = fs::symlink_metadata(root) else {
            continue;
        };
        top_count += 1;

        if root_meta.is_dir() && !is_reparse_or_symlink(&root_meta) {
            let mut stack = vec![root.clone()];
            while let Some(cur) = stack.pop() {
                if cancel.load(Ordering::Relaxed) {
                    return Err("Operation cancelled.".into());
                }
                dirs.push(cur.clone());
                let entries = fs::read_dir(&cur)
                    .map_err(|e| format!("Read directory {} failed: {e}", cur.display()))?;
                for entry in entries.flatten() {
                    let child = entry.path();
                    let Ok(meta) = fs::symlink_metadata(&child) else {
                        continue;
                    };
                    if meta.is_dir() && !is_reparse_or_symlink(&meta) {
                        stack.push(child);
                    } else if meta.is_dir() {
                        // Never traverse junctions/symlinks; unlink directory link directly.
                        dirs.push(child);
                    } else {
                        let sz = meta.len();
                        total_bytes = total_bytes.saturating_add(sz);
                        files.push(DeleteFileTask {
                            path: child,
                            size: sz,
                        });
                    }
                }
            }
        } else if root_meta.is_dir() {
            dirs.push(root.clone());
        } else {
            let sz = root_meta.len();
            total_bytes = total_bytes.saturating_add(sz);
            files.push(DeleteFileTask {
                path: root.clone(),
                size: sz,
            });
        }
    }

    let total_entries = files.len() + dirs.len();
    let emitter = tx.map(|sender| {
        ProgressEmitter::new(
            op_id,
            FileOpKind::FastDelete,
            hwnd_raw,
            sender,
            total_entries,
            total_bytes,
        )
    });
    if let Some(em) = &emitter {
        em.maybe_emit("", true);
    }

    if files.len() == 1 {
        let task = &files[0];
        if cancel.load(Ordering::Relaxed) {
            return Err("Operation cancelled.".into());
        }
        unlink_file_fast(&task.path)?;
        if let Some(em) = &emitter {
            em.add_bytes(task.size);
            em.add_file_done();
            let name = task
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            em.maybe_emit(&name, false);
        }
    } else if files.len() > 1 {
        let worker_count = std::thread::available_parallelism()
            .map_or(2, |n| n.get())
            .clamp(2, 4)
            .min(files.len());
        let next_idx = AtomicUsize::new(0);
        let stop = AtomicBool::new(false);
        let first_err: Mutex<Option<String>> = Mutex::new(None);

        std::thread::scope(|s| {
            for _ in 0..worker_count {
                s.spawn(|| loop {
                    if stop.load(Ordering::Relaxed) || cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                    let Some(task) = files.get(idx) else {
                        break;
                    };
                    if let Err(err) = unlink_file_fast(&task.path) {
                        stop.store(true, Ordering::Relaxed);
                        if let Ok(mut g) = first_err.lock() {
                            if g.is_none() {
                                *g = Some(err);
                            }
                        }
                        break;
                    }
                    if let Some(em) = &emitter {
                        em.add_bytes(task.size);
                        em.add_file_done();
                        let name = task
                            .path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        em.maybe_emit(&name, false);
                    }
                });
            }
        });

        if let Ok(mut g) = first_err.lock() {
            if let Some(err) = g.take() {
                return Err(err);
            }
        }
        if cancel.load(Ordering::Relaxed) {
            return Err("Operation cancelled.".into());
        }
    }

    for dir in dirs.iter().rev() {
        if cancel.load(Ordering::Relaxed) {
            return Err("Operation cancelled.".into());
        }
        if let Err(e) = fs::remove_dir(dir) {
            if e.kind() == std::io::ErrorKind::PermissionDenied {
                if let Ok(mut perms) = fs::symlink_metadata(dir).map(|m| m.permissions()) {
                    if perms.readonly() {
                        // On Windows this is only the attribute.
                    #[allow(clippy::permissions_set_readonly_false)]
                    perms.set_readonly(false);
                        let _ = fs::set_permissions(dir, perms);
                    }
                }
                fs::remove_dir(dir)
                    .map_err(|err| format!("Delete folder {} failed: {err}", dir.display()))?;
            } else {
                return Err(format!("Delete folder {} failed: {e}", dir.display()));
            }
        }
        if let Some(em) = &emitter {
            em.add_file_done();
            let name = dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            em.maybe_emit(&name, false);
        }
    }

    if let Some(em) = &emitter {
        em.maybe_emit("", true);
    }

    Ok(top_count)
}

pub fn file_compressed_size(path: &Path) -> u64 {
    let mut high: u32 = 0;
    let wide = HSTRING::from(path.as_os_str());
    let low = unsafe { GetCompressedFileSizeW(&wide, Some(&mut high)) };
    if low == INVALID_FILE_SIZE && unsafe { GetLastError() } != ERROR_SUCCESS {
        fs::symlink_metadata(path).map_or(0, |m| m.len())
    } else {
        ((high as u64) << 32) | (low as u64)
    }
}

pub fn measure_compressed_bytes(targets: &[PathBuf], cancel: Option<&AtomicBool>) -> (u64, usize) {
    let mut total_bytes = 0u64;
    let mut total_files = 0usize;
    let mut stack: Vec<PathBuf> = targets.to_vec();

    while let Some(cur) = stack.pop() {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            break;
        }
        let Ok(meta) = fs::symlink_metadata(&cur) else {
            continue;
        };
        if is_reparse_or_symlink(&meta) {
            continue;
        }
        if meta.is_dir() {
            if let Ok(entries) = fs::read_dir(&cur) {
                for entry in entries.flatten() {
                    stack.push(entry.path());
                }
            }
        } else if meta.is_file() {
            total_bytes = total_bytes.saturating_add(file_compressed_size(&cur));
            total_files += 1;
        }
    }
    (total_bytes, total_files)
}

pub fn build_compact_args(target: &Path, is_dir: bool, algo: Option<NtfsAlgo>) -> Vec<String> {
    let target_str = normalize_display_path(target).to_string_lossy().into_owned();
    let clean_target = if target_str.len() > 3 {
        target_str.trim_end_matches(['\\', '/']).to_string()
    } else {
        target_str
    };
    match (is_dir, algo) {
        (true, Some(a)) => vec![
            "/c".into(),
            format!("/s:{clean_target}"),
            a.as_compact_flag().into(),
        ],
        (false, Some(a)) => vec![
            "/c".into(),
            a.as_compact_flag().into(),
            clean_target,
        ],
        (true, None) => vec!["/u".into(), format!("/s:{clean_target}")],
        (false, None) => vec!["/u".into(), clean_target],
    }
}

pub fn format_compact_summary(algo: Option<NtfsAlgo>, before: u64, after: u64) -> String {
    match algo {
        Some(a) => {
            if before > after {
                let saved = before - after;
                let pct = (saved as f64 / before as f64) * 100.0;
                format!(
                    "Compressed with {}: {} -> {} (saved {}, {:.1}%)",
                    a.label(),
                    format_bytes(before),
                    format_bytes(after),
                    format_bytes(saved),
                    pct
                )
            } else {
                format!(
                    "Compressed with {}: {} -> {} (saved 0 B, 0.0%)",
                    a.label(),
                    format_bytes(before),
                    format_bytes(after)
                )
            }
        }
        None => format!(
            "Uncompressed: {} -> {}",
            format_bytes(before),
            format_bytes(after)
        ),
    }
}

fn drain_capped_pipe<R: Read>(mut reader: R, cap: usize) -> String {
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match reader.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if out.len() < cap {
                    let take = n.min(cap - out.len());
                    out.extend_from_slice(&buf[..take]);
                }
            }
        }
    }
    String::from_utf8_lossy(&out).trim().to_string()
}

pub fn run_compact_op(
    targets: &[PathBuf],
    algo: Option<NtfsAlgo>,
    cancel: &AtomicBool,
    op_id: u64,
    hwnd_raw: isize,
    tx: Option<&Sender<WorkerMsg>>,
) -> std::result::Result<(String, Option<PathBuf>), String> {
    if targets.is_empty() {
        return Err("Select a file or folder to compress.".into());
    }
    for t in targets {
        if t.parent().is_none() || t.file_name().is_none() {
            return Err(format!("Refusing to run compact on drive root {}", t.display()));
        }
    }

    let (before_bytes, total_files) = measure_compressed_bytes(targets, Some(cancel));
    if cancel.load(Ordering::Relaxed) {
        return Err("Operation cancelled.".into());
    }

    let op_kind = match algo {
        Some(a) => FileOpKind::NtfsCompress(a),
        None => FileOpKind::NtfsUncompress,
    };
    let files_total = total_files.max(targets.len());
    let emitter = tx.map(|sender| {
        ProgressEmitter::new(op_id, op_kind, hwnd_raw, sender, files_total, before_bytes)
    });
    if let Some(em) = &emitter {
        em.maybe_emit("", true);
    }

    let compact_exe = util::system("compact.exe");
    for (idx, target) in targets.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err("Operation cancelled.".into());
        }
        let is_dir = fs::symlink_metadata(target).is_ok_and(|m| m.is_dir());
        let args = build_compact_args(target, is_dir, algo);
        let name = target
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if let Some(em) = &emitter {
            em.maybe_emit(&name, true);
        }

        let mut child = Command::new(&compact_exe)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW_FLAG)
            .spawn()
            .map_err(|e| format!("Failed to launch compact.exe: {e}"))?;

        let stdout_handle = child.stdout.take().map(|out| {
            std::thread::spawn(move || drain_capped_pipe(out, 16 * 1024))
        });
        let stderr_handle = child.stderr.take().map(|err| {
            std::thread::spawn(move || drain_capped_pipe(err, 16 * 1024))
        });

        let status = loop {
            if cancel.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(h) = stdout_handle {
                    let _ = h.join();
                }
                if let Some(h) = stderr_handle {
                    let _ = h.join();
                }
                return Err("Operation cancelled.".into());
            }
            match child.try_wait() {
                Ok(Some(st)) => break st,
                Ok(None) => std::thread::sleep(Duration::from_millis(50)),
                Err(e) => return Err(format!("Failed waiting for compact.exe: {e}")),
            }
        };

        let out_txt = stdout_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        let err_txt = stderr_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();

        if !status.success() {
            let detail = if !err_txt.is_empty() {
                err_txt
            } else if !out_txt.is_empty() {
                out_txt.lines().last().unwrap_or("compact.exe failed").to_string()
            } else {
                format!("exit status {status}")
            };
            return Err(format!("NTFS compression failed: {detail}"));
        }

        if let Some(em) = &emitter {
            let target_done = ((idx + 1) * files_total) / targets.len();
            let cur_done = em.files_done.load(Ordering::Relaxed);
            if target_done > cur_done {
                em.files_done.store(target_done, Ordering::Relaxed);
            }
            em.maybe_emit(&name, true);
        }
    }

    let (after_bytes, _) = measure_compressed_bytes(targets, Some(cancel));
    if let Some(em) = &emitter {
        em.bytes_done.store(before_bytes, Ordering::Relaxed);
        em.files_done.store(files_total, Ordering::Relaxed);
        em.maybe_emit("", true);
    }

    Ok((
        format_compact_summary(algo, before_bytes, after_bytes),
        targets.first().cloned(),
    ))
}

fn put_clipboard_bytes(format: u32, data: &[u8]) -> bool {
    unsafe {
        let Ok(g) = GlobalAlloc(GMEM_MOVEABLE, data.len()) else {
            return false;
        };
        let ptr = GlobalLock(g) as *mut u8;
        if ptr.is_null() {
            let _ = GlobalFree(Some(g));
            return false;
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
        let _ = GlobalUnlock(g);
        if SetClipboardData(format, Some(HANDLE(g.0))).is_ok() {
            true
        } else {
            let _ = GlobalFree(Some(g));
            false
        }
    }
}

pub fn has_clipboard_files(_hwnd: HWND) -> bool {
    unsafe { IsClipboardFormatAvailable(CF_HDROP.0 as u32).is_ok() }
}

pub fn clear_clipboard(hwnd: HWND) {
    unsafe {
        let owner = (!hwnd.0.is_null()).then_some(hwnd);
        let mut opened = false;
        for _ in 0..6 {
            if OpenClipboard(owner).is_ok() {
                opened = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        if !opened {
            return;
        }
        let _ = EmptyClipboard();
        let _ = CloseClipboard();
    }
}

pub fn pack_drop_effect_bytes(is_cut: bool) -> [u8; 4] {
    let effect: u32 = if is_cut { 2 } else { 1 };
    effect.to_le_bytes()
}

#[cfg(test)]
pub fn unpack_drop_effect_is_cut(bytes: &[u8]) -> Option<bool> {
    if bytes.len() < 4 {
        return None;
    }
    let eff = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    Some((eff & 2) != 0)
}

pub fn write_clipboard_files(hwnd: HWND, paths: &[PathBuf], is_cut: bool) -> bool {
    if paths.is_empty() {
        return false;
    }
    unsafe {
        let mut opened = false;
        for _ in 0..6 {
            if OpenClipboard(Some(hwnd)).is_ok() {
                opened = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        if !opened {
            return false;
        }
        let _ = EmptyClipboard();

        let buf = crate::dnd::pack_hdrop_bytes(paths);
        let ok = put_clipboard_bytes(CF_HDROP.0 as u32, &buf);
        if ok {
            let fmt = RegisterClipboardFormatW(w!("Preferred DropEffect"));
            if fmt != 0 {
                let _ = put_clipboard_bytes(fmt, &pack_drop_effect_bytes(is_cut));
            }
        }
        let _ = CloseClipboard();
        ok
    }
}

fn open_clipboard_retry(hwnd: HWND) -> bool {
    for attempt in 0..6 {
        if unsafe { OpenClipboard(Some(hwnd)) }.is_ok() {
            return true;
        }
        if attempt < 5 {
            std::thread::sleep(std::time::Duration::from_millis(8));
        }
    }
    false
}

pub fn read_clipboard_files(hwnd: HWND) -> Option<(Vec<PathBuf>, bool)> {
    unsafe {
        if IsClipboardFormatAvailable(CF_HDROP.0 as u32).is_err() {
            return None;
        }
        if !open_clipboard_retry(hwnd) {
            return None;
        }
        let result = (|| {
            let handle = GetClipboardData(CF_HDROP.0 as u32).ok()?;
            let hdrop = HDROP(handle.0);
            let count = DragQueryFileW(hdrop, u32::MAX, None);
            if count == 0 || count > 65_536 {
                return None;
            }
            let mut paths = Vec::with_capacity(count as usize);
            for i in 0..count {
                let len = DragQueryFileW(hdrop, i, None);
                if len == 0 {
                    continue;
                }
                let mut wide = vec![0u16; len as usize + 1];
                let copied = DragQueryFileW(hdrop, i, Some(&mut wide));
                if copied > 0 {
                    let s = String::from_utf16_lossy(&wide[..copied as usize]);
                    if !s.is_empty() {
                        paths.push(PathBuf::from(s));
                    }
                }
            }
            if paths.is_empty() {
                return None;
            }

            let mut is_cut = false;
            let fmt = RegisterClipboardFormatW(w!("Preferred DropEffect"));
            if fmt != 0 && IsClipboardFormatAvailable(fmt).is_ok() {
                if let Ok(eff_handle) = GetClipboardData(fmt) {
                    let g = HGLOBAL(eff_handle.0);
                    let ptr = GlobalLock(g) as *const u8;
                    if !ptr.is_null() {
                        let sz = GlobalSize(g);
                        if sz >= 4 {
                            let bytes = std::slice::from_raw_parts(ptr, 4);
                            let eff = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                            is_cut = (eff & 2) != 0;
                        }
                        let _ = GlobalUnlock(g);
                    }
                }
            }
            Some((paths, is_cut))
        })();
        let _ = CloseClipboard();
        result
    }
}

pub fn set_clipboard_text(hwnd: HWND, value: &str) {
    unsafe {
        if !open_clipboard_retry(hwnd) {
            return;
        }
        let _ = EmptyClipboard();
        let bytes: Vec<u8> = value
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        let _ = put_clipboard_bytes(
            windows::Win32::System::Ole::CF_UNICODETEXT.0 as u32,
            &bytes,
        );
        let _ = CloseClipboard();
    }
}

pub fn read_clipboard_text(hwnd: HWND) -> Option<String> {
    unsafe {
        let cf = windows::Win32::System::Ole::CF_UNICODETEXT.0 as u32;
        if IsClipboardFormatAvailable(cf).is_err() {
            return None;
        }
        if !open_clipboard_retry(hwnd) {
            return None;
        }
        let out = (|| {
            let h = GetClipboardData(cf).ok()?;
            let g = HGLOBAL(h.0);
            let p = GlobalLock(g) as *const u16;
            if p.is_null() {
                return None;
            }
            let max_units = GlobalSize(g) / 2;
            let mut len = 0usize;
            while len < max_units.min(65_536) && *p.add(len) != 0 {
                len += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, len));
            let _ = GlobalUnlock(g);
            Some(s)
        })();
        let _ = CloseClipboard();
        out
    }
}


#[cfg(test)]
mod extra_audit_tests {
    use super::validate_entry_name;

    #[test]
    fn validate_entry_name_rejects_reserved_devices_and_trailing_dot() {
        assert!(validate_entry_name("CON").is_err());
        assert!(validate_entry_name("nul.txt").is_err());
        assert!(validate_entry_name("COM1").is_err());
        assert!(validate_entry_name("LPT9.log").is_err());
        assert!(validate_entry_name("folder.").is_err());
        assert!(validate_entry_name("report.pdf").is_ok());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("vespera-files-ops-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn collision_safe_paste_naming_handles_files_and_folders() {
        let existing: HashSet<PathBuf> = [
            PathBuf::from(r"C:\Dest\note.txt"),
            PathBuf::from(r"C:\Dest\note - Copy.txt"),
            PathBuf::from(r"C:\Dest\note - Copy (2).txt"),
            PathBuf::from(r"C:\Dest\my.folder"),
            PathBuf::from(r"C:\Dest\my.folder - Copy"),
        ]
        .into_iter()
        .collect();

        assert_eq!(
            unique_paste_path_with("fresh.txt", Path::new(r"C:\Dest"), false, |p| existing.contains(p)),
            PathBuf::from(r"C:\Dest\fresh.txt")
        );
        assert_eq!(
            unique_paste_path_with("note.txt", Path::new(r"C:\Dest"), false, |p| existing.contains(p)),
            PathBuf::from(r"C:\Dest\note - Copy (3).txt")
        );
        assert_eq!(
            unique_paste_path_with("my.folder", Path::new(r"C:\Dest"), true, |p| existing.contains(p)),
            PathBuf::from(r"C:\Dest\my.folder - Copy (2)")
        );
    }

    #[test]
    fn collision_safe_zip_and_extract_naming() {
        let existing: HashSet<PathBuf> = [
            PathBuf::from(r"D:\Work\docs.zip"),
            PathBuf::from(r"D:\Work\Archive.zip"),
            PathBuf::from(r"D:\Work\pack"),
            PathBuf::from(r"D:\Work\pack (2)"),
        ]
        .into_iter()
        .collect();

        assert_eq!(
            unique_zip_path_with(&[PathBuf::from(r"D:\Work\docs.txt")], Path::new(r"D:\Work"), |p| existing.contains(p)),
            PathBuf::from(r"D:\Work\docs (2).zip")
        );
        assert_eq!(
            unique_zip_path_with(
                &[PathBuf::from(r"D:\Work\a.txt"), PathBuf::from(r"D:\Work\b.txt")],
                Path::new(r"D:\Work"),
                |p| existing.contains(p),
            ),
            PathBuf::from(r"D:\Work\Archive (2).zip")
        );
        assert_eq!(
            unique_extract_dir_with(Path::new(r"D:\Work\pack.zip"), |p| existing.contains(p)),
            PathBuf::from(r"D:\Work\pack (3)")
        );
    }

    #[test]
    fn self_and_descendant_guard_blocks_cycles() {
        assert!(is_self_or_descendant(Path::new(r"C:\Work\Proj"), Path::new(r"C:\Work\Proj")));
        assert!(is_self_or_descendant(Path::new(r"C:\Work\Proj"), Path::new(r"c:\work\proj\sub\leaf")));
        assert!(is_self_or_descendant(Path::new(r"C:\"), Path::new(r"C:\Users")));
        assert!(!is_self_or_descendant(Path::new(r"C:\Work\Proj"), Path::new(r"C:\Work\Project2")));
        assert!(!is_self_or_descendant(Path::new(r"C:\Work\Proj"), Path::new(r"D:\Backup")));
    }

    #[test]
    fn paste_items_copies_safely_in_same_folder_and_blocks_self_drop() {
        let root = temp_root("paste");
        let file = root.join("alpha.txt");
        fs::write(&file, b"hello").unwrap();

        // Same-folder copy produces "alpha - Copy.txt" without overwriting alpha.txt.
        let (count, dest) = paste_items(std::slice::from_ref(&file), &root, false).unwrap();
        assert_eq!(count, 1);
        let copied = dest.unwrap();
        assert_eq!(copied, root.join("alpha - Copy.txt"));
        assert_eq!(fs::read(&copied).unwrap(), b"hello");

        // Self/descendant guard rejects copying folder into its child.
        let dir = root.join("folder");
        let child = dir.join("inner");
        fs::create_dir_all(&child).unwrap();
        assert!(paste_items(std::slice::from_ref(&dir), &child, false).is_err());

        // Move item within temp dir works cleanly.
        let moved_dest = root.join("moved.txt");
        move_item(&copied, &moved_dest).unwrap();
        assert!(!copied.exists());
        assert_eq!(fs::read(&moved_dest).unwrap(), b"hello");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn validate_entry_name_rejects_bad_filenames() {
        assert!(validate_entry_name("").is_err());
        assert!(validate_entry_name("..").is_err());
        assert!(validate_entry_name("a/b").is_err());
        assert!(validate_entry_name("bad:name").is_err());
        assert_eq!(validate_entry_name("  clean.txt "), Ok("clean.txt"));
    }

    #[test]
    fn fast_copy_recursive_move_and_large_file_progress_are_monotonic() {
        let root = temp_root("vespera-copy-prog");
        let src_dir = root.join("src_tree");
        let sub_dir = src_dir.join("nested");
        let dst_dir = root.join("dst");
        fs::create_dir_all(&sub_dir).unwrap();
        fs::create_dir_all(&dst_dir).unwrap();

        for i in 0..8 {
            fs::write(sub_dir.join(format!("small_{i}.bin")), vec![i as u8; 4096]).unwrap();
        }
        // >= 4 MB file exercises CopyFileExW + LPPROGRESS_ROUTINE path
        let big_file = src_dir.join("large_4mb.bin");
        fs::write(&big_file, vec![0x5Au8; 4 * 1024 * 1024 + 1024]).unwrap();

        let (tx, rx) = std::sync::mpsc::channel();
        let cancel = AtomicBool::new(false);
        let (count, last_dest) =
            fast_paste_items(std::slice::from_ref(&src_dir), &dst_dir, false, &cancel, 42, 0, Some(&tx))
                .unwrap();
        assert_eq!(count, 1);
        let copied_dir = last_dest.unwrap();
        assert_eq!(copied_dir, dst_dir.join("src_tree"));
        assert_eq!(fs::read(copied_dir.join("large_4mb.bin")).unwrap().len(), 4 * 1024 * 1024 + 1024);
        assert_eq!(fs::read(copied_dir.join("nested").join("small_3.bin")).unwrap(), vec![3u8; 4096]);

        let mut progress_msgs = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            if let WorkerMsg::OpProgress {
                op_id,
                op_kind,
                files_done,
                files_total,
                bytes_done,
                bytes_total,
                ..
            } = msg
            {
                assert_eq!(op_id, 42);
                assert_eq!(op_kind, FileOpKind::Copy);
                progress_msgs.push((files_done, files_total, bytes_done, bytes_total));
            }
        }
        assert!(progress_msgs.len() >= 2);
        let mut prev_files = 0usize;
        let mut prev_bytes = 0u64;
        for &(fd, ft, bd, bt) in &progress_msgs {
            assert_eq!(ft, 9);
            assert_eq!(bt, 8 * 4096 + 4 * 1024 * 1024 + 1024);
            assert!(fd >= prev_files);
            assert!(bd >= prev_bytes);
            assert!(fd <= ft);
            assert!(bd <= bt);
            prev_files = fd;
            prev_bytes = bd;
        }
        let last = progress_msgs.last().unwrap();
        assert_eq!(last.0, last.1);
        assert_eq!(last.2, last.3);

        // Self/descendant guard blocks copying a folder into itself
        assert!(fast_paste_items(std::slice::from_ref(&src_dir), &sub_dir, false, &cancel, 43, 0, None).is_err());

        // Move folder works cleanly
        let move_dst = root.join("moved_parent");
        fs::create_dir_all(&move_dst).unwrap();
        let (mc, mlast) =
            fast_paste_items(std::slice::from_ref(&copied_dir), &move_dst, true, &cancel, 44, 0, None).unwrap();
        assert_eq!(mc, 1);
        assert!(!copied_dir.exists());
        assert!(mlast.unwrap().join("large_4mb.bin").is_file());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn fast_copy_respects_atomic_bool_cancellation() {
        let root = temp_root("vespera-copy-cancel");
        let src = root.join("payload.bin");
        let dst_dir = root.join("out");
        fs::create_dir_all(&dst_dir).unwrap();
        fs::write(&src, vec![0xABu8; 64 * 1024]).unwrap();

        let cancel = AtomicBool::new(true);
        let res = fast_paste_items(&[src], &dst_dir, false, &cancel, 7, 0, None);
        assert!(res.is_err());
        assert!(!dst_dir.join("payload.bin").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn fast_delete_parallel_unlink_reports_progress_and_respects_cancel() {
        let root = temp_root("fastdel");
        let victim = root.join("victim");
        let sub = victim.join("sub");
        fs::create_dir_all(&sub).unwrap();
        for i in 0..6 {
            fs::write(sub.join(format!("f_{i}.txt")), b"delete-me").unwrap();
        }

        // Cancelled delete leaves tree intact
        let cancel_yes = AtomicBool::new(true);
        assert!(fast_delete_items(std::slice::from_ref(&victim), &cancel_yes, 9, 0, None).is_err());
        assert!(victim.exists());

        // Root drive refusal
        assert!(fast_delete_items(&[PathBuf::from(r"C:\")], &AtomicBool::new(false), 10, 0, None).is_err());

        // Live parallel fast delete emits progress and removes whole tree
        let (tx, rx) = std::sync::mpsc::channel();
        let cancel_no = AtomicBool::new(false);
        let deleted = fast_delete_items(std::slice::from_ref(&victim), &cancel_no, 11, 0, Some(&tx)).unwrap();
        assert_eq!(deleted, 1);
        assert!(!victim.exists());

        let mut last_progress = None;
        let mut prev_files = 0usize;
        while let Ok(WorkerMsg::OpProgress {
            op_kind,
            files_done,
            files_total,
            ..
        }) = rx.try_recv()
        {
            assert_eq!(op_kind, FileOpKind::FastDelete);
            assert!(files_done >= prev_files);
            assert!(files_done <= files_total);
            prev_files = files_done;
            last_progress = Some((files_done, files_total));
        }
        let (fd, ft) = last_progress.unwrap();
        assert_eq!(ft, 8); // 6 files + 2 dirs (victim, sub)
        assert_eq!(fd, ft);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn compact_args_builder_and_saved_bytes_readout_formatting() {
        assert_eq!(
            build_compact_args(Path::new(r"D:\Games\Pack\"), true, Some(NtfsAlgo::Xpress8k)),
            vec!["/c", r"/s:D:\Games\Pack", "/exe:xpress8k"]
        );
        assert_eq!(
            build_compact_args(Path::new(r"D:\Games\Pack"), true, Some(NtfsAlgo::Lzx)),
            vec!["/c", r"/s:D:\Games\Pack", "/exe:lzx"]
        );
        assert_eq!(
            build_compact_args(Path::new(r"D:\Games\data.bin"), false, Some(NtfsAlgo::Xpress8k)),
            vec!["/c", "/exe:xpress8k", r"D:\Games\data.bin"]
        );
        assert_eq!(
            build_compact_args(Path::new(r"D:\Games\Pack"), true, None),
            vec!["/u", r"/s:D:\Games\Pack"]
        );
        assert_eq!(
            build_compact_args(Path::new(r"D:\Games\data.bin"), false, None),
            vec!["/u", r"D:\Games\data.bin"]
        );

        let before = (412.5 * 1024.0 * 1024.0) as u64;
        let after = 248 * 1024 * 1024;
        let summary = format_compact_summary(Some(NtfsAlgo::Xpress8k), before, after);
        assert_eq!(
            summary,
            "Compressed with XPRESS8K: 412.5 MB -> 248.0 MB (saved 164.5 MB, 39.9%)"
        );

        let uncompressed = format_compact_summary(None, after, before);
        assert_eq!(uncompressed, "Uncompressed: 248.0 MB -> 412.5 MB");

        // Smoke test GetCompressedFileSizeW on a real temp file
        let root = temp_root("compact-sz");
        let f = root.join("sample.dat");
        fs::write(&f, vec![0x11u8; 8192]).unwrap();
        let (bytes, files) = measure_compressed_bytes(std::slice::from_ref(&root), None);
        assert_eq!(files, 1);
        assert!(bytes >= 4096);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn spawn_worker_panic_posts_op_done_fallback() {
        let (tx, rx) = std::sync::mpsc::channel();
        let target = OpTarget {
            hwnd_raw: 0,
            tx: tx.clone(),
            op_id: 99,
            tab_id: 1,
            cancel: Arc::new(AtomicBool::new(false)),
        };
        let mut guard = OpDoneGuard::new(&target, PathBuf::from(r"C:\Temp"));
        spawn_worker("vf-panic-test", 0, tx, move || {
            if target.op_id == 99 {
                panic!("simulated worker panic");
            }
            guard.disarm();
            WorkerMsg::OpDone {
                op_id: 99,
                tab_id: 1,
                refresh_dir: PathBuf::from(r"C:\Temp"),
                old_path: None,
                reveal_path: None,
                deleted_paths: Vec::new(),
                message: String::new(),
                error: None,
            }
        });
        let msg = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        match msg {
            WorkerMsg::OpDone { op_id, error, .. } => {
                assert_eq!(op_id, 99);
                assert!(error.is_some());
            }
            other => panic!("expected OpDone fallback, got {other:?}"),
        }
    }

    #[test]
    fn hidden_attribute_filter_excludes_hidden_and_system_when_off() {
        assert!(should_include_entry(0x20, false)); // ARCHIVE
        assert!(!should_include_entry(FILE_ATTRIBUTE_HIDDEN.0, false));
        assert!(!should_include_entry(FILE_ATTRIBUTE_SYSTEM.0, false));
        assert!(!should_include_entry(
            FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0,
            false
        ));
        assert!(should_include_entry(FILE_ATTRIBUTE_HIDDEN.0, true));
        assert!(should_include_entry(FILE_ATTRIBUTE_SYSTEM.0, true));
    }

    #[test]
    fn recent_candidates_dedup_skip_unc_skip_missing_sort_desc_and_cap() {
        let candidates = vec![
            RecentCandidate {
                target: PathBuf::from(r"\\offline-nas\share\video.mp4"),
                lnk_mtime_local: 999,
            },
            RecentCandidate {
                target: PathBuf::from(r"C:\Missing\gone.txt"),
                lnk_mtime_local: 950,
            },
            RecentCandidate {
                target: PathBuf::from(r"c:\docs\REPORT.pdf"),
                lnk_mtime_local: 500,
            },
            RecentCandidate {
                target: PathBuf::from(r"C:\Docs\report.pdf"),
                lnk_mtime_local: 800,
            },
            RecentCandidate {
                target: PathBuf::from(r"D:\Projects\app"),
                lnk_mtime_local: 700,
            },
            RecentCandidate {
                target: PathBuf::from(r"D:\Notes\todo.md"),
                lnk_mtime_local: 600,
            },
        ];

        let items = build_recent_entries(candidates, 2, |p| {
            let key = path_cmp_key(p);
            if key == r"c:\docs\report.pdf" {
                Some(TargetProbe {
                    is_dir: false,
                    size: 1234,
                })
            } else if key == r"d:\projects\app" {
                Some(TargetProbe {
                    is_dir: true,
                    size: 0,
                })
            } else if key == r"d:\notes\todo.md" {
                Some(TargetProbe {
                    is_dir: false,
                    size: 55,
                })
            } else {
                None
            }
        });

        assert_eq!(items.len(), 2);
        assert_eq!(items[0].name, "report.pdf");
        assert_eq!(items[0].modified, 800);
        assert_eq!(items[1].name, "app");
        assert!(items[1].is_dir);
    }

    #[test]
    fn copy_path_formatting_terminal_dir_and_drop_effect_packing() {
        let formatted = format_copy_paths(&[
            PathBuf::from(r"C:\Users\Ahmed\a.txt"),
            PathBuf::from(r"\\?\D:\My Folder\b.png"),
        ]);
        assert_eq!(
            formatted,
            "\"C:\\Users\\Ahmed\\a.txt\"\r\n\"D:\\My Folder\\b.png\""
        );

        assert_eq!(sanitize_terminal_dir(Path::new(r"C:\")), r"C:\.");
        assert_eq!(sanitize_terminal_dir(Path::new(r"D:\Work\")), r"D:\Work");

        assert_eq!(unpack_drop_effect_is_cut(&pack_drop_effect_bytes(false)), Some(false));
        assert_eq!(unpack_drop_effect_is_cut(&pack_drop_effect_bytes(true)), Some(true));
        assert_eq!(unpack_drop_effect_is_cut(&[1, 2]), None);
    }
}
