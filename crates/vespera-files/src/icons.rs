//! Native Windows shell icon extraction & caching for Vespera Files.
//! Extracts real 48px icons (`SHIL_EXTRALARGE` via `SHGetImageList` + `SHGetFileInfoW`)
//! and converts them via `smooth_platform::image::from_hicon` into premultiplied BGRA bitmaps.

use crate::state::PreviewBitmap;
use smooth_platform::image::from_hicon;
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::Path;
use windows::core::PCWSTR;
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_FLAGS_AND_ATTRIBUTES,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Controls::{IImageList, ILD_TRANSPARENT};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    FOLDERID_ComputerFolder, FOLDERID_Recent, SHGetFileInfoW, SHGetImageList,
    SHGetKnownFolderIDList, SHFILEINFOW, SHGFI_FLAGS, SHGFI_ICON, SHGFI_LARGEICON, SHGFI_PIDL,
    SHGFI_SYSICONINDEX, SHGFI_USEFILEATTRIBUTES, SHIL_EXTRALARGE,
};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, HICON};

const MAX_CACHE_ENTRIES: usize = 320;
const FIRST_ICON_ID: u64 = 0xF100_0000_0000_0001;

struct ScopedIcon(HICON);
impl Drop for ScopedIcon {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            unsafe {
                let _ = DestroyIcon(self.0);
            }
        }
    }
}

struct PidlGuard(*mut ITEMIDLIST);
impl Drop for PidlGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CoTaskMemFree(Some(self.0 as *const c_void));
            }
        }
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn hicon_to_bitmap(id: u64, hicon: HICON) -> Option<PreviewBitmap> {
    let px = from_hicon(hicon)?;
    if px.w == 0 || px.h == 0 || px.bgra.is_empty() {
        return None;
    }
    Some(PreviewBitmap {
        id,
        width: px.w,
        height: px.h,
        premultiplied: true,
        pixels: px.bgra,
    })
}

fn extract_info_icon(
    id: u64,
    target: &str,
    attrs: FILE_FLAGS_AND_ATTRIBUTES,
    extra_flags: SHGFI_FLAGS,
) -> Option<PreviewBitmap> {
    let wide = to_wide(target);
    let mut shfi = SHFILEINFOW::default();
    let idx_ok = unsafe {
        SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            attrs,
            Some(&mut shfi),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_SYSICONINDEX | extra_flags,
        )
    };
    if idx_ok != 0 {
        if let Ok(list) = unsafe { SHGetImageList::<IImageList>(SHIL_EXTRALARGE as i32) } {
            if let Ok(hicon) = unsafe { list.GetIcon(shfi.iIcon, ILD_TRANSPARENT.0) } {
                let scoped = ScopedIcon(hicon);
                if let Some(bmp) = hicon_to_bitmap(id, scoped.0) {
                    return Some(bmp);
                }
            }
        }
    }

    let mut shfi = SHFILEINFOW::default();
    let ok = unsafe {
        SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            attrs,
            Some(&mut shfi),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON | extra_flags,
        )
    };
    if ok != 0 && !shfi.hIcon.0.is_null() {
        let scoped = ScopedIcon(shfi.hIcon);
        return hicon_to_bitmap(id, scoped.0);
    }
    None
}

fn extract_known_folder_icon(id: u64, folder_id: &windows::core::GUID) -> Option<PreviewBitmap> {
    if let Ok(pidl) = unsafe { SHGetKnownFolderIDList(folder_id, 0, None) } {
        let guard = PidlGuard(pidl);
        if !guard.0.is_null() {
            let mut shfi = SHFILEINFOW::default();
            let idx_ok = unsafe {
                SHGetFileInfoW(
                    PCWSTR(guard.0 as *const u16),
                    FILE_ATTRIBUTE_NORMAL,
                    Some(&mut shfi),
                    size_of::<SHFILEINFOW>() as u32,
                    SHGFI_PIDL | SHGFI_SYSICONINDEX,
                )
            };
            if idx_ok != 0 {
                if let Ok(list) = unsafe { SHGetImageList::<IImageList>(SHIL_EXTRALARGE as i32) } {
                    if let Ok(hicon) = unsafe { list.GetIcon(shfi.iIcon, ILD_TRANSPARENT.0) } {
                        let scoped = ScopedIcon(hicon);
                        if let Some(bmp) = hicon_to_bitmap(id, scoped.0) {
                            return Some(bmp);
                        }
                    }
                }
            }
            let mut shfi = SHFILEINFOW::default();
            let ok = unsafe {
                SHGetFileInfoW(
                    PCWSTR(guard.0 as *const u16),
                    FILE_ATTRIBUTE_NORMAL,
                    Some(&mut shfi),
                    size_of::<SHFILEINFOW>() as u32,
                    SHGFI_PIDL | SHGFI_ICON | SHGFI_LARGEICON,
                )
            };
            if ok != 0 && !shfi.hIcon.0.is_null() {
                let scoped = ScopedIcon(shfi.hIcon);
                return hicon_to_bitmap(id, scoped.0);
            }
        }
    }
    None
}

