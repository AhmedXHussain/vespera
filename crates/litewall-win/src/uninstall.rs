//! Native Win32 uninstaller invoked via `Vespera.exe --uninstall`.
//! Uses only standard Win32/COM APIs (zero `.cmd`, `.ps1`, `cmd.exe`,
//! `powershell.exe`, or `WScript.Shell` invocations) and always preserves user
//! data under `%LOCALAPPDATA%\Vespera`.

use crate::fileio::read_json;
use crate::paths;
use crate::startup_task;
use crate::strings::to_wide;
use litewall_core::{Error, Json, Result};
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, MAX_PATH, WPARAM};
use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_DELAY_UNTIL_REBOOT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile,
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, STGM_READ,
};
use windows::Win32::System::Registry::{
    RegDeleteKeyValueW, RegDeleteTreeW, RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ,
};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Programs, IShellLinkW, SHChangeNotify, SHGetKnownFolderPath,
    ShellLink, KF_FLAG_DEFAULT, SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SLGP_RAWPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, MessageBoxW, PostMessageW, IDYES, MB_ICONERROR,
    MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_YESNO, WM_CLOSE,
};

const PRODUCT_NAME: &str = litewall_core::VESPERA_PRODUCT_NAME;
const LEGACY_PRODUCT_NAME: &str = "Lite Wallpaper";
const APP_REG_KEY: &str = r"Software\Vespera";
const LEGACY_APP_REG_KEY: &str = r"Software\LiteWallpaper";
const UNINSTALL_REG_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Vespera";
const LEGACY_UNINSTALL_REG_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Lite Wallpaper";
const SHORTCUT_FILE: &str = "Vespera.lnk";
const LEGACY_SHORTCUT_FILE: &str = "Lite Wallpaper.lnk";
const LEGACY_SCRIPTS: [&str; 5] = [
    "Install.cmd",
    "Install.ps1",
    "Uninstall.cmd",
    "Uninstall.ps1",
    "StartupTask.ps1",
];
const EXTRA_INSTALL_FILES: [&str; 2] = ["package.json", "build-identity.json"];

/// Returns true only when `name` is a plain single filename segment without
/// directory separators, drive prefixes, traversal segments, or control chars.
pub fn is_safe_filename(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed != name || trimmed == "." || trimmed == ".." {
        return false;
    }
    if trimmed.contains(['\\', '/', ':', '\0']) || trimmed.chars().any(|c| c.is_control()) {
        return false;
    }
    Path::new(trimmed)
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n == trimmed)
}

/// Validates an installation `package.json` manifest and returns its verified
/// list of filename-only payload entries.
pub fn validate_uninstall_manifest(manifest: &Json) -> Result<Vec<String>> {
    if !matches!(
        manifest.str_field("product"),
        Some(PRODUCT_NAME) | Some(LEGACY_PRODUCT_NAME)
    ) {
        return Err(Error::new(
            "Run --uninstall from an installed Vespera folder.",
        ));
    }
    let Some(files) = manifest.array_field("files") else {
        return Err(Error::new("Install manifest is missing its files list."));
    };
    let mut names = Vec::with_capacity(files.len());
    for entry in files {
        let Some(name) = entry.str_field("name") else {
            return Err(Error::new("Install manifest contains an invalid entry."));
        };
        if !is_safe_filename(name) {
            return Err(Error::new(format!(
                "Install manifest contains an unsafe file name: {name}"
            )));
        }
        names.push(name.to_string());
    }
    Ok(names)
}

/// Computes the exact list of files inside `install_dir` safe to remove
/// immediately (skipping `self_exe`, which is scheduled for delete-on-reboot).
pub fn collect_safe_removal_paths(
    install_dir: &Path,
    manifest_files: &[String],
    self_exe: &Path,
) -> Vec<PathBuf> {
    let self_norm = normalize_path_key(self_exe);
    let mut out = Vec::new();
    let mut push_unique = |candidate: PathBuf| {
        let key = normalize_path_key(&candidate);
        if key == self_norm {
            return;
        }
        if !out.iter().any(|existing: &PathBuf| normalize_path_key(existing) == key) {
            out.push(candidate);
        }
    };
    for name in manifest_files {
        if is_safe_filename(name) {
            push_unique(install_dir.join(name));
        }
    }
    for name in EXTRA_INSTALL_FILES {
        push_unique(install_dir.join(name));
    }
    for name in LEGACY_SCRIPTS {
        push_unique(install_dir.join(name));
    }
    if let Ok(entries) = fs::read_dir(install_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if is_safe_filename(name_str)
                && name_str.to_ascii_lowercase().contains(".old-")
                && entry.path().is_file()
            {
                push_unique(entry.path());
            }
        }
    }
    out
}

