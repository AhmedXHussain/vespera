use crate::error::{hr, require, win32_error};
use crate::handles::OwnedHandle;
use crate::strings::{eq_ignore_case, to_utf8_lossy, to_wide};
use litewall_core::{
    Config, Error, Json, Result, VESPERA_DATA_DIR_NAME, VESPERA_ENGINE_EXE,
    VESPERA_LEGACY_DATA_DIR_NAME,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use windows::Win32::Foundation::{HANDLE, MAX_PATH};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, GetFinalPathNameByHandleW, MoveFileExW, CREATE_NEW, FILE_ATTRIBUTE_TEMPORARY,
    FILE_FLAG_DELETE_ON_CLOSE, MOVEFILE_WRITE_THROUGH,
};
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::UI::Shell::{FOLDERID_Pictures, SHGetKnownFolderPath, KF_FLAG_CREATE};

static DATA_DIRECTORY: OnceLock<std::result::Result<PathBuf, String>> = OnceLock::new();

const MIGRATION_SENTINEL: &str = ".migrated-from-litewallpaper";
const MIGRATION_REWRITE_JSON_FILES: &[&str] = &[
    "config.json",
    "selection.json",
    "static-restore.json",
    "recent.json",
    "Library/library.json",
    "playlists.json",
    "widgets.json",
    "welcome-state.json",
];

fn local_app_data_dir() -> Result<PathBuf> {
    let mut buffer = vec![0u16; 32768];
    let name = to_wide("LOCALAPPDATA");
    let size = unsafe {
        windows::Win32::System::Environment::GetEnvironmentVariableW(
            windows::core::PCWSTR(name.as_ptr()),
            Some(&mut buffer),
        )
    };
    require(size != 0 && size < buffer.len() as u32, "LOCALAPPDATA")?;
    buffer.truncate(size as usize);
    Ok(PathBuf::from(String::from_utf16_lossy(&buffer)))
}

fn init_data_directory() -> Result<PathBuf> {
    // An unrelated MSIX host can redirect AppData writes into its private cache.
    // Logon is unpackaged and cannot see that restore state. This application
    // must never create a second, silently virtualized state store.
    let mut length = 0u32;
    let package = unsafe {
        windows::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName(&mut length, None)
    };
    const APPMODEL_ERROR_NO_PACKAGE: u32 = 15700;
    if package.0 != APPMODEL_ERROR_NO_PACKAGE {
        return Err(Error::new(
            "Launch installed Vespera from Windows outside another app package",
        ));
    }
    let local = local_app_data_dir()?;
    let result = local.join(VESPERA_DATA_DIR_NAME);
    std::fs::create_dir_all(&result)
        .map_err(|_| win32_error("Restore directory", crate::error::last_error()))?;
    // Directories can resolve normally while new files are redirected. A
    // bounded, delete-on-close probe verifies where restore writes would land.
    let probe = result.join(format!(".restore-store-check-{}", unsafe {
        windows::Win32::System::Threading::GetCurrentProcessId()
    }));
    let wide_probe = to_wide(&probe.to_string_lossy());
    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const DELETE_ACCESS: u32 = 0x10000;
    const GENERIC_WRITE_ACCESS: u32 = 0x4000_0000;
    let probe_handle = hr(
        unsafe {
            CreateFileW(
                windows::core::PCWSTR(wide_probe.as_ptr()),
                FILE_READ_ATTRIBUTES | DELETE_ACCESS | GENERIC_WRITE_ACCESS,
                windows::Win32::Storage::FileSystem::FILE_SHARE_READ
                    | windows::Win32::Storage::FileSystem::FILE_SHARE_WRITE
                    | windows::Win32::Storage::FileSystem::FILE_SHARE_DELETE,
                None,
                CREATE_NEW,
                FILE_ATTRIBUTE_TEMPORARY | FILE_FLAG_DELETE_ON_CLOSE,
                None,
            )
        },
        "Restore directory identity",
    )?;
    let probe_handle =
        OwnedHandle::new(probe_handle).ok_or_else(|| Error::new("Restore directory identity"))?;
    let mut final_path = vec![0u16; 32768];
    let final_size = unsafe {
        GetFinalPathNameByHandleW(
            probe_handle.get(),
            &mut final_path,
            windows::Win32::Storage::FileSystem::GETFINALPATHNAMEBYHANDLE_FLAGS(
                windows::Win32::Storage::FileSystem::FILE_NAME_NORMALIZED.0
                    | windows::Win32::Storage::FileSystem::VOLUME_NAME_DOS.0,
            ),
        )
    };
    require(
        final_size != 0 && (final_size as usize) < final_path.len(),
        "Resolved restore directory",
    )?;
    final_path.truncate(final_size as usize);
    let mut actual = to_utf8_lossy(&final_path);
    if let Some(stripped) = actual.strip_prefix(r"\\?\") {
        actual = stripped.to_string();
    }
    let expected =
        std::path::absolute(&probe).map_err(|_| Error::new("Resolved restore directory"))?;
    if !eq_ignore_case(&actual, &expected.to_string_lossy()) {
        return Err(Error::new(
            "Restore directory is redirected; launch Vespera from Windows File Explorer",
        ));
    }
    // One-time idempotent migration from %LOCALAPPDATA%\LiteWallpaper -> %LOCALAPPDATA%\Vespera.
    let legacy_lw = local.join(VESPERA_LEGACY_DATA_DIR_NAME);
    if let Err(err) = migrate_legacy_data_dir(&legacy_lw, &result) {
        let _ = err;
    }
    // Migrate a valid QuietWall config once if no config exists yet; leave historical data intact.
    let legacy_qw = local.join("QuietWall").join("config.json");
    let config = result.join("config.json");
    if !config.is_file() && legacy_qw.is_file() {
        let migrated = crate::fileio::read_json(&legacy_qw, crate::fileio::MESSAGE_LIMIT)
            .and_then(|value| Config::parse(&value))
            .and_then(|value| crate::fileio::write_json(&config, &value.json()));
        let _ = migrated;
    }
    Ok(result)
}

