//! Live `ReadDirectoryChangesW` directory watcher for Vespera Files.
//! Monitors the active `Browse` directory using overlapped I/O, a 4-byte aligned buffer,
//! 150ms debouncing, overflow fallback, and immediate `CancelIoEx` + handle close on teardown.

use crate::state::normalize_display_path;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_IO_PENDING, ERROR_NOTIFY_ENUM_DIR, HANDLE, HWND, LPARAM,
    WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT, WPARAM,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadDirectoryChangesW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED,
    FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE_ATTRIBUTES, FILE_NOTIFY_CHANGE_DIR_NAME,
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{
    CreateEventW, ResetEvent, SetEvent, WaitForMultipleObjects, WaitForSingleObject, INFINITE,
};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

pub const WM_APP_DIR_CHANGED: u32 = WM_APP + 20;
pub const WATCH_DEBOUNCE_MS: u32 = 150;
/// How long to wait before a watcher that failed is replaced, so that a folder that keeps failing costs nothing.
const WATCH_AGAIN_MS: u32 = 2000;

pub fn to_extended_watch_path(path: &Path) -> String {
    let norm = normalize_display_path(path);
    let mut s = norm.to_string_lossy().replace('/', "\\");
    if s.len() > 3 && s.ends_with('\\') {
        while s.len() > 3 && s.ends_with('\\') {
            s.pop();
        }
    }
    if s.len() > 240 && !s.starts_with(r"\\?\") {
        if let Some(unc_tail) = s.strip_prefix(r"\\") {
            return format!(r"\\?\UNC\{unc_tail}");
        }
        return format!(r"\\?\{s}");
    }
    s
}

/// Have the folder of a tab read again.
pub fn post_dir_changed(hwnd_raw: isize, tab_id: u64) {
    if hwnd_raw != 0 {
        unsafe {
            let _ = PostMessageW(
                Some(HWND(hwnd_raw as *mut c_void)),
                WM_APP_DIR_CHANGED,
                WPARAM(tab_id as usize),
                LPARAM(0),
            );
        }
    }
}

pub struct DirWatcher {
    tab_id: u64,
    dir: PathBuf,
    stopped: Arc<AtomicBool>,
    stop_event_raw: isize,
    dir_handle_raw: Arc<Mutex<isize>>,
    /// It could not go on, and watches nothing any more.
    ended: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl DirWatcher {
    pub fn start(hwnd_raw: isize, tab_id: u64, dir: PathBuf) -> Option<Self> {
        let dir = normalize_display_path(&dir);
        if !dir.is_dir() {
            return None;
        }
        let stop_event = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }.ok()?;
        let stop_event_raw = stop_event.0 as isize;
        let stopped = Arc::new(AtomicBool::new(false));
        let dir_handle_raw = Arc::new(Mutex::new(0isize));

        let watch_dir = dir.clone();
        let stopped_bg = stopped.clone();
        let handle_slot = dir_handle_raw.clone();
        let ended = Arc::new(AtomicBool::new(false));
        let ended_bg = ended.clone();

        let thread = std::thread::Builder::new()
            .name("vf-watcher".into())
            .stack_size(512 * 1024)
            .spawn(move || {
                watch_loop(
                    hwnd_raw,
                    tab_id,
                    &watch_dir,
                    stopped_bg.clone(),
                    stop_event_raw,
                    handle_slot,
                );
                // Nobody asked it to stop: the folder is gone, or the drive it is on. Whoever shows it has to know.
                let stop = HANDLE(stop_event_raw as *mut c_void);
                if unsafe { WaitForSingleObject(stop, WATCH_AGAIN_MS) } == WAIT_TIMEOUT
                    && !stopped_bg.load(Ordering::Acquire)
                {
                    ended_bg.store(true, Ordering::Release);
                    post_dir_changed(hwnd_raw, tab_id);
                }
            })
            .ok();

        if thread.is_none() {
            unsafe {
                let _ = CloseHandle(stop_event);
            }
            return None;
        }

        Some(Self {
            tab_id,
            dir,
            stopped,
            stop_event_raw,
            dir_handle_raw,
            ended,
            thread,
        })
    }