fn normalize_path_key(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let trimmed = raw
        .strip_prefix(r"\\?\")
        .unwrap_or(&raw)
        .trim_end_matches(['\\', '/']);
    trimmed.to_ascii_lowercase()
}

fn show_msg(text: &str, flags: windows::Win32::UI::WindowsAndMessaging::MESSAGEBOX_STYLE) -> i32 {
    let title = to_wide("Vespera Uninstall");
    let body = to_wide(text);
    unsafe { MessageBoxW(None, PCWSTR(body.as_ptr()), PCWSTR(title.as_ptr()), flags).0 }
}

fn read_hkcu_string(subkey: &str, value_name: &str) -> Option<String> {
    let sub_w = to_wide(subkey);
    let val_w = to_wide(value_name);
    let mut buf = vec![0u16; 512];
    let mut size = (buf.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(sub_w.as_ptr()),
            PCWSTR(val_w.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast::<c_void>()),
            Some(&mut size),
        )
    };
    if status.0 != 0 || size < 2 {
        return None;
    }
    let units = (size as usize / 2).min(buf.len());
    let text = String::from_utf16_lossy(&buf[..units])
        .trim_end_matches('\0')
        .trim()
        .to_string();
    (!text.is_empty()).then_some(text)
}

fn process_image_path(pid: u32) -> Option<PathBuf> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if !ok || len == 0 {
            return None;
        }
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])))
    }
}

fn matching_windows_for_exe(target_exe: &Path, exclude_pid: u32) -> Vec<HWND> {
    struct Ctx {
        target_key: String,
        exclude_pid: u32,
        found: Vec<HWND>,
    }
    unsafe extern "system" fn cb(hwnd: HWND, lp: LPARAM) -> windows::core::BOOL {
        let ctx = &mut *(lp.0 as *mut Ctx);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == ctx.exclude_pid {
            return true.into();
        }
        if let Some(img) = process_image_path(pid) {
            if normalize_path_key(&img) == ctx.target_key {
                ctx.found.push(hwnd);
            }
        }
        true.into()
    }
    let mut ctx = Ctx {
        target_key: normalize_path_key(target_exe),
        exclude_pid,
        found: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM((&mut ctx as *mut Ctx) as isize));
    }
    ctx.found
}

