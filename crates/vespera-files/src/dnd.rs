//! Real Windows OLE Drag-and-Drop (`IDataObject`, `IDropSource`, `IDropTarget`, `DoDragDrop`).

use crate::ops::{is_self_or_descendant, same_path};
use crate::state::normalize_display_path;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use windows::core::{implement, w, Error, HRESULT, Ref, Result, BOOL};
use windows::Win32::Foundation::{
    GlobalFree, DATA_S_SAMEFORMATETC, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP,
    DRAGDROP_S_USEDEFAULTCURSORS, DV_E_FORMATETC, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY,
    HGLOBAL, HWND, LPARAM, OLE_E_ADVISENOTSUPPORTED, POINT, POINTL, S_OK, WPARAM,
};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::Com::{
    CoCreateInstance, CLSCTX_INPROC_SERVER, DATADIR_GET, DVASPECT_CONTENT, FORMATETC, IAdviseSink,
    IDataObject, IDataObject_Impl, IEnumFORMATETC, IEnumSTATDATA, STGMEDIUM, STGMEDIUM_0,
    TYMED_HGLOBAL,
};
use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::{
    DoDragDrop, IDropSource, IDropSource_Impl, IDropTarget, IDropTarget_Impl, OleInitialize,
    OleUninitialize, RegisterDragDrop, ReleaseStgMedium, RevokeDragDrop, CF_HDROP, DROPEFFECT,
    DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, DROPEFFECT_NONE,
};
use windows::Win32::System::SystemServices::{
    MK_CONTROL, MK_LBUTTON, MK_MBUTTON, MK_RBUTTON, MK_SHIFT, MODIFIERKEYS_FLAGS,
};
use windows::Win32::UI::Shell::{
    CLSID_DragDropHelper, DragQueryFileW, IDropTargetHelper, SHCreateStdEnumFmtEtc, HDROP,
};
use windows::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_APP};

pub const WM_APP_DND_OVER: u32 = WM_APP + 30;
pub const WM_APP_DND_LEAVE: u32 = WM_APP + 31;
pub const WM_APP_DND_DROP: u32 = WM_APP + 32;

pub struct OleGuard(pub bool);

impl OleGuard {
    pub fn init() -> Self {
        let ok = unsafe { OleInitialize(None) }.is_ok();
        Self(ok)
    }
}

impl Drop for OleGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                OleUninitialize();
            }
        }
    }
}

#[repr(C)]
pub struct DndOverQuery<'a> {
    pub client_x_px: i32,
    pub client_y_px: i32,
    pub key_state: u32,
    pub src_paths: &'a [PathBuf],
}

#[repr(C)]
pub struct DndDropPayload<'a> {
    pub client_x_px: i32,
    pub client_y_px: i32,
    pub key_state: u32,
    pub src_paths: &'a [PathBuf],
}