    pub fn matches(&self, tab_id: u64, dir: &Path) -> bool {
        !self.ended() && self.tab_id == tab_id && normalize_display_path(&self.dir) == normalize_display_path(dir)
    }

    pub fn ended(&self) -> bool {
        self.ended.load(Ordering::Acquire)
    }

    pub fn stop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        if self.stop_event_raw != 0 {
            unsafe {
                let _ = SetEvent(HANDLE(self.stop_event_raw as *mut c_void));
            }
        }
        if let Ok(guard) = self.dir_handle_raw.lock() {
            if *guard != 0 {
                unsafe {
                    let _ = CancelIoEx(HANDLE(*guard as *mut c_void), None);
                }
            }
        }
        let joined_cleanly = if let Some(handle) = self.thread.take() {
            // Never block the UI thread joining a watcher stuck on a slow/offline share.
            if handle.is_finished() {
                let _ = handle.join();
                true
            } else {
                drop(handle);
                false
            }
        } else {
            true
        };
        if joined_cleanly && self.stop_event_raw != 0 {
            unsafe {
                let _ = CloseHandle(HANDLE(self.stop_event_raw as *mut c_void));
            }
            self.stop_event_raw = 0;
        } else {
            self.stop_event_raw = 0;
        }
    }
}

impl Drop for DirWatcher {
    fn drop(&mut self) {
        self.stop();
    }
}