fn close_other_studio_instances(exe_path: &Path) -> Result<()> {
    let own_pid = unsafe { GetCurrentProcessId() };
    let initial = matching_windows_for_exe(exe_path, own_pid);
    if initial.is_empty() {
        return Ok(());
    }
    for hwnd in initial {
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if matching_windows_for_exe(exe_path, own_pid).is_empty() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    Err(Error::new(
        "Close any open Vespera windows before uninstalling.",
    ))
}

fn runtime_process_running(runtime_names: &[&str]) -> bool {
    let mut pids = vec![0u32; 1024];
    loop {
        let mut needed = 0u32;
        let ok = unsafe {
            windows::Win32::System::ProcessStatus::EnumProcesses(
                pids.as_mut_ptr(),
                (pids.len() * std::mem::size_of::<u32>()) as u32,
                &mut needed,
            )
        }
        .is_ok();
        if !ok {
            return false;
        }
        let count = needed as usize / std::mem::size_of::<u32>();
        if count < pids.len() {
            for &pid in &pids[..count] {
                if pid == 0 {
                    continue;
                }
                if let Some(img) = process_image_path(pid) {
                    if let Some(name) = img.file_name().and_then(|n| n.to_str()) {
                        if runtime_names.iter().any(|r| name.eq_ignore_ascii_case(r)) {
                            return true;
                        }
                    }
                }
            }
            return false;
        }
        if pids.len() >= 16384 {
            return false;
        }
        pids.resize(pids.len() * 2, 0);
    }
}

fn stop_running_runtime(install_dir: &Path) -> Result<()> {
    const OLD_NAMES: [&str; 3] = [
        litewall_core::VESPERA_ENGINE_EXE,
        "LiteWallpaper.Runtime.exe",
        "LiteWallpaperRuntime.exe",
    ];
    let running = || {
        crate::ipc::local_identity().is_ok_and(|id| crate::ipc::pipe_present(&id))
            || runtime_process_running(&OLD_NAMES)
    };
    if !running() {
        return Ok(());
    }
    let runtime_exe = [
        litewall_core::VESPERA_UI_EXE,
        litewall_core::VESPERA_ENGINE_EXE,
        "LiteWallpaper.Runtime.exe",
        "LiteWallpaperRuntime.exe",
    ]
    .into_iter()
    .map(|name| install_dir.join(name))
    .find(|p| p.is_file())
    .ok_or_else(|| Error::new("Stop/restore the active wallpaper before uninstalling."))?;
    let mut child = Command::new(&runtime_exe)
        .arg("--restore")
        .current_dir(install_dir)
        .spawn()
        .map_err(|e| Error::new(format!("Could not stop runtime: {e}")))?;
    let deadline = Instant::now() + Duration::from_secs(15);
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(120));
            }
            Ok(None) => {
                let _ = child.kill();
                return Err(Error::new(
                    "Timed out waiting for runtime to restore desktop.",
                ));
            }
            Err(e) => return Err(Error::new(format!("Failed waiting for runtime: {e}"))),
        }
    };
    if !status.success() {
        return Err(Error::new(
            "Stop/restore the active wallpaper before uninstalling.",
        ));
    }
    let exit_deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < exit_deadline {
        if !running() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    Err(Error::new("Runtime is still running; try again shortly."))
}

fn check_restore_journal_empty(data_dir: &Path) -> Result<()> {
    let journal = data_dir.join("static-restore.json");
    if !journal.is_file() {
        return Ok(());
    }
    let Ok(json) = read_json(&journal, crate::fileio::MESSAGE_LIMIT) else {
        return Ok(());
    };
    let non_empty = match json {
        Json::Array(ref items) => !items.is_empty(),
        Json::Object(ref map) => !map.is_empty(),
        _ => false,
    };
    if non_empty {
        return Err(Error::new(
            "Reconnect displays and complete Restore before uninstalling.",
        ));
    }
    Ok(())
}

struct ComGuard {
    initialized: bool,
}

impl ComGuard {
    fn new() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        Self {
            initialized: hr.is_ok(),
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.initialized {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

fn known_folder_path(id: &windows::core::GUID) -> Option<PathBuf> {
    unsafe {
        let raw = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let s = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0.cast()));
        s.map(PathBuf::from)
    }
}

fn shortcut_target_matches(lnk_path: &Path, expected_exe: &Path) -> bool {
    let Ok(link) = (unsafe { CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER) })
    else {
        return false;
    };
    let Ok(persist) = link.cast::<IPersistFile>() else {
        return false;
    };
    let lnk_w = to_wide(&lnk_path.to_string_lossy());
    if unsafe { persist.Load(PCWSTR(lnk_w.as_ptr()), STGM_READ) }.is_err() {
        return false;
    }
    let mut target = [0u16; MAX_PATH as usize];
    if unsafe { link.GetPath(&mut target, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32) }.is_err() {
        return false;
    }
    let len = target.iter().position(|&c| c == 0).unwrap_or(target.len());
    if len == 0 {
        return false;
    }
    let actual = PathBuf::from(String::from_utf16_lossy(&target[..len]));
    normalize_path_key(&actual) == normalize_path_key(expected_exe)
}

fn remove_owned_shortcuts(exe_path: &Path) {
    let _com = ComGuard::new();
    for folder in [&FOLDERID_Programs, &FOLDERID_Desktop] {
        if let Some(dir) = known_folder_path(folder) {
            for name in [SHORTCUT_FILE, LEGACY_SHORTCUT_FILE] {
                let lnk = dir.join(name);
                if lnk.is_file() && shortcut_target_matches(&lnk, exe_path) {
                    let _ = fs::remove_file(&lnk);
                }
            }
        }
    }
}

