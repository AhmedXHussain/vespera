//! Tells when a download is complete, from what happens to the names in the folder for them.
use crate::Post;
use smooth_core::downloads::complete;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::Mutex;
use windows::core::*;
use windows::Win32::Foundation::{CloseHandle, ERROR_IO_PENDING, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForMultipleObjects, INFINITE};
use windows::Win32::UI::Shell::FOLDERID_Downloads;

#[derive(Clone, Debug, PartialEq)]
pub struct Download {
    pub path: String,
    pub bytes: u64,
}

/// Names that changed: what happened, and to which.
fn changes(b: &[u8]) -> Vec<(FILE_ACTION, String)> {
    let word = |at: usize| Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?));
    let (mut at, mut out) = (0, vec![]);
    while let (Some(next), Some(action), Some(len)) = (word(at), word(at + 4), word(at + 8)) {
        let Some(name) = b.get(at + 12..at + 12 + len as usize) else { break };
        out.push((FILE_ACTION(action), String::from_utf16_lossy(&name.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect::<Vec<_>>())));
        if next == 0 {
            break;
        }
        at += next as usize;
    }
    out
}

/// Which watch is the present one. Signaling the stop event cancels the blocked read immediately.
static WATCH: AtomicU32 = AtomicU32::new(0);
static STOP_EVENT: Mutex<isize> = Mutex::new(0);
pub fn stop() {
    WATCH.fetch_add(1, Relaxed);
    let ev = STOP_EVENT.lock().ok().map(|g| *g).unwrap_or(0);
    if ev != 0 {
        unsafe {
            let _ = SetEvent(HANDLE(ev as _));
        }
    }
}
/// Sleeps until a name in the folder changes.
pub fn watch(post: Post<Download>) {
    stop();
    let me = WATCH.fetch_add(1, Relaxed) + 1;
    let Ok(stop_ev) = (unsafe { CreateEventW(None, true, false, None) }) else { return };
    if let Ok(mut slot) = STOP_EVENT.lock() {
        *slot = stop_ev.0 as isize;
    }
    let stop_raw = stop_ev.0 as isize;
    crate::util::thread("downloads", move || {
        let stop_handle = HANDLE(stop_raw as _);
        let Some(dir): Option<PathBuf> = crate::apps::known_dir(&FOLDERID_Downloads) else {
            if let Ok(mut slot) = STOP_EVENT.lock() {
                if *slot == stop_raw {
                    *slot = 0;
                }
            }
            unsafe { let _ = CloseHandle(stop_handle); }
            return;
        };
        let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
        let Ok(folder) = (unsafe {
            CreateFileW(
                &HSTRING::from(dir.as_os_str()),
                FILE_LIST_DIRECTORY.0,
                share,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
                None,
            )
        }) else {
            if let Ok(mut slot) = STOP_EVENT.lock() {
                if *slot == stop_raw {
                    *slot = 0;
                }
            }
            unsafe { let _ = CloseHandle(stop_handle); }
            return;
        };
        let Ok(io_ev) = (unsafe { CreateEventW(None, true, false, None) }) else {
            unsafe { let _ = CloseHandle(folder); }
            if let Ok(mut slot) = STOP_EVENT.lock() {
                if *slot == stop_raw {
                    *slot = 0;
                }
            }
            unsafe { let _ = CloseHandle(stop_handle); }
            return;
        };
        // Windows wants it aligned like this.
        let mut buffer = vec![0u32; 4096];
        let mut from = String::new();
        loop {
            if WATCH.load(Relaxed) != me {
                break;
            }
            let mut ov = OVERLAPPED { hEvent: io_ev, ..Default::default() };
            let r = unsafe {
                ReadDirectoryChangesW(
                    folder,
                    buffer.as_mut_ptr().cast(),
                    size_of_val(&buffer[..]) as u32,
                    false,
                    FILE_NOTIFY_CHANGE_FILE_NAME,
                    None,
                    Some(&mut ov),
                    None,
                )
            };
            if let Err(e) = r {
                if e.code() != ERROR_IO_PENDING.to_hresult() {
                    break;
                }
            }
            let wait = unsafe { WaitForMultipleObjects(&[io_ev, stop_handle], false, INFINITE) };
            if wait != WAIT_OBJECT_0 || WATCH.load(Relaxed) != me {
                unsafe {
                    let _ = CancelIoEx(folder, Some(&ov));
                }
                break;
            }
            let mut n = 0u32;
            if unsafe { GetOverlappedResult(folder, &ov, &mut n, false) }.is_err() {
                break;
            }
            let bytes: Vec<u8> = buffer.iter().flat_map(|w| w.to_le_bytes()).take(n as usize).collect();
            for (action, name) in changes(&bytes) {
                match action {
                    FILE_ACTION_RENAMED_OLD_NAME => from = name,
                    FILE_ACTION_RENAMED_NEW_NAME if complete(&std::mem::take(&mut from), &name) => {
                        let path = dir.join(name);
                        if let Ok(m) = path.metadata() {
                            post(Download { path: path.to_string_lossy().into_owned(), bytes: m.len() });
                        }
                    }
                    _ => {}
                }
            }
        }
        unsafe {
            let _ = CloseHandle(io_ev);
            let _ = CloseHandle(folder);
        }
        if let Ok(mut slot) = STOP_EVENT.lock() {
            if *slot == stop_raw {
                *slot = 0;
            }
        }
        unsafe {
            let _ = CloseHandle(stop_handle);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_what_windows_writes_down() {
        let entry = |next: u32, action: u32, name: &str| {
            let name: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
            [&next.to_le_bytes()[..], &action.to_le_bytes(), &(name.len() as u32).to_le_bytes(), &name].concat()
        };
        let two = [entry(16, 4, "ab"), entry(0, 5, "ż.pdf")].concat();
        assert_eq!(changes(&two), [(FILE_ACTION_RENAMED_OLD_NAME, "ab".into()), (FILE_ACTION_RENAMED_NEW_NAME, "ż.pdf".into())]);
        assert!(changes(&[]).is_empty() && changes(&two[..9]).is_empty());
        assert_eq!(changes(&two[..20]).len(), 1, "cut off in the middle");
    }
}