fn extract_computer_icon(id: u64) -> Option<PreviewBitmap> {
    if let Some(bmp) = extract_known_folder_icon(id, &FOLDERID_ComputerFolder) {
        return Some(bmp);
    }
    let sys = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    extract_info_icon(
        id,
        &format!(r"{sys}\explorer.exe"),
        FILE_ATTRIBUTE_NORMAL,
        SHGFI_FLAGS(0),
    )
}

fn extract_recent_icon(id: u64) -> Option<PreviewBitmap> {
    if let Some(bmp) = extract_known_folder_icon(id, &FOLDERID_Recent) {
        return Some(bmp);
    }
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let p = Path::new(&appdata).join(r"Microsoft\Windows\Recent");
        if let Some(bmp) = extract_info_icon(
            id,
            &p.to_string_lossy(),
            FILE_ATTRIBUTE_DIRECTORY,
            SHGFI_FLAGS(0),
        ) {
            return Some(bmp);
        }
    }
    extract_info_icon(
        id,
        "folder",
        FILE_ATTRIBUTE_DIRECTORY,
        SHGFI_USEFILEATTRIBUTES,
    )
}

fn is_per_file_icon_ext(ext: &str) -> bool {
    matches!(ext, "exe" | "ico" | "lnk" | "cur" | "scr" | "msi")
}

struct LruSlot {
    bitmap: Option<PreviewBitmap>,
    last_used: u64,
}

pub struct ShellIconCache {
    next_id: u64,
    use_tick: u64,
    max_entries: usize,
    this_pc: Option<Option<PreviewBitmap>>,
    recent: Option<Option<PreviewBitmap>>,
    pinned: HashMap<String, Option<PreviewBitmap>>,
    entries: HashMap<String, LruSlot>,
}

impl Default for ShellIconCache {
    fn default() -> Self {
        Self::new()
    }
}

impl ShellIconCache {
    pub fn new() -> Self {
        Self::with_capacity(MAX_CACHE_ENTRIES)
    }

    pub fn with_capacity(max_entries: usize) -> Self {
        Self {
            next_id: FIRST_ICON_ID,
            use_tick: 0,
            max_entries: max_entries.max(1),
            this_pc: None,
            recent: None,
            pinned: HashMap::new(),
            entries: HashMap::new(),
        }
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(FIRST_ICON_ID);
        id
    }

    fn next_tick(&mut self) -> u64 {
        self.use_tick = self.use_tick.wrapping_add(1);
        self.use_tick
    }