fn remove_owned_registry(install_dir: &Path) {
    let dir_key = normalize_path_key(install_dir);
    for app_key in [APP_REG_KEY, LEGACY_APP_REG_KEY] {
        if let Some(reg_path) = read_hkcu_string(app_key, "InstallPath") {
            if normalize_path_key(Path::new(&reg_path)) == dir_key {
                let key_w = to_wide(app_key);
                let val_w = to_wide("InstallPath");
                unsafe {
                    let _ = RegDeleteKeyValueW(
                        HKEY_CURRENT_USER,
                        PCWSTR(key_w.as_ptr()),
                        PCWSTR(val_w.as_ptr()),
                    );
                }
            }
        }
    }
    for uninst_key in [UNINSTALL_REG_KEY, LEGACY_UNINSTALL_REG_KEY] {
        let remove_uninstall = match read_hkcu_string(uninst_key, "InstallLocation") {
            Some(loc) => normalize_path_key(Path::new(&loc)) == dir_key,
            None => matches!(
                read_hkcu_string(uninst_key, "DisplayName").as_deref(),
                Some(PRODUCT_NAME) | Some(LEGACY_PRODUCT_NAME)
            ),
        };
        if remove_uninstall {
            let key_w = to_wide(uninst_key);
            unsafe {
                let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(key_w.as_ptr()));
            }
        }
    }
}

fn schedule_delete_on_reboot(path: &Path) {
    let w = to_wide(&path.to_string_lossy());
    unsafe {
        let _ = MoveFileExW(PCWSTR(w.as_ptr()), None, MOVEFILE_DELAY_UNTIL_REBOOT);
    }
}

fn dir_contains_only_file(dir: &Path, target_file: &Path) -> bool {
    let target_key = normalize_path_key(target_file);
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    let mut saw_target = false;
    for entry in entries {
        let Ok(e) = entry else {
            return false;
        };
        if normalize_path_key(&e.path()) == target_key {
            saw_target = true;
        } else {
            return false;
        }
    }
    saw_target
}

fn perform_uninstall(quiet: bool) -> Result<i32> {
    let exe_path =
        std::env::current_exe().map_err(|e| Error::new(format!("Cannot locate executable: {e}")))?;
    let install_dir = exe_path
        .parent()
        .ok_or_else(|| Error::new("Cannot resolve installation folder."))?
        .to_path_buf();
    let manifest_path = install_dir.join("package.json");
    if !manifest_path.is_file() {
        return Err(Error::new(
            "Run --uninstall from an installed Vespera folder containing package.json.",
        ));
    }
    let manifest = read_json(&manifest_path, crate::fileio::MESSAGE_LIMIT)?;
    let manifest_files = validate_uninstall_manifest(&manifest)?;

    if !quiet {
        let choice = show_msg(
            "Uninstall Vespera?\n\nYour library, playlists, widgets, and saved settings in %LOCALAPPDATA%\\Vespera will be preserved.",
            MB_YESNO | MB_ICONQUESTION,
        );
        if choice != IDYES.0 {
            return Ok(0);
        }
    }

    let _ = Command::new(&exe_path).arg("--quit").status();
    stop_running_runtime(&install_dir)?;
    close_other_studio_instances(&exe_path)?;

    let data_dir = paths::data_directory()?;
    check_restore_journal_empty(&data_dir)?;

    let runtime_exe = [
        litewall_core::VESPERA_UI_EXE,
        litewall_core::VESPERA_ENGINE_EXE,
        "LiteWallpaper.Runtime.exe",
    ]
    .into_iter()
    .map(|name| install_dir.join(name))
    .find(|p| p.is_file())
    .unwrap_or_else(|| install_dir.join(litewall_core::VESPERA_UI_EXE));
    let _ = startup_task::configure_startup_task(false, &runtime_exe);

    if crate::lock_service::query_service_status().installed {
        let _ = crate::lock_service::uninstall_service_elevated(&install_dir);
    }

    let welcome_state = data_dir.join("welcome-state.json");
    if welcome_state.is_file() {
        let _ = fs::remove_file(&welcome_state);
    }

    remove_owned_shortcuts(&exe_path);
    remove_owned_registry(&install_dir);

    for path in collect_safe_removal_paths(&install_dir, &manifest_files, &exe_path) {
        if path.is_file() {
            let _ = fs::remove_file(&path);
        }
    }

    // Schedule the currently executing Studio binary (and empty install folder) for removal.
    schedule_delete_on_reboot(&exe_path);
    if dir_contains_only_file(&install_dir, &exe_path) {
        schedule_delete_on_reboot(&install_dir);
    }

    unsafe {
        SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
    }

    if !quiet {
        show_msg(
            "Vespera has been uninstalled.\n\nYour library, playlists, widgets, and settings in %LOCALAPPDATA%\\Vespera were preserved. The main executable finishes removing on restart.",
            MB_OK | MB_ICONINFORMATION,
        );
    }
    Ok(0)
}