fn watch_loop(
    hwnd_raw: isize,
    tab_id: u64,
    dir: &Path,
    stopped: Arc<AtomicBool>,
    stop_event_raw: isize,
    handle_slot: Arc<Mutex<isize>>,
) {
    let watch_path = to_extended_watch_path(dir);
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    let Ok(dir_handle) = (unsafe {
        CreateFileW(
            &HSTRING::from(watch_path.as_str()),
            FILE_LIST_DIRECTORY.0,
            share,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
            None,
        )
    }) else {
        return;
    };

    if let Ok(mut guard) = handle_slot.lock() {
        *guard = dir_handle.0 as isize;
    }

    let Ok(ov_event) = (unsafe { CreateEventW(None, true, false, PCWSTR::null()) }) else {
        if let Ok(mut guard) = handle_slot.lock() {
            *guard = 0;
            unsafe {
                let _ = CloseHandle(dir_handle);
            }
        }
        return;
    };

    // 4-byte aligned buffer required by ReadDirectoryChangesW.
    let mut buf = vec![0u32; 4096];
    let filter = FILE_NOTIFY_CHANGE_FILE_NAME
        | FILE_NOTIFY_CHANGE_DIR_NAME
        | FILE_NOTIFY_CHANGE_ATTRIBUTES
        | FILE_NOTIFY_CHANGE_SIZE
        | FILE_NOTIFY_CHANGE_LAST_WRITE;

    let mut overlapped = OVERLAPPED {
        hEvent: ov_event,
        ..Default::default()
    };

    let issue = |ov: &mut OVERLAPPED, buf: &mut [u32]| -> bool {
        unsafe {
            let _ = ResetEvent(ov_event);
        }
        *ov = OVERLAPPED {
            hEvent: ov_event,
            ..Default::default()
        };
        let res = unsafe {
            ReadDirectoryChangesW(
                dir_handle,
                buf.as_mut_ptr().cast(),
                std::mem::size_of_val(buf) as u32,
                false,
                filter,
                None,
                Some(ov as *mut OVERLAPPED),
                None,
            )
        };
        match res {
            Ok(()) => true,
            Err(_) => {
                let gle = unsafe { GetLastError() };
                gle == ERROR_IO_PENDING
            }
        }
    };

    if !stopped.load(Ordering::Acquire) && issue(&mut overlapped, &mut buf) {
        let handles = [ov_event, HANDLE(stop_event_raw as *mut c_void)];
        let mut pending_since: Option<Instant> = None;

        loop {
            if stopped.load(Ordering::Acquire) {
                break;
            }
            let wait_ms = if let Some(since) = pending_since {
                let elapsed = since.elapsed();
                let debounce = Duration::from_millis(u64::from(WATCH_DEBOUNCE_MS));
                if elapsed >= debounce {
                    pending_since = None;
                    post_dir_changed(hwnd_raw, tab_id);
                    INFINITE
                } else {
                    (debounce - elapsed).as_millis() as u32
                }
            } else {
                INFINITE
            };

            let wait = unsafe { WaitForMultipleObjects(&handles, false, wait_ms) };
            if stopped.load(Ordering::Acquire) || wait == WAIT_FAILED {
                break;
            }
            if wait.0 == WAIT_OBJECT_0.0 + 1 {
                break;
            }
            if wait == WAIT_TIMEOUT {
                pending_since = None;
                post_dir_changed(hwnd_raw, tab_id);
                continue;
            }
            if wait == WAIT_OBJECT_0 {
                let mut bytes_returned = 0u32;
                let io_res = unsafe {
                    GetOverlappedResult(dir_handle, &overlapped, &mut bytes_returned, false)
                };
                match io_res {
                    Ok(()) => {
                        // bytes_returned == 0 indicates buffer overflow; still trigger a clean refresh.
                        pending_since.get_or_insert_with(Instant::now);
                    }
                    Err(_) => {
                        let gle = unsafe { GetLastError() };
                        if gle == ERROR_NOTIFY_ENUM_DIR {
                            pending_since.get_or_insert_with(Instant::now);
                        } else {
                            break;
                        }
                    }
                }
                if !issue(&mut overlapped, &mut buf) {
                    break;
                }
            }
        }
    }

    unsafe {
        let _ = CancelIoEx(dir_handle, Some(&overlapped));
        let mut dummy = 0u32;
        let _ = GetOverlappedResult(dir_handle, &overlapped, &mut dummy, true);
    }
    if let Ok(mut guard) = handle_slot.lock() {
        *guard = 0;
        unsafe {
            let _ = CloseHandle(dir_handle);
        }
    }
    unsafe {
        let _ = CloseHandle(ov_event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_watcher_that_lost_its_folder_says_so_and_matches_nothing() {
        let dir = std::env::temp_dir().join(format!("vespera_watch_gone_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let w = DirWatcher::start(0, 7, dir.clone()).unwrap();
        assert!(w.matches(7, &dir));
        std::thread::sleep(Duration::from_millis(200));
        fs::remove_dir(&dir).unwrap();
        let since = Instant::now();
        while !w.ended() && since.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(w.ended() && !w.matches(7, &dir));
    }

    #[test]
    fn extended_watch_path_adds_unc_prefix_over_240_chars() {
        assert_eq!(to_extended_watch_path(Path::new(r"C:\")), r"C:\");
        assert_eq!(to_extended_watch_path(Path::new(r"D:\Work\")), r"D:\Work");

        let long_seg = "a".repeat(250);
        let long_local = PathBuf::from(format!(r"C:\{long_seg}"));
        let ext_local = to_extended_watch_path(&long_local);
        assert!(ext_local.starts_with(r"\\?\C:\"));

        let long_unc = PathBuf::from(format!(r"\\server\share\{long_seg}"));
        let ext_unc = to_extended_watch_path(&long_unc);
        assert!(ext_unc.starts_with(r"\\?\UNC\server\share\"));
    }

    #[test]
    fn watcher_stops_and_releases_directory_handle_immediately() {
        let dir = std::env::temp_dir().join(format!("vf-watch-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let mut watcher = DirWatcher::start(0, 1, dir.clone()).expect("watcher should start");
        assert!(watcher.matches(1, &dir));
        fs::write(dir.join("hello.txt"), b"1").unwrap();
        std::thread::sleep(Duration::from_millis(20));

        // Stopping must cancel overlapped I/O and close the directory HANDLE so removal succeeds immediately.
        watcher.stop();
        fs::remove_file(dir.join("hello.txt")).unwrap();
        fs::remove_dir(&dir).expect("watched directory must be removable right after stop()");
    }
}