/// Idempotently migrates `%LOCALAPPDATA%\LiteWallpaper` into `%LOCALAPPDATA%\Vespera`
/// without overwriting any existing files in `Vespera`, rewriting internal
/// `%LOCALAPPDATA%\LiteWallpaper\` references inside migrated JSON state files,
/// and keeping the legacy directory intact as a rollback copy.
pub fn ensure_migrated() -> Result<()> {
    let local = local_app_data_dir()?;
    let src = local.join(VESPERA_LEGACY_DATA_DIR_NAME);
    let dst = local.join(VESPERA_DATA_DIR_NAME);
    migrate_legacy_data_dir(&src, &dst)
}

fn atomic_write_new_bytes(dst: &Path, bytes: &[u8]) -> Result<bool> {
    if dst.symlink_metadata().is_ok() {
        return Ok(false);
    }
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| Error::new(format!("create parent {}: {e}", parent.display())))?;
    }
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    let pid = std::process::id();
    let mut tmp_os = dst.as_os_str().to_owned();
    tmp_os.push(format!(".migrating.{pid}.{seq}.tmp"));
    let tmp = PathBuf::from(tmp_os);
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| Error::new(format!("create temp {}: {e}", tmp.display())))?;
        if let Err(e) = f.write_all(bytes).and_then(|_| f.flush()) {
            let _ = std::fs::remove_file(&tmp);
            return Err(Error::new(format!("write temp {}: {e}", tmp.display())));
        }
    }
    let tmp_w = to_wide(&tmp.to_string_lossy());
    let dst_w = to_wide(&dst.to_string_lossy());
    let moved = unsafe {
        MoveFileExW(
            windows::core::PCWSTR(tmp_w.as_ptr()),
            windows::core::PCWSTR(dst_w.as_ptr()),
            MOVEFILE_WRITE_THROUGH,
        )
    };
    match moved {
        Ok(()) => Ok(true),
        Err(_) => {
            let _ = std::fs::remove_file(&tmp);
            if dst.symlink_metadata().is_ok() {
                Ok(false)
            } else {
                Err(win32_error("move migrated file", crate::error::last_error()))
            }
        }
    }
}