/// Runs the native per-user uninstaller. Shows clean Win32 dialogs unless `quiet` is true.
pub fn run_uninstall(quiet: bool) -> Result<i32> {
    let result = perform_uninstall(quiet);
    if let Err(ref err) = result {
        if !quiet {
            show_msg(&err.to_string(), MB_OK | MB_ICONERROR);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_filename_rejects_traversal_and_paths() {
        assert!(is_safe_filename("Vespera.exe"));
        assert!(is_safe_filename("package.json"));
        assert!(!is_safe_filename(""));
        assert!(!is_safe_filename("."));
        assert!(!is_safe_filename(".."));
        assert!(!is_safe_filename("../evil.exe"));
        assert!(!is_safe_filename(r"sub\file.exe"));
        assert!(!is_safe_filename("C:file.exe"));
        assert!(!is_safe_filename(" bad.exe"));
    }

    #[test]
    fn validate_manifest_checks_product_and_entry_safety() {
        let ok_vespera = Json::parse(
            r#"{"product":"Vespera","files":[{"name":"Vespera.exe"},{"name":"Vespera.Engine.exe"}]}"#,
        )
        .unwrap();
        assert_eq!(
            validate_uninstall_manifest(&ok_vespera).unwrap(),
            vec!["Vespera.exe", "Vespera.Engine.exe"]
        );

        let ok = Json::parse(
            r#"{"product":"Lite Wallpaper","files":[{"name":"LiteWallpaper.exe"},{"name":"LiteWallpaper.Runtime.exe"}]}"#,
        )
        .unwrap();
        assert_eq!(
            validate_uninstall_manifest(&ok).unwrap(),
            vec!["LiteWallpaper.exe", "LiteWallpaper.Runtime.exe"]
        );

        let wrong_product =
            Json::parse(r#"{"product":"Other App","files":[{"name":"a.exe"}]}"#).unwrap();
        assert!(validate_uninstall_manifest(&wrong_product).is_err());

        let traversal =
            Json::parse(r#"{"product":"Lite Wallpaper","files":[{"name":"../a.exe"}]}"#).unwrap();
        assert!(validate_uninstall_manifest(&traversal).is_err());
    }

    #[test]
    fn collect_safe_removal_paths_skips_self_and_includes_legacy_scripts() {
        let tmp = std::env::temp_dir().join(format!(
            "lw-uninstall-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let self_exe = tmp.join("Vespera.exe");
        let rt_exe = tmp.join("Vespera.Engine.exe");
        let old_file = tmp.join("Vespera.Engine.exe.old-123");
        fs::write(&self_exe, b"ui").unwrap();
        fs::write(&rt_exe, b"rt").unwrap();
        fs::write(&old_file, b"old").unwrap();

        let list = collect_safe_removal_paths(
            &tmp,
            &[
                "Vespera.exe".into(),
                "Vespera.Engine.exe".into(),
                "../escape.exe".into(),
            ],
            &self_exe,
        );
        assert!(!list.iter().any(|p| p == &self_exe));
        assert!(list.iter().any(|p| p == &rt_exe));
        assert!(list.iter().any(|p| p == &old_file));
        assert!(list.iter().any(|p| p == &tmp.join("package.json")));
        assert!(list.iter().any(|p| p == &tmp.join("Uninstall.cmd")));
        assert!(!list.iter().any(|p| p.to_string_lossy().contains("escape")));
        assert!(!dir_contains_only_file(&tmp, &self_exe));

        for p in list {
            let _ = fs::remove_file(p);
        }
        assert!(dir_contains_only_file(&tmp, &self_exe));
        let _ = fs::remove_dir_all(&tmp);
    }
}