    fn evict_lru_if_full(&mut self) {
        while self.entries.len() >= self.max_entries {
            let Some(oldest_key) = self
                .entries
                .iter()
                .min_by_key(|(_, slot)| slot.last_used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            self.entries.remove(&oldest_key);
        }
    }

    fn insert_entry(&mut self, key: String, bitmap: Option<PreviewBitmap>) {
        if !self.entries.contains_key(&key) {
            self.evict_lru_if_full();
        }
        let tick = self.next_tick();
        self.entries.insert(
            key,
            LruSlot {
                bitmap,
                last_used: tick,
            },
        );
    }

    fn get_entry(&mut self, key: &str) -> Option<&PreviewBitmap> {
        let tick = self.next_tick();
        if let Some(slot) = self.entries.get_mut(key) {
            slot.last_used = tick;
        }
        self.entries
            .get(key)
            .and_then(|slot| slot.bitmap.as_ref())
    }

    pub fn this_pc(&mut self) -> Option<&PreviewBitmap> {
        if self.this_pc.is_none() {
            let id = self.alloc_id();
            self.this_pc = Some(extract_computer_icon(id));
        }
        self.this_pc.as_ref().and_then(Option::as_ref)
    }

    pub fn recent(&mut self) -> Option<&PreviewBitmap> {
        if self.recent.is_none() {
            let id = self.alloc_id();
            self.recent = Some(extract_recent_icon(id));
        }
        self.recent.as_ref().and_then(Option::as_ref)
    }

    pub fn for_known_path(&mut self, path: &Path) -> Option<&PreviewBitmap> {
        let key = path.to_string_lossy().to_ascii_lowercase();
        if !self.pinned.contains_key(&key) {
            let id = self.alloc_id();
            let raw = path.to_string_lossy().into_owned();
            let bmp = extract_info_icon(id, &raw, FILE_ATTRIBUTE_NORMAL, SHGFI_FLAGS(0));
            self.pinned.insert(key.clone(), bmp);
        }
        self.pinned.get(&key).and_then(Option::as_ref)
    }

    pub fn for_entry(&mut self, path: &Path, name: &str, is_dir: bool) -> Option<&PreviewBitmap> {
        if is_dir {
            let key = "__dir__";
            if !self.entries.contains_key(key) {
                let id = self.alloc_id();
                let bmp = extract_info_icon(
                    id,
                    "folder",
                    FILE_ATTRIBUTE_DIRECTORY,
                    SHGFI_USEFILEATTRIBUTES,
                );
                self.insert_entry(key.to_string(), bmp);
            }
            return self.get_entry(key);
        }

        let ext = Path::new(name)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();

        if is_per_file_icon_ext(&ext) {
            let key = format!("path:{}", path.to_string_lossy().to_ascii_lowercase());
            if !self.entries.contains_key(&key) {
                let id = self.alloc_id();
                let raw = path.to_string_lossy().into_owned();
                let bmp = extract_info_icon(id, &raw, FILE_ATTRIBUTE_NORMAL, SHGFI_FLAGS(0)).or_else(|| {
                    extract_info_icon(
                        id,
                        &format!("file.{ext}"),
                        FILE_ATTRIBUTE_NORMAL,
                        SHGFI_USEFILEATTRIBUTES,
                    )
                });
                self.insert_entry(key.clone(), bmp);
            }
            return self.get_entry(&key);
        }

        let (key, dummy) = if ext.is_empty() {
            ("__file__".to_string(), "file".to_string())
        } else {
            (format!("ext:.{ext}"), format!("file.{ext}"))
        };
        if !self.entries.contains_key(&key) {
            let id = self.alloc_id();
            let bmp = extract_info_icon(
                id,
                &dummy,
                FILE_ATTRIBUTE_NORMAL,
                SHGFI_USEFILEATTRIBUTES,
            );
            self.insert_entry(key.clone(), bmp);
        }
        self.get_entry(&key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_real_folder_and_this_pc_icons() {
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_MULTITHREADED,
            )
        };
        let mut cache = ShellIconCache::new();
        let pc = cache.this_pc().expect("this_pc shell icon should exist");
        assert!(pc.width > 0 && pc.height > 0);
        let folder = cache
            .for_entry(Path::new(r"C:\"), "folder", true)
            .expect("folder shell icon should exist");
        assert!(folder.width > 0 && folder.height > 0);
    }

    #[test]
    fn lru_evicts_oldest_used_entry_without_wiping_cache() {
        let mut cache = ShellIconCache::with_capacity(3);
        let dummy = |id: u64| {
            Some(PreviewBitmap {
                id,
                width: 1,
                height: 1,
                premultiplied: true,
                pixels: vec![0, 0, 0, 255],
            })
        };
        cache.insert_entry("a".into(), dummy(1));
        cache.insert_entry("b".into(), dummy(2));
        cache.insert_entry("c".into(), dummy(3));
        // Touch "a" so "b" becomes the least recently used entry.
        assert_eq!(cache.get_entry("a").unwrap().id, 1);

        cache.insert_entry("d".into(), dummy(4));
        assert_eq!(cache.entries.len(), 3);
        assert!(cache.entries.contains_key("a"));
        assert!(!cache.entries.contains_key("b"));
        assert!(cache.entries.contains_key("c"));
        assert!(cache.entries.contains_key("d"));
    }
}