/// Packs a list of filesystem paths into a Win32 `DROPFILES` wide double-NUL byte buffer.
pub fn pack_hdrop_bytes(paths: &[PathBuf]) -> Vec<u8> {
    // DROPFILES struct: 20 bytes header (pFiles=20, pt={0,0}, fNC=0, fWide=1) + UTF-16 double-NUL list.
    let mut buf = vec![0u8; 20];
    buf[0] = 20;
    buf[16] = 1;
    for p in paths {
        let norm = normalize_display_path(p);
        let s = norm.to_string_lossy();
        buf.extend(s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
    }
    buf.extend([0u8, 0u8]);
    buf
}

/// Unpacks a Win32 `DROPFILES` byte buffer (`CF_HDROP`) back into filesystem paths.
#[cfg(test)]
pub fn unpack_hdrop_bytes(data: &[u8]) -> Option<Vec<PathBuf>> {
    if data.len() < 20 {
        return None;
    }
    let offset = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
    let f_wide = u32::from_le_bytes([data[16], data[17], data[18], data[19]]) != 0;
    if offset > data.len() {
        return None;
    }
    let tail = &data[offset..];
    let mut out = Vec::new();
    if f_wide {
        let mut units = Vec::with_capacity(tail.len() / 2);
        for chunk in tail.as_chunks::<2>().0 {
            units.push(u16::from_le_bytes([chunk[0], chunk[1]]));
        }
        let mut start = 0usize;
        while start < units.len() {
            let rel_end = units[start..].iter().position(|&c| c == 0);
            let Some(len) = rel_end else {
                break;
            };
            if len == 0 {
                break;
            }
            let s = String::from_utf16_lossy(&units[start..start + len]);
            if !s.is_empty() {
                out.push(PathBuf::from(s));
            }
            start += len + 1;
        }
    } else {
        let mut start = 0usize;
        while start < tail.len() {
            let rel_end = tail[start..].iter().position(|&b| b == 0);
            let Some(len) = rel_end else {
                break;
            };
            if len == 0 {
                break;
            }
            let s = String::from_utf8_lossy(&tail[start..start + len]).into_owned();
            if !s.is_empty() {
                out.push(PathBuf::from(s));
            }
            start += len + 1;
        }
    }
    (!out.is_empty()).then_some(out)
}

pub fn drive_root_key(path: &Path) -> Option<String> {
    let norm = normalize_display_path(path);
    let s = norm.to_string_lossy();
    let bytes = s.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' {
        Some(format!("{}:", (bytes[0] as char).to_ascii_uppercase()))
    } else if let Some(rest) = s.strip_prefix(r"\\") {
        let mut parts = rest.split('\\').filter(|p| !p.is_empty());
        let server = parts.next()?;
        let share = parts.next()?;
        Some(format!(
            r"\\{}\{}",
            server.to_ascii_lowercase(),
            share.to_ascii_lowercase()
        ))
    } else {
        None
    }
}

/// Resolves standard Windows Explorer `DROPEFFECT` from `grfKeyState` and source/destination paths.
pub fn resolve_drag_effect(key_state: u32, src_paths: &[PathBuf], dest_dir: &Path) -> u32 {
    if src_paths.is_empty() {
        return DROPEFFECT_NONE.0;
    }
    for src in src_paths {
        if is_self_or_descendant(src, dest_dir) {
            return DROPEFFECT_NONE.0;
        }
    }

    let ctrl = (key_state & MK_CONTROL.0) != 0;
    let shift = (key_state & MK_SHIFT.0) != 0;
    let effect = if ctrl {
        DROPEFFECT_COPY.0
    } else if shift {
        DROPEFFECT_MOVE.0
    } else {
        let same_vol = src_paths.iter().all(|src| {
            match (drive_root_key(src), drive_root_key(dest_dir)) {
                (Some(a), Some(b)) => a == b,
                _ => false,
            }
        });
        if same_vol {
            DROPEFFECT_MOVE.0
        } else {
            DROPEFFECT_COPY.0
        }
    };

    if effect == DROPEFFECT_MOVE.0
        && src_paths
            .iter()
            .all(|src| src.parent().is_some_and(|p| same_path(p, dest_dir)))
    {
        return DROPEFFECT_NONE.0;
    }
    effect
}

/// What to tell the drag source after a drop. We move files ourselves, in the background. Reporting MOVE asks the
/// source to delete its originals, which loses them when the move has not finished, failed, or never began.
pub fn reply_to_source(started: bool, effect: u32) -> u32 {
    if started && effect & DROPEFFECT_COPY.0 != 0 {
        DROPEFFECT_COPY.0
    } else {
        DROPEFFECT_NONE.0
    }
}