fn copy_missing_tree(
    src_root: &Path,
    dst_root: &Path,
    rel: &Path,
    copied_rel_paths: &mut Vec<String>,
) -> Result<()> {
    let src_dir = if rel.as_os_str().is_empty() {
        src_root.to_path_buf()
    } else {
        src_root.join(rel)
    };
    let dst_dir = if rel.as_os_str().is_empty() {
        dst_root.to_path_buf()
    } else {
        dst_root.join(rel)
    };
    std::fs::create_dir_all(&dst_dir)
        .map_err(|e| Error::new(format!("create dir {}: {e}", dst_dir.display())))?;
    let entries = std::fs::read_dir(&src_dir)
        .map_err(|e| Error::new(format!("read dir {}: {e}", src_dir.display())))?;
    for entry in entries {
        let entry = match entry {
            Ok(v) => v,
            Err(_) => continue,
        };
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy();
        if name.starts_with(".restore-store-check-")
            || name.ends_with(".pending")
            || name.contains(".migrating.")
            || name == MIGRATION_SENTINEL
        {
            continue;
        }
        let child_rel = if rel.as_os_str().is_empty() {
            PathBuf::from(&file_name)
        } else {
            rel.join(&file_name)
        };
        let ft = match entry.file_type() {
            Ok(ft) => ft,
            Err(_) => continue,
        };
        if ft.is_dir() {
            copy_missing_tree(src_root, dst_root, &child_rel, copied_rel_paths)?;
        } else if ft.is_file() {
            let dst_file = dst_root.join(&child_rel);
            if dst_file.symlink_metadata().is_ok() {
                continue;
            }
            let src_file = entry.path();
            let bytes = std::fs::read(&src_file)
                .map_err(|e| Error::new(format!("read {}: {e}", src_file.display())))?;
            if atomic_write_new_bytes(&dst_file, &bytes)? {
                copied_rel_paths.push(child_rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    Ok(())
}

fn strip_unc_prefix(s: &str) -> &str {
    s.strip_prefix(r"\\?\")
        .or_else(|| s.strip_prefix("//?/"))
        .unwrap_or(s)
}

fn rewrite_legacy_path_value(value: &str, src_clean: &str, dst: &Path) -> Option<String> {
    let trimmed = strip_unc_prefix(value);
    let src_bytes = src_clean.as_bytes();
    let val_bytes = trimmed.as_bytes();
    if val_bytes.len() <= src_bytes.len() {
        return None;
    }
    for i in 0..src_bytes.len() {
        let a = src_bytes[i];
        let b = val_bytes[i];
        let sep_eq = (a == b'\\' || a == b'/') && (b == b'\\' || b == b'/');
        if !sep_eq && !a.eq_ignore_ascii_case(&b) {
            return None;
        }
    }
    let sep = val_bytes[src_bytes.len()];
    if sep != b'\\' && sep != b'/' {
        return None;
    }
    let tail = &trimmed[src_bytes.len() + 1..];
    if tail.is_empty() {
        return None;
    }
    let mut candidate = dst.to_path_buf();
    for part in tail.split(['\\', '/']).filter(|p| !p.is_empty()) {
        candidate.push(part);
    }
    if !candidate.exists() {
        return None;
    }
    let dst_str = strip_unc_prefix(&dst.to_string_lossy()).trim_end_matches(['\\', '/']).to_string();
    let rewritten = if sep == b'/' {
        format!("{}/{}", dst_str.replace('\\', "/"), tail.replace('\\', "/"))
    } else {
        format!("{}\\{}", dst_str.replace('/', "\\"), tail.replace('/', "\\"))
    };
    Some(rewritten)
}

fn rewrite_json_paths(node: &mut Json, src_clean: &str, dst: &Path) -> bool {
    let mut changed = false;
    match node {
        Json::String(s) => {
            if let Some(updated) = rewrite_legacy_path_value(s, src_clean, dst) {
                *s = updated;
                changed = true;
            }
        }
        Json::Array(items) => {
            for item in items {
                if rewrite_json_paths(item, src_clean, dst) {
                    changed = true;
                }
            }
        }
        Json::Object(map) => {
            for val in map.values_mut() {
                if rewrite_json_paths(val, src_clean, dst) {
                    changed = true;
                }
            }
        }
        _ => {}
    }
    changed
}

pub(crate) fn migrate_legacy_data_dir(src: &Path, dst: &Path) -> Result<()> {
    let sentinel = dst.join(MIGRATION_SENTINEL);
    if sentinel.exists() || !src.is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(dst)
        .map_err(|e| Error::new(format!("create migration dir {}: {e}", dst.display())))?;

    let mut copied_rel_paths = Vec::new();
    copy_missing_tree(src, dst, Path::new(""), &mut copied_rel_paths)?;

    let src_clean = strip_unc_prefix(&src.to_string_lossy())
        .trim_end_matches(['\\', '/'])
        .to_string();
    for rel in MIGRATION_REWRITE_JSON_FILES {
        let was_copied = copied_rel_paths
            .iter()
            .any(|c| c.eq_ignore_ascii_case(rel));
        if !was_copied {
            continue;
        }
        let target = dst.join(rel.replace('/', "\\"));
        if !target.is_file() {
            continue;
        }
        if let Ok(mut doc) = crate::fileio::read_json(&target, crate::fileio::MESSAGE_LIMIT) {
            if rewrite_json_paths(&mut doc, &src_clean, dst) {
                crate::fileio::write_json(&target, &doc)?;
            }
        }
    }

    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut marker = Json::object();
    marker.set("migrated_at_unix", now_unix as f64);
    marker.set("source", src.to_string_lossy().to_string());
    let _ = atomic_write_new_bytes(&sentinel, marker.dump().as_bytes())?;
    Ok(())
}

pub fn data_directory() -> Result<PathBuf> {
    let cached =
        DATA_DIRECTORY.get_or_init(|| init_data_directory().map_err(|error| error.to_string()));
    match cached {
        Ok(path) => Ok(path.clone()),
        Err(error) => Err(Error::new(error.clone())),
    }
}

pub fn legacy_poster_directory() -> Option<PathBuf> {
    known_folder_pictures()
        .ok()
        .map(|path| path.join(VESPERA_LEGACY_DATA_DIR_NAME))
}

pub fn poster_directory() -> Result<PathBuf> {
    match data_directory() {
        Ok(path) => Ok(path.join("posters")),
        Err(_) => known_folder_pictures().map(|path| path.join(VESPERA_DATA_DIR_NAME)),
    }
}

fn known_folder_pictures() -> Result<PathBuf> {
    let raw = hr(
        unsafe { SHGetKnownFolderPath(&FOLDERID_Pictures, KF_FLAG_CREATE, None) },
        "Pictures folder",
    )?;
    let path = if raw.0.is_null() {
        PathBuf::new()
    } else {
        let mut length = 0usize;
        while unsafe { *raw.0.add(length) } != 0 {
            length += 1;
        }
        let slice = unsafe { std::slice::from_raw_parts(raw.0, length) };
        PathBuf::from(String::from_utf16_lossy(slice))
    };
    unsafe {
        windows::Win32::System::Com::CoTaskMemFree(Some(raw.0 as *const _));
    }
    Ok(path)
}

pub fn final_path(path: &Path) -> Result<String> {
    let wide = to_wide(&path.to_string_lossy());
    let handle = hr(
        unsafe {
            CreateFileW(
                windows::core::PCWSTR(wide.as_ptr()),
                windows::Win32::Storage::FileSystem::FILE_READ_ATTRIBUTES.0,
                windows::Win32::Storage::FileSystem::FILE_SHARE_READ
                    | windows::Win32::Storage::FileSystem::FILE_SHARE_WRITE
                    | windows::Win32::Storage::FileSystem::FILE_SHARE_DELETE,
                None,
                windows::Win32::Storage::FileSystem::OPEN_EXISTING,
                windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL,
                None,
            )
        },
        "open final path",
    )?;
    let handle = OwnedHandle::new(handle).ok_or_else(|| Error::new("open final path"))?;
    let mut buffer = vec![0u16; 32768];
    let length = unsafe {
        GetFinalPathNameByHandleW(
            handle.get(),
            &mut buffer,
            windows::Win32::Storage::FileSystem::GETFINALPATHNAMEBYHANDLE_FLAGS(
                windows::Win32::Storage::FileSystem::FILE_NAME_NORMALIZED.0
                    | windows::Win32::Storage::FileSystem::VOLUME_NAME_DOS.0,
            ),
        )
    };
    if length == 0 || length as usize >= buffer.len() {
        return Err(Error::new("Resolved restore directory"));
    }
    buffer.truncate(length as usize);
    Ok(to_utf8_lossy(&buffer))
}

pub fn executable() -> Result<PathBuf> {
    let mut buffer = vec![0u16; 32768];
    let length = unsafe { GetModuleFileNameW(None, &mut buffer) };
    require(
        length != 0 && (length as usize) < buffer.len(),
        "Runtime location",
    )?;
    buffer.truncate(length as usize);
    Ok(PathBuf::from(String::from_utf16_lossy(&buffer)))
}

pub fn sibling_runtime() -> Result<PathBuf> {
    let exe = executable()?;
    let dir = exe
        .parent()
        .ok_or_else(|| Error::new("Runtime directory missing"))?;
    for name in [
        litewall_core::VESPERA_UI_EXE,
        VESPERA_ENGINE_EXE,
        "LiteWallpaper.Runtime.exe",
        "LiteWallpaperRuntime.exe",
    ] {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Ok(exe)
}

pub fn absolute(path: &Path) -> Result<PathBuf> {
    std::path::absolute(path).map_err(|error| Error::new(format!("absolute path: {error}")))
}

pub fn quote(value: &str) -> String {
    let mut result = String::from("\"");
    let mut slashes = 0usize;
    for c in value.chars() {
        if c == '\\' {
            slashes += 1;
            continue;
        }
        if c == '"' {
            result.push_str(&"\\".repeat(slashes * 2 + 1));
        } else {
            result.push_str(&"\\".repeat(slashes));
        }
        slashes = 0;
        result.push(c);
    }
    result.push_str(&"\\".repeat(slashes * 2));
    result.push('"');
    result
}

pub fn is_regular_file(path: &Path) -> bool {
    path.is_file()
}

pub fn exists(path: &Path) -> bool {
    path.exists()
}

pub fn file_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|value| value.to_string_lossy().to_string())
        .unwrap_or_default()
}

pub fn remove(path: &Path) -> bool {
    std::fs::remove_file(path).is_ok()
}

pub fn known_path_from_utf16(value: &[u16]) -> String {
    to_utf8_lossy(value)
}

pub fn max_path() -> usize {
    MAX_PATH as usize
}

pub fn invalid_handle(handle: HANDLE) -> bool {
    handle.0.is_null() || handle.0 as isize == -1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "vespera-paths-test-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn migration_preserves_existing_vespera_files_rewrites_internal_paths_and_is_idempotent() {
        let root = temp_root("migrate");
        let src = root.join("LiteWallpaper");
        let dst = root.join("Vespera");
        std::fs::create_dir_all(src.join("posters")).unwrap();
        std::fs::create_dir_all(src.join("Library")).unwrap();
        std::fs::create_dir_all(dst.join("stash")).unwrap();

        // Pre-existing Vespera files must remain 100% untouched.
        std::fs::write(dst.join("config.toml"), "existing_vespera_toml = true\n").unwrap();
        std::fs::write(dst.join("stash.json"), r#"{"keep":true}"#).unwrap();
        std::fs::write(dst.join("habits.json"), r#"{"habits":1}"#).unwrap();
        std::fs::write(dst.join("screen.json"), r#"{"screen":1}"#).unwrap();
        std::fs::write(dst.join("update.json"), r#"{"update":1}"#).unwrap();
        std::fs::write(dst.join("taskbar.txt"), "tiles").unwrap();
        std::fs::write(dst.join("stash").join("item.bin"), b"stash-keep").unwrap();

        // Also put a conflicting file in src to verify dst wins without overwrite.
        std::fs::write(src.join("stash.json"), r#"{"keep":false}"#).unwrap();
        std::fs::write(src.join("posters").join("poster-1.png"), b"PNGDATA").unwrap();
        std::fs::write(src.join("widgets.json"), r#"{"widgets":["github_heatmap"]}"#).unwrap();
        std::fs::write(src.join("welcome-state.json"), r#"{"completed":true}"#).unwrap();

        let src_poster = src.join("posters").join("poster-1.png");
        let missing_poster = src.join("posters").join("missing.png");
        let external_media = r"D:\PC Resahpe\LiteWallpaper\wallpapers\nebula.mp4";
        let mut cfg = Json::object();
        cfg.set("poster", src_poster.to_string_lossy().to_string());
        cfg.set("missing", missing_poster.to_string_lossy().to_string());
        cfg.set("media", external_media);
        std::fs::write(src.join("config.json"), cfg.dump()).unwrap();

        let mut lib = Json::object();
        lib.set("thumb", src_poster.to_string_lossy().replace('\\', "/"));
        lib.set("external", external_media);
        std::fs::write(src.join("Library").join("library.json"), lib.dump()).unwrap();

        migrate_legacy_data_dir(&src, &dst).expect("first migration succeeds");

        // Sentinel written only after success; legacy dir left intact.
        assert!(dst.join(MIGRATION_SENTINEL).is_file());
        assert!(src.join("config.json").is_file());

        // Existing Vespera files untouched.
        assert_eq!(
            std::fs::read_to_string(dst.join("config.toml")).unwrap(),
            "existing_vespera_toml = true\n"
        );
        assert_eq!(
            std::fs::read_to_string(dst.join("stash.json")).unwrap(),
            r#"{"keep":true}"#
        );
        assert_eq!(
            std::fs::read(dst.join("stash").join("item.bin")).unwrap(),
            b"stash-keep"
        );

        // Migrated files copied and internal paths rewritten only when target exists.
        assert_eq!(
            std::fs::read(dst.join("posters").join("poster-1.png")).unwrap(),
            b"PNGDATA"
        );
        let migrated_cfg =
            crate::fileio::read_json(&dst.join("config.json"), crate::fileio::MESSAGE_LIMIT)
                .unwrap();
        let expected_poster = dst.join("posters").join("poster-1.png");
        assert_eq!(
            migrated_cfg.str_field("poster").unwrap(),
            expected_poster.to_string_lossy()
        );
        assert_eq!(
            migrated_cfg.str_field("missing").unwrap(),
            missing_poster.to_string_lossy()
        );
        assert_eq!(migrated_cfg.str_field("media").unwrap(), external_media);

        let migrated_lib = crate::fileio::read_json(
            &dst.join("Library").join("library.json"),
            crate::fileio::MESSAGE_LIMIT,
        )
        .unwrap();
        assert_eq!(
            migrated_lib.str_field("thumb").unwrap(),
            expected_poster.to_string_lossy().replace('\\', "/")
        );
        assert_eq!(migrated_lib.str_field("external").unwrap(), external_media);

        // Idempotency: adding a new file in src after sentinel is a no-op.
        std::fs::write(src.join("later.json"), r#"{"later":true}"#).unwrap();
        migrate_legacy_data_dir(&src, &dst).expect("second migration is idempotent no-op");
        assert!(!dst.join("later.json").exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn migration_noop_when_legacy_missing() {
        let root = temp_root("noop");
        let src = root.join("LiteWallpaper");
        let dst = root.join("Vespera");
        migrate_legacy_data_dir(&src, &dst).expect("missing src is ok");
        assert!(!dst.join(MIGRATION_SENTINEL).exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