fn hglobal_medium(bytes: &[u8]) -> Result<STGMEDIUM> {
    unsafe {
        let g = GlobalAlloc(GMEM_MOVEABLE, bytes.len())?;
        let ptr = GlobalLock(g) as *mut u8;
        if ptr.is_null() {
            let _ = GlobalFree(Some(g));
            return Err(Error::from(E_OUTOFMEMORY));
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        let _ = GlobalUnlock(g);
        Ok(STGMEDIUM {
            tymed: TYMED_HGLOBAL.0 as u32,
            u: STGMEDIUM_0 { hGlobal: g },
            ..Default::default()
        })
    }
}

fn copy_hglobal_bytes(g: HGLOBAL) -> Option<Vec<u8>> {
    unsafe {
        let size = GlobalSize(g);
        if size == 0 || size > 16 * 1024 * 1024 {
            return None;
        }
        let ptr = GlobalLock(g) as *const u8;
        if ptr.is_null() {
            return None;
        }
        let bytes = std::slice::from_raw_parts(ptr, size).to_vec();
        let _ = GlobalUnlock(g);
        Some(bytes)
    }
}

#[implement(IDataObject)]
pub struct FileDataObject {
    hdrop_bytes: Vec<u8>,
    preferred_effect: u32,
    preferred_cf: u16,
    extra: RefCell<Vec<(FORMATETC, Vec<u8>)>>,
}

impl FileDataObject {
    pub fn new(paths: &[PathBuf], preferred_effect: u32) -> Self {
        let preferred_cf = unsafe { RegisterClipboardFormatW(w!("Preferred DropEffect")) } as u16;
        Self {
            hdrop_bytes: pack_hdrop_bytes(paths),
            preferred_effect,
            preferred_cf,
            extra: RefCell::new(Vec::new()),
        }
    }

    fn matches_format(&self, fmt: &FORMATETC) -> bool {
        if fmt.dwAspect != DVASPECT_CONTENT.0 {
            return false;
        }
        if fmt.lindex != -1 && fmt.lindex != 0 {
            return false;
        }
        if (fmt.tymed & TYMED_HGLOBAL.0 as u32) == 0 {
            return false;
        }
        if fmt.cfFormat == CF_HDROP.0
            || (self.preferred_cf != 0 && fmt.cfFormat == self.preferred_cf)
        {
            return true;
        }
        self.extra
            .borrow()
            .iter()
            .any(|(f, _)| f.cfFormat == fmt.cfFormat && f.lindex == fmt.lindex)
    }
}

impl IDataObject_Impl for FileDataObject_Impl {
    fn GetData(&self, pformatetcin: *const FORMATETC) -> Result<STGMEDIUM> {
        if pformatetcin.is_null() {
            return Err(Error::from(E_INVALIDARG));
        }
        let fmt = unsafe { &*pformatetcin };
        if fmt.dwAspect != DVASPECT_CONTENT.0
            || (fmt.lindex != -1 && fmt.lindex != 0)
            || (fmt.tymed & TYMED_HGLOBAL.0 as u32) == 0
        {
            return Err(Error::from(DV_E_FORMATETC));
        }
        if fmt.cfFormat == CF_HDROP.0 {
            return hglobal_medium(&self.hdrop_bytes);
        }
        if self.preferred_cf != 0 && fmt.cfFormat == self.preferred_cf {
            return hglobal_medium(&self.preferred_effect.to_le_bytes());
        }
        if let Some((_, bytes)) = self
            .extra
            .borrow()
            .iter()
            .find(|(f, _)| f.cfFormat == fmt.cfFormat && f.lindex == fmt.lindex)
        {
            return hglobal_medium(bytes);
        }
        Err(Error::from(DV_E_FORMATETC))
    }

    fn GetDataHere(&self, _pformatetc: *const FORMATETC, _pmedium: *mut STGMEDIUM) -> Result<()> {
        Err(Error::from(E_NOTIMPL))
    }

    fn QueryGetData(&self, pformatetc: *const FORMATETC) -> HRESULT {
        if pformatetc.is_null() {
            return E_INVALIDARG;
        }
        let fmt = unsafe { &*pformatetc };
        if self.matches_format(fmt) {
            S_OK
        } else {
            DV_E_FORMATETC
        }
    }

    fn GetCanonicalFormatEtc(
        &self,
        pformatectin: *const FORMATETC,
        pformatetcout: *mut FORMATETC,
    ) -> HRESULT {
        if pformatetcout.is_null() {
            return E_INVALIDARG;
        }
        unsafe {
            if !pformatectin.is_null() {
                *pformatetcout = *pformatectin;
            } else {
                *pformatetcout = FORMATETC::default();
            }
            (*pformatetcout).ptd = std::ptr::null_mut();
        }
        DATA_S_SAMEFORMATETC
    }

    fn SetData(
        &self,
        pformatetc: *const FORMATETC,
        pmedium: *const STGMEDIUM,
        frelease: BOOL,
    ) -> Result<()> {
        if pformatetc.is_null() || pmedium.is_null() {
            return Err(Error::from(E_INVALIDARG));
        }
        let fmt = unsafe { *pformatetc };
        let med = unsafe { &*pmedium };
        if med.tymed != TYMED_HGLOBAL.0 as u32 {
            return Err(Error::from(E_NOTIMPL));
        }
        let Some(bytes) = (unsafe { copy_hglobal_bytes(med.u.hGlobal) }) else {
            return Err(Error::from(E_OUTOFMEMORY));
        };
        {
            let mut guard = self.extra.borrow_mut();
            if let Some((_, existing)) = guard
                .iter_mut()
                .find(|(f, _)| f.cfFormat == fmt.cfFormat && f.lindex == fmt.lindex)
            {
                *existing = bytes;
            } else if guard.len() < 16 {
                let mut stored = fmt;
                stored.ptd = std::ptr::null_mut();
                guard.push((stored, bytes));
            }
        }
        if frelease.as_bool() {
            unsafe {
                ReleaseStgMedium(pmedium as *mut STGMEDIUM);
            }
        }
        Ok(())
    }

    fn EnumFormatEtc(&self, dwdirection: u32) -> Result<IEnumFORMATETC> {
        if dwdirection != DATADIR_GET.0 as u32 {
            return Err(Error::from(E_NOTIMPL));
        }
        let mut fmts = vec![FORMATETC {
            cfFormat: CF_HDROP.0,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        }];
        if self.preferred_cf != 0 {
            fmts.push(FORMATETC {
                cfFormat: self.preferred_cf,
                ptd: std::ptr::null_mut(),
                dwAspect: DVASPECT_CONTENT.0,
                lindex: -1,
                tymed: TYMED_HGLOBAL.0 as u32,
            });
        }
        unsafe { SHCreateStdEnumFmtEtc(&fmts) }
    }

    fn DAdvise(
        &self,
        _pformatetc: *const FORMATETC,
        _advf: u32,
        _padvsink: Ref<IAdviseSink>,
    ) -> Result<u32> {
        Err(Error::from(OLE_E_ADVISENOTSUPPORTED))
    }

    fn DUnadvise(&self, _dwconnection: u32) -> Result<()> {
        Err(Error::from(OLE_E_ADVISENOTSUPPORTED))
    }

    fn EnumDAdvise(&self) -> Result<IEnumSTATDATA> {
        Err(Error::from(OLE_E_ADVISENOTSUPPORTED))
    }
}

#[implement(IDropSource)]
pub struct FileDropSource;

impl IDropSource_Impl for FileDropSource_Impl {
    fn QueryContinueDrag(&self, fescapepressed: BOOL, grfkeystate: MODIFIERKEYS_FLAGS) -> HRESULT {
        if fescapepressed.as_bool()
            || grfkeystate.contains(MK_RBUTTON)
            || grfkeystate.contains(MK_MBUTTON)
        {
            DRAGDROP_S_CANCEL
        } else if !grfkeystate.contains(MK_LBUTTON) {
            DRAGDROP_S_DROP
        } else {
            S_OK
        }
    }

    fn GiveFeedback(&self, _dweffect: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

pub fn run_do_drag_drop(paths: &[PathBuf]) -> DROPEFFECT {
    if paths.is_empty() {
        return DROPEFFECT_NONE;
    }
    let data_obj: IDataObject =
        FileDataObject::new(paths, (DROPEFFECT_COPY | DROPEFFECT_MOVE).0).into();
    let drop_src: IDropSource = FileDropSource.into();
    let mut effect = DROPEFFECT_NONE;
    let _ = unsafe {
        DoDragDrop(
            &data_obj,
            &drop_src,
            DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK,
            &mut effect,
        )
    };
    effect
}

pub fn extract_hdrop_paths(hdrop: HDROP) -> Vec<PathBuf> {
    unsafe {
        let count = DragQueryFileW(hdrop, u32::MAX, None);
        if count == 0 || count > 8192 {
            return Vec::new();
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
        paths
    }
}

fn extract_paths_from_data_object(d: &IDataObject) -> Vec<PathBuf> {
    let fmt = FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    unsafe {
        let Ok(mut medium) = d.GetData(&fmt) else {
            return Vec::new();
        };
        let paths = if medium.tymed == TYMED_HGLOBAL.0 as u32 {
            extract_hdrop_paths(HDROP(medium.u.hGlobal.0))
        } else {
            Vec::new()
        };
        ReleaseStgMedium(&mut medium);
        paths
    }
}

#[implement(IDropTarget)]
pub struct FileDropTarget {
    hwnd: HWND,
    helper: Option<IDropTargetHelper>,
    cached_paths: RefCell<Vec<PathBuf>>,
}

impl FileDropTarget {
    fn client_point(&self, pt: &POINTL) -> POINT {
        let mut p = POINT { x: pt.x, y: pt.y };
        unsafe {
            let _ = ScreenToClient(self.hwnd, &mut p);
        }
        p
    }

    fn query_over(&self, key_state: MODIFIERKEYS_FLAGS, pt: &POINTL) -> DROPEFFECT {
        let paths = self.cached_paths.borrow();
        if paths.is_empty() {
            return DROPEFFECT_NONE;
        }
        let cp = self.client_point(pt);
        let q = DndOverQuery {
            client_x_px: cp.x,
            client_y_px: cp.y,
            key_state: key_state.0,
            src_paths: &paths,
        };
        let res = unsafe {
            SendMessageW(
                self.hwnd,
                WM_APP_DND_OVER,
                Some(WPARAM(0)),
                Some(LPARAM(&q as *const DndOverQuery<'_> as isize)),
            )
        };
        DROPEFFECT(res.0 as u32)
    }
}

impl IDropTarget_Impl for FileDropTarget_Impl {
    fn DragEnter(
        &self,
        pdataobj: Ref<IDataObject>,
        grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> Result<()> {
        let paths = pdataobj
            .as_ref()
            .map(extract_paths_from_data_object)
            .unwrap_or_default();
        self.cached_paths.replace(paths);
        let eff = self.query_over(grfkeystate, pt);
        unsafe {
            if !pdweffect.is_null() {
                *pdweffect = eff;
            }
            if let (Some(h), Some(d)) = (&self.helper, pdataobj.as_ref()) {
                let _ = h.DragEnter(self.hwnd, d, &POINT { x: pt.x, y: pt.y }, eff);
            }
        }
        Ok(())
    }

    fn DragOver(
        &self,
        grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> Result<()> {
        let eff = self.query_over(grfkeystate, pt);
        unsafe {
            if !pdweffect.is_null() {
                *pdweffect = eff;
            }
            if let Some(h) = &self.helper {
                let _ = h.DragOver(&POINT { x: pt.x, y: pt.y }, eff);
            }
        }
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        self.cached_paths.borrow_mut().clear();
        if let Some(h) = &self.helper {
            unsafe {
                let _ = h.DragLeave();
            }
        }
        unsafe {
            let _ = SendMessageW(self.hwnd, WM_APP_DND_LEAVE, Some(WPARAM(0)), Some(LPARAM(0)));
        }
        Ok(())
    }

    fn Drop(
        &self,
        pdataobj: Ref<IDataObject>,
        grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> Result<()> {
        let mut paths = pdataobj
            .as_ref()
            .map(extract_paths_from_data_object)
            .unwrap_or_default();
        if paths.is_empty() {
            paths = self.cached_paths.borrow().clone();
        }
        self.cached_paths.borrow_mut().clear();

        let cp = self.client_point(pt);
        let payload = DndDropPayload {
            client_x_px: cp.x,
            client_y_px: cp.y,
            key_state: grfkeystate.0,
            src_paths: &paths,
        };
        let eff_res = unsafe {
            SendMessageW(
                self.hwnd,
                WM_APP_DND_DROP,
                Some(WPARAM(0)),
                Some(LPARAM(&payload as *const DndDropPayload<'_> as isize)),
            )
        };
        let eff = DROPEFFECT(eff_res.0 as u32);
        unsafe {
            if !pdweffect.is_null() {
                *pdweffect = eff;
            }
            if let (Some(h), Some(d)) = (&self.helper, pdataobj.as_ref()) {
                let _ = h.Drop(d, &POINT { x: pt.x, y: pt.y }, eff);
            }
        }
        Ok(())
    }
}

pub fn register_drop_target(hwnd: HWND) -> bool {
    let helper = unsafe { CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER) }.ok();
    let target: IDropTarget = FileDropTarget {
        hwnd,
        helper,
        cached_paths: RefCell::new(Vec::new()),
    }
    .into();
    unsafe { RegisterDragDrop(hwnd, &target) }.is_ok()
}

pub fn revoke_drop_target(hwnd: HWND) {
    if !hwnd.0.is_null() {
        unsafe {
            let _ = RevokeDragDrop(hwnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drop_never_asks_the_source_to_delete_its_files() {
        for started in [false, true] {
            assert_eq!(super::reply_to_source(started, DROPEFFECT_MOVE.0), DROPEFFECT_NONE.0);
        }
        assert_eq!(super::reply_to_source(true, DROPEFFECT_COPY.0), DROPEFFECT_COPY.0);
        assert_eq!(super::reply_to_source(false, DROPEFFECT_COPY.0), DROPEFFECT_NONE.0);
    }

    #[test]
    fn hdrop_pack_and_unpack_roundtrip_preserves_paths() {
        let paths = vec![
            PathBuf::from(r"C:\Users\Ahmed\note.txt"),
            PathBuf::from(r"D:\Media\clip 01.mp4"),
        ];
        let bytes = pack_hdrop_bytes(&paths);
        assert!(bytes.len() > 20);
        assert_eq!(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]), 20);
        assert_eq!(u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]), 1);
        let unpacked = unpack_hdrop_bytes(&bytes).unwrap();
        assert_eq!(unpacked, paths);
    }

    #[test]
    fn drag_modifier_and_volume_resolution_matches_explorer() {
        let c_file = vec![PathBuf::from(r"C:\Source\doc.txt")];
        let c_other = Path::new(r"C:\Dest");
        let c_same_parent = Path::new(r"C:\Source");
        let d_other = Path::new(r"D:\Backup");

        // Same drive -> Move; Cross drive -> Copy
        assert_eq!(resolve_drag_effect(0, &c_file, c_other), DROPEFFECT_MOVE.0);
        assert_eq!(resolve_drag_effect(0, &c_file, d_other), DROPEFFECT_COPY.0);

        // Ctrl forces Copy; Shift forces Move
        assert_eq!(resolve_drag_effect(MK_CONTROL.0, &c_file, c_other), DROPEFFECT_COPY.0);
        assert_eq!(resolve_drag_effect(MK_SHIFT.0, &c_file, d_other), DROPEFFECT_MOVE.0);

        // Same-parent drop without Ctrl is no-op; with Ctrl is Copy
        assert_eq!(resolve_drag_effect(0, &c_file, c_same_parent), DROPEFFECT_NONE.0);
        assert_eq!(
            resolve_drag_effect(MK_CONTROL.0, &c_file, c_same_parent),
            DROPEFFECT_COPY.0
        );

        // Self or descendant folder drop is rejected
        let c_dir = vec![PathBuf::from(r"C:\Projects\App")];
        assert_eq!(
            resolve_drag_effect(0, &c_dir, Path::new(r"C:\Projects\App")),
            DROPEFFECT_NONE.0
        );
        assert_eq!(
            resolve_drag_effect(MK_CONTROL.0, &c_dir, Path::new(r"C:\Projects\App\Sub")),
            DROPEFFECT_NONE.0
        );
    }

    #[test]
    fn file_data_object_serves_hdrop_drop_effect_and_enum_format_etc() {
        let _ole = OleGuard::init();
        let paths = vec![PathBuf::from(r"C:\Test\alpha.txt")];
        let obj: IDataObject = FileDataObject::new(&paths, DROPEFFECT_COPY.0).into();
        let hdrop_fmt = FORMATETC {
            cfFormat: CF_HDROP.0,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        };
        assert_eq!(unsafe { obj.QueryGetData(&hdrop_fmt) }, S_OK);
        let mut med = unsafe { obj.GetData(&hdrop_fmt) }.unwrap();
        assert_eq!(med.tymed, TYMED_HGLOBAL.0 as u32);
        let extracted = extract_hdrop_paths(HDROP(unsafe { med.u.hGlobal.0 }));
        assert_eq!(extracted, paths);
        unsafe { ReleaseStgMedium(&mut med) };

        let enum_fmt = unsafe { obj.EnumFormatEtc(DATADIR_GET.0 as u32) }.unwrap();
        let mut got = [FORMATETC::default(); 4];
        let mut fetched = 0u32;
        let hr = unsafe { enum_fmt.Next(&mut got, Some(&mut fetched)) };
        assert!(hr.is_ok() && fetched >= 1);
        assert_eq!(got[0].cfFormat, CF_HDROP.0);
    }
}
