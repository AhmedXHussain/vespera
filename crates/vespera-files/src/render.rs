use crate::canvas::{Canvas, TextAlign};
use crate::icons::ShellIconCache;
use crate::state::{
    breadcrumbs, format_bytes, format_bytes_short, format_local_timestamp, parent_dir,
    BreadcrumbSegment, DropTargetZone, DupRow, ExplorerState, FileOpKind, HitId, InlineInputMode,
    SortColumn, TabMode, ACCENT, ACTIVE, BORDER, CHROME, DANGER, HOVER, INK, INK2, MUTED, RAIL,
    SUCCESS, SURFACE, VOID, WARN,
};
use smooth_core::edit::TextBox;
use smooth_core::{rect, Rect};
use std::path::Path;

pub const TAB_BAR_H: f32 = 38.0;
pub const NAV_BAR_H: f32 = 44.0;
pub const CMD_BAR_H: f32 = 42.0;
pub const PROGRESS_STRIP_H: f32 = 34.0;
pub const STATUS_H: f32 = 26.0;
pub const SIDEBAR_W: f32 = 220.0;
pub const HEADER_H: f32 = 32.0;
pub const ROW_H: f32 = 32.0;
pub const DUP_BAR_H: f32 = 42.0;
pub const CTX_W: f32 = 240.0;
pub const CTX_ROW_H: f32 = 28.0;

#[derive(Clone, Debug)]
pub struct HitRegion {
    pub id: HitId,
    pub rect: Rect,
}

#[derive(Clone, Debug)]
pub struct LayoutData {
    pub tab_bar: Rect,
    pub nav_bar: Rect,
    pub cmd_bar: Rect,
    pub sidebar: Rect,
    pub main_area: Rect,
    pub progress_strip: Rect,
    pub status_bar: Rect,
    pub table_header: Rect,
    pub table_body: Rect,
    pub scrollbar: Rect,
    pub dup_bar: Rect,
    pub dup_list: Rect,
    pub dup_preview: Rect,
    pub col_name: Rect,
    pub col_modified: Rect,
    pub col_type: Rect,
    pub col_size: Rect,
    pub address_rect: Rect,
    pub search_rect: Rect,
    pub dup_root_rect: Rect,
    pub context_rect: Rect,
    pub hits: Vec<HitRegion>,
    pub breadcrumb_segs: Vec<(usize, BreadcrumbSegment, Rect)>,
    pub total_content_h: f32,
    pub sidebar_content_h: f32,
}

pub fn compute_layout(state: &ExplorerState, canvas: &mut Canvas) -> LayoutData {
    let w = state.width.max(640.0);
    let h = state.height.max(420.0);
    let mut hits = Vec::with_capacity(80);

    let tab_bar = rect(0.0, 0.0, w, TAB_BAR_H);
    let nav_bar = rect(0.0, TAB_BAR_H, w, NAV_BAR_H);
    let cmd_bar = rect(0.0, TAB_BAR_H + NAV_BAR_H, w, CMD_BAR_H);
    let status_bar = rect(0.0, h - STATUS_H, w, STATUS_H);
    let has_strip = state.active_op.is_some() || state.fast_delete_confirm.is_some();
    let strip_h = if has_strip { PROGRESS_STRIP_H } else { 0.0 };
    let progress_strip = rect(0.0, h - STATUS_H - strip_h, w, strip_h);
    let body_top = TAB_BAR_H + NAV_BAR_H + CMD_BAR_H;
    let body_h = (h - body_top - STATUS_H - strip_h).max(120.0);
    let sidebar = rect(0.0, body_top, SIDEBAR_W, body_h);
    let main_area = rect(SIDEBAR_W, body_top, (w - SIDEBAR_W).max(300.0), body_h);

    // 1. Tab strip (seamless active tab joins nav_bar below)
    let avail_tabs_w = (w - 56.0).max(120.0);
    let tab_count = state.tabs.len().max(1);
    let tab_w = (avail_tabs_w / tab_count as f32).clamp(112.0, 224.0);
    let mut tx = 8.0;
    for idx in 0..state.tabs.len() {
        let tr = rect(tx, 6.0, (tab_w - 4.0).max(76.0), TAB_BAR_H - 6.0);
        if state.tabs.len() > 1 {
            let close_r = rect(tr.right() - 24.0, tr.y + 8.0, 16.0, 16.0);
            hits.push(HitRegion {
                id: HitId::TabClose(idx),
                rect: close_r,
            });
        }
        hits.push(HitRegion {
            id: HitId::Tab(idx),
            rect: tr,
        });
        tx += tab_w;
    }
    let new_tab_r = rect((tx + 4.0).min(w - 36.0), 8.0, 26.0, 24.0);
    hits.push(HitRegion {
        id: HitId::NewTab,
        rect: new_tab_r,
    });

    // 2. Navigation + Address + Search bar
    let mut bx = 10.0;
    let by = TAB_BAR_H + 7.0;
    for id in [HitId::NavBack, HitId::NavForward, HitId::NavUp, HitId::NavRefresh] {
        hits.push(HitRegion {
            id,
            rect: rect(bx, by, 30.0, 30.0),
        });
        bx += 32.0;
    }
    let search_w = (w * 0.22).clamp(180.0, 270.0);
    let search_rect = rect(w - search_w - 12.0, by, search_w, 30.0);
    let address_rect = rect(bx + 6.0, by, (search_rect.x - bx - 16.0).max(120.0), 30.0);
    hits.push(HitRegion {
        id: HitId::AddressBar,
        rect: address_rect,
    });
    hits.push(HitRegion {
        id: HitId::SearchBar,
        rect: search_rect,
    });

    // 3. Fluent Command Bar (borderless actions separated by hairline dividers)
    let cy = cmd_bar.y + 6.0;
    let ch = cmd_bar.h - 12.0;
    let mut cx = 12.0;
    let cmd_groups: &[&[(HitId, f32)]] = &[
        &[(HitId::BtnNewFolder, 96.0)],
        &[
            (HitId::BtnCut, 40.0),
            (HitId::BtnCopy, 46.0),
            (HitId::BtnPaste, 48.0),
            (HitId::BtnRename, 60.0),
            (HitId::BtnDelete, 54.0),
        ],
        &[
            (HitId::BtnZip, 36.0),
            (HitId::BtnExtract, 56.0),
            (HitId::BtnCompact, 62.0),
            (HitId::BtnFolderSizes, 46.0),
            (HitId::BtnShowHidden, 54.0),
            (HitId::BtnDuplicates, 74.0),
        ],
    ];
    for (gi, group) in cmd_groups.iter().enumerate() {
        for &(id, bw) in *group {
            hits.push(HitRegion {
                id,
                rect: rect(cx, cy, bw, ch),
            });
            cx += bw + 4.0;
        }
        if gi + 1 < cmd_groups.len() {
            cx += 10.0;
        }
    }

    // Breadcrumb segments inside address_rect (leave 30px on left for real 16x16 shell icon)
    let mut breadcrumb_segs = Vec::new();
    if state.input_mode != InlineInputMode::AddressBar {
        if state.active().mode == TabMode::ThisPc {
            let sr = rect(address_rect.x + 30.0, address_rect.y + 3.0, 62.0, address_rect.h - 6.0);
            hits.push(HitRegion {
                id: HitId::Breadcrumb(0),
                rect: sr,
            });
            breadcrumb_segs.push((
                0,
                BreadcrumbSegment {
                    label: "This PC".into(),
                    path: state.active().cwd.clone(),
                },
                sr,
            ));
        } else if state.active().mode == TabMode::Recent {
            let sr = rect(address_rect.x + 30.0, address_rect.y + 3.0, 62.0, address_rect.h - 6.0);
            hits.push(HitRegion {
                id: HitId::Breadcrumb(0),
                rect: sr,
            });
            breadcrumb_segs.push((
                0,
                BreadcrumbSegment {
                    label: "Recent".into(),
                    path: state.active().cwd.clone(),
                },
                sr,
            ));
        } else {
            let segs = breadcrumbs(&state.active().cwd);
            let mut widths = Vec::with_capacity(segs.len());
            for seg in &segs {
                let tw = canvas.measure_text(&seg.label, 12.0, false);
                widths.push((tw + 14.0).clamp(26.0, 180.0));
            }
            let max_w = (address_rect.w - 36.0).max(40.0);
            let mut start_idx = 0usize;
            loop {
                let total: f32 = widths[start_idx..].iter().sum::<f32>()
                    + (widths.len().saturating_sub(start_idx + 1) as f32 * 10.0);
                if total <= max_w || start_idx + 1 >= widths.len() {
                    break;
                }
                start_idx += 1;
            }
            let mut cx = address_rect.x + 30.0;
            for idx in start_idx..segs.len() {
                let sw = widths[idx].min((address_rect.right() - 6.0 - cx).max(20.0));
                let sr = rect(cx, address_rect.y + 3.0, sw, address_rect.h - 6.0);
                hits.push(HitRegion {
                    id: HitId::Breadcrumb(idx),
                    rect: sr,
                });
                breadcrumb_segs.push((idx, segs[idx].clone(), sr));
                cx += sw + 12.0;
                if cx >= address_rect.right() - 12.0 {
                    break;
                }
            }
        }
    }

    // Sidebar items: Recent + Quick access -> divider -> This PC -> indented Devices and drives
    let sidebar_scroll = state.sidebar_scroll_y;
    let mut sy = sidebar.y + 12.0 - sidebar_scroll;
    let mut sidebar_max_y = sidebar.y + 12.0;
    let s_rect = rect(sidebar.x + 8.0, sy, sidebar.w - 16.0, 30.0);
    if s_rect.bottom() > sidebar.y && s_rect.y < sidebar.bottom() {
        hits.push(HitRegion {
            id: HitId::SidebarRecent,
            rect: s_rect,
        });
    }
    sy += 32.0;
    sidebar_max_y += 32.0;
    for (idx, qa) in state.quick_access.iter().enumerate() {
        if qa.is_drive {
            continue;
        }
        let item_h = 32.0;
        let ir = rect(sidebar.x + 8.0, sy, sidebar.w - 16.0, item_h - 2.0);
        if ir.bottom() > sidebar.y && ir.y < sidebar.bottom() {
            hits.push(HitRegion {
                id: HitId::SidebarItem(idx),
                rect: ir,
            });
        }
        sy += item_h;
        sidebar_max_y += item_h;
    }
    sy += 17.0;
    sidebar_max_y += 17.0;
    let pc_rect = rect(sidebar.x + 8.0, sy, sidebar.w - 16.0, 30.0);
    if pc_rect.bottom() > sidebar.y && pc_rect.y < sidebar.bottom() {
        hits.push(HitRegion {
            id: HitId::ThisPcNav,
            rect: pc_rect,
        });
    }
    sy += 34.0;
    sidebar_max_y += 34.0;
    for (idx, qa) in state.quick_access.iter().enumerate() {
        if !qa.is_drive {
            continue;
        }
        let item_h = 32.0;
        let ir = rect(sidebar.x + 22.0, sy, sidebar.w - 30.0, item_h - 2.0);
        if ir.bottom() > sidebar.y && ir.y < sidebar.bottom() {
            hits.push(HitRegion {
                id: HitId::SidebarItem(idx),
                rect: ir,
            });
        }
        sy += item_h;
        sidebar_max_y += item_h;
    }
    let sidebar_content_h = (sidebar_max_y - sidebar.y + 12.0).max(sidebar.h);

    // Main area: Browse/Search vs Duplicates
    let table_header = rect(main_area.x, main_area.y, main_area.w, HEADER_H);
    let scrollbar_w = 10.0;
    let table_body = rect(
        main_area.x,
        main_area.y + HEADER_H,
        (main_area.w - scrollbar_w).max(200.0),
        (main_area.h - HEADER_H).max(60.0),
    );
    let scrollbar = rect(table_body.right(), table_body.y, scrollbar_w, table_body.h);

    let (size_w, type_w, mod_w) = if state.active().mode == TabMode::Recent {
        (220.0, 100.0, 130.0)
    } else {
        (92.0, 112.0, 136.0)
    };
    let name_w = (table_body.w - size_w - type_w - mod_w).max(120.0);
    let col_name = rect(table_header.x, table_header.y, name_w, HEADER_H);
    let col_modified = rect(col_name.right(), table_header.y, mod_w, HEADER_H);
    let col_type = rect(col_modified.right(), table_header.y, type_w, HEADER_H);
    let col_size = rect(col_type.right(), table_header.y, size_w, HEADER_H);

    let dup_bar = rect(main_area.x, main_area.y, main_area.w, DUP_BAR_H);
    let dup_body_y = dup_bar.bottom();
    let dup_body_h = (main_area.h - DUP_BAR_H).max(60.0);
    let preview_w = (main_area.w * 0.34).clamp(220.0, 340.0);
    let dup_list = rect(
        main_area.x,
        dup_body_y,
        (main_area.w - preview_w).max(240.0),
        dup_body_h,
    );
    let dup_preview = rect(dup_list.right(), dup_body_y, preview_w, dup_body_h);

    // Duplicate controls hitboxes
    let dup_btns_w = 72.0 + 150.0 + 154.0 + 24.0;
    let dup_root_rect = rect(
        dup_bar.x + 10.0,
        dup_bar.y + 7.0,
        (dup_bar.w - dup_btns_w - 20.0).max(120.0),
        28.0,
    );

    let total_content_h;
    if state.active().mode == TabMode::ThisPc {
        let pad_x = 24.0;
        let content_w = (main_area.w - pad_x * 2.0).max(200.0);
        let scroll = state.active().scroll_y;
        let mut cy = main_area.y + 22.0 + 28.0 - scroll;
        let mut content_h = 22.0 + 28.0;

        let folder_card_w = 192.0;
        let folder_card_h = 58.0;
        let gap = 12.0;
        let f_cols = ((content_w + gap) / (folder_card_w + gap)).floor().max(1.0) as usize;
        let mut fi = 0usize;
        for (idx, qa) in state.quick_access.iter().enumerate() {
            if qa.is_drive {
                continue;
            }
            let col = fi % f_cols;
            let row = fi / f_cols;
            let fx = main_area.x + pad_x + col as f32 * (folder_card_w + gap);
            let fy = cy + row as f32 * (folder_card_h + gap);
            let card = rect(fx, fy, folder_card_w, folder_card_h);
            if card.bottom() > main_area.y && card.y < main_area.bottom() {
                hits.push(HitRegion {
                    id: HitId::ThisPcCard(idx),
                    rect: card,
                });
            }
            fi += 1;
        }
        let f_rows = if fi == 0 { 0 } else { fi.div_ceil(f_cols) };
        let f_block = f_rows as f32 * (folder_card_h + gap) + 22.0 + 28.0;
        cy += f_block;
        content_h += f_block;

        let drive_card_w = 272.0;
        let drive_card_h = 74.0;
        let d_cols = ((content_w + gap) / (drive_card_w + gap)).floor().max(1.0) as usize;
        let mut di = 0usize;
        for (idx, qa) in state.quick_access.iter().enumerate() {
            if !qa.is_drive {
                continue;
            }
            let col = di % d_cols;
            let row = di / d_cols;
            let dx = main_area.x + pad_x + col as f32 * (drive_card_w + gap);
            let dy = cy + row as f32 * (drive_card_h + gap);
            let card = rect(dx, dy, drive_card_w, drive_card_h);
            if card.bottom() > main_area.y && card.y < main_area.bottom() {
                hits.push(HitRegion {
                    id: HitId::ThisPcCard(idx),
                    rect: card,
                });
            }
            di += 1;
        }
        let d_rows = if di == 0 { 0 } else { di.div_ceil(d_cols) };
        content_h += d_rows as f32 * (drive_card_h + gap) + 24.0;
        total_content_h = content_h.max(main_area.h);
    } else if state.active().mode == TabMode::Duplicates {
        hits.push(HitRegion {
            id: HitId::DupRootEdit,
            rect: dup_root_rect,
        });
        let mut dx = dup_root_rect.right() + 8.0;
        let scan_r = rect(dx, dup_bar.y + 7.0, 72.0, 28.0);
        dx += 78.0;
        let sel_r = rect(dx, dup_bar.y + 7.0, 150.0, 28.0);
        dx += 156.0;
        let del_r = rect(dx, dup_bar.y + 7.0, 154.0, 28.0);
        hits.push(HitRegion {
            id: HitId::DupScanBtn,
            rect: scan_r,
        });
        hits.push(HitRegion {
            id: HitId::DupSelectAllExceptFirst,
            rect: sel_r,
        });
        hits.push(HitRegion {
            id: HitId::DupMoveToRecycle,
            rect: del_r,
        });

        let rows = state.dup.rows();
        total_content_h = rows.len() as f32 * ROW_H;
        let first = (state.dup.scroll_y / ROW_H).floor().max(0.0) as usize;
        let visible_count = (dup_list.h / ROW_H).ceil().max(1.0) as usize + 2;
        let last = (first + visible_count).min(rows.len());
        for idx in first..last {
            let y = dup_list.y + idx as f32 * ROW_H - state.dup.scroll_y;
            let r = rect(dup_list.x + 6.0, y, dup_list.w - 16.0, ROW_H - 2.0);
            hits.push(HitRegion {
                id: HitId::DupRow(idx),
                rect: r,
            });
        }
        hits.push(HitRegion {
            id: HitId::ScrollbarTrack,
            rect: rect(dup_list.right() - 10.0, dup_list.y, 10.0, dup_list.h),
        });
    } else {
        hits.push(HitRegion {
            id: HitId::ColHeader(SortColumn::Name),
            rect: col_name,
        });
        hits.push(HitRegion {
            id: HitId::ColHeader(SortColumn::Modified),
            rect: col_modified,
        });
        hits.push(HitRegion {
            id: HitId::ColHeader(SortColumn::Type),
            rect: col_type,
        });
        hits.push(HitRegion {
            id: HitId::ColHeader(SortColumn::Size),
            rect: col_size,
        });

        let entries = state.active().visible_entries();
        total_content_h = entries.len() as f32 * ROW_H;
        let scroll = state.active().scroll_y;
        let first = (scroll / ROW_H).floor().max(0.0) as usize;
        let visible_count = (table_body.h / ROW_H).ceil().max(1.0) as usize + 2;
        let last = (first + visible_count).min(entries.len());
        for idx in first..last {
            let y = table_body.y + idx as f32 * ROW_H - scroll;
            let r = rect(table_body.x + 4.0, y, table_body.w - 8.0, ROW_H - 1.0);
            hits.push(HitRegion {
                id: HitId::FileRow(idx),
                rect: r,
            });
        }
        hits.push(HitRegion {
            id: HitId::ScrollbarTrack,
            rect: scrollbar,
        });
        hits.push(HitRegion {
            id: HitId::FileTableEmpty,
            rect: table_body,
        });
    }

    if state.fast_delete_confirm.is_some() {
        hits.push(HitRegion {
            id: HitId::BtnConfirmFastDelete,
            rect: rect(w - 188.0, progress_strip.y + 4.0, 96.0, progress_strip.h - 8.0),
        });
        hits.push(HitRegion {
            id: HitId::BtnCancelFastDelete,
            rect: rect(w - 84.0, progress_strip.y + 4.0, 72.0, progress_strip.h - 8.0),
        });
    } else if state.active_op.is_some() {
        hits.push(HitRegion {
            id: HitId::BtnCancelOp,
            rect: rect(w - 84.0, progress_strip.y + 4.0, 72.0, progress_strip.h - 8.0),
        });
    }

    // Context menu overlay (checked first during hit_test!)
    let mut context_rect = Rect::default();
    if state.context_menu.visible && !state.context_menu.items.is_empty() {
        let ch = state.context_menu.items.len() as f32 * CTX_ROW_H + 8.0;
        let cx = state.context_menu.x.min(w - CTX_W - 6.0).max(6.0);
        let cy = state.context_menu.y.min(h - ch - 6.0).max(6.0);
        context_rect = rect(cx, cy, CTX_W, ch);
        for idx in 0..state.context_menu.items.len() {
            let ir = rect(cx + 4.0, cy + 4.0 + idx as f32 * CTX_ROW_H, CTX_W - 8.0, CTX_ROW_H);
            hits.push(HitRegion {
                id: HitId::ContextItem(idx),
                rect: ir,
            });
        }
    }

    LayoutData {
        tab_bar,
        nav_bar,
        cmd_bar,
        sidebar,
        main_area,
        progress_strip,
        status_bar,
        table_header,
        table_body,
        scrollbar,
        dup_bar,
        dup_list,
        dup_preview,
        col_name,
        col_modified,
        col_type,
        col_size,
        address_rect,
        search_rect,
        dup_root_rect,
        context_rect,
        hits,
        breadcrumb_segs,
        total_content_h,
        sidebar_content_h,
    }
}

pub fn hit_test(layout: &LayoutData, state: &ExplorerState, x: f32, y: f32) -> HitId {
    if state.context_menu.visible && layout.context_rect.contains(x, y) {
        for r in layout.hits.iter().rev() {
            if matches!(r.id, HitId::ContextItem(_)) && r.rect.contains(x, y) {
                return r.id;
            }
        }
        return HitId::None;
    }

    // Check specific items before broad containers (e.g., TabClose before Tab, Breadcrumb before AddressBar, FileRow before FileTableEmpty).
    for r in &layout.hits {
        if r.rect.contains(x, y) && !matches!(r.id, HitId::AddressBar | HitId::FileTableEmpty) {
            return r.id;
        }
    }
    for r in &layout.hits {
        if r.rect.contains(x, y) {
            return r.id;
        }
    }
    HitId::None
}

fn draw_textbox(
    canvas: &mut Canvas,
    box_rect: Rect,
    tb: &TextBox,
    font_size: f32,
    placeholder: &str,
    focused: bool,
) {
    canvas.fill(box_rect, SURFACE, 6.0);
    canvas.border(box_rect, if focused { ACCENT } else { BORDER }, 1.0, 6.0);

    let pad = 8.0;
    let inner = rect(
        box_rect.x + pad,
        box_rect.y,
        (box_rect.w - pad * 2.0).max(8.0),
        box_rect.h,
    );
    let shown = tb.display_text();
    if shown.is_empty() && !focused {
        canvas.label(placeholder, inner, font_size, MUTED, false, false);
        return;
    }

    canvas.clip(inner);
    let (sel_a, sel_b) = tb.selection();
    let caret_chars = tb.display_caret();
    let before_caret: String = shown.chars().take(caret_chars).collect();
    let caret_x = canvas.measure_text(&before_caret, font_size, false);
    let scroll_x = if caret_x > inner.w - 4.0 {
        caret_x - (inner.w - 4.0)
    } else {
        0.0
    };

    if focused && sel_a != sel_b {
        let pre_a: String = shown.chars().take(sel_a).collect();
        let pre_b: String = shown.chars().take(sel_b).collect();
        let xa = canvas.measure_text(&pre_a, font_size, false) - scroll_x;
        let xb = canvas.measure_text(&pre_b, font_size, false) - scroll_x;
        let sel_r = rect(inner.x + xa, inner.y + 4.0, (xb - xa).max(2.0), inner.h - 8.0);
        canvas.fill_rgba(sel_r, ACCENT, 0.32, 3.0);
    }

    let text_rect = rect(
        inner.x - scroll_x,
        inner.y,
        (inner.w + scroll_x + 40.0).max(inner.w),
        inner.h,
    );
    if shown.is_empty() {
        canvas.label(placeholder, inner, font_size, MUTED, false, false);
    } else {
        canvas.label(&shown, text_rect, font_size, INK, false, false);
    }

    if focused {
        let cx = inner.x + caret_x - scroll_x;
        canvas.line(cx, inner.y + 5.0, cx, inner.bottom() - 5.0, ACCENT, 1.5);
    }
    canvas.unclip();
}

fn draw_button(
    canvas: &mut Canvas,
    r: Rect,
    text: &str,
    hovered: bool,
    active: bool,
    enabled: bool,
    danger: bool,
) {
    let bg = if !enabled {
        SURFACE
    } else if active {
        ACTIVE
    } else if hovered {
        HOVER
    } else {
        SURFACE
    };
    let border = if active {
        ACCENT
    } else if danger && enabled && hovered {
        DANGER
    } else {
        BORDER
    };
    let fg = if !enabled {
        MUTED
    } else if danger {
        DANGER
    } else if active {
        ACCENT
    } else {
        INK
    };
    canvas.fill(r, bg, 6.0);
    canvas.border(r, border, 1.0, 6.0);
    canvas.label(text, r, 11.5, fg, active, true);
}

fn draw_cmd_button(
    canvas: &mut Canvas,
    r: Rect,
    text: &str,
    hovered: bool,
    active: bool,
    enabled: bool,
    danger: bool,
) {
    if active {
        canvas.fill(r, ACTIVE, 5.0);
    } else if hovered && enabled {
        canvas.fill(r, HOVER, 5.0);
    }
    let fg = if !enabled {
        MUTED
    } else if danger && hovered {
        DANGER
    } else if active {
        ACCENT
    } else {
        INK
    };
    canvas.label(text, r, 12.0, fg, active, true);
    if active {
        canvas.line(r.x + 10.0, r.bottom() - 1.5, r.right() - 10.0, r.bottom() - 1.5, ACCENT, 2.0);
    }
}

fn draw_nav_icon(canvas: &mut Canvas, r: Rect, id: HitId, color: u32, bg: u32) {
    let cx = r.cx();
    let cy = r.cy();
    match id {
        HitId::NavBack => {
            canvas.line(cx + 5.0, cy, cx - 5.0, cy, color, 1.4);
            canvas.line(cx - 5.0, cy, cx - 0.5, cy - 4.5, color, 1.4);
            canvas.line(cx - 5.0, cy, cx - 0.5, cy + 4.5, color, 1.4);
        }
        HitId::NavForward => {
            canvas.line(cx - 5.0, cy, cx + 5.0, cy, color, 1.4);
            canvas.line(cx + 5.0, cy, cx + 0.5, cy - 4.5, color, 1.4);
            canvas.line(cx + 5.0, cy, cx + 0.5, cy + 4.5, color, 1.4);
        }
        HitId::NavUp => {
            canvas.line(cx, cy + 5.0, cx, cy - 5.0, color, 1.4);
            canvas.line(cx, cy - 5.0, cx - 4.5, cy - 0.5, color, 1.4);
            canvas.line(cx, cy - 5.0, cx + 4.5, cy - 0.5, color, 1.4);
        }
        HitId::NavRefresh => {
            let box_r = rect(cx - 4.5, cy - 4.5, 9.0, 9.0);
            canvas.border(box_r, color, 1.3, 4.5);
            canvas.fill(rect(cx + 0.5, cy - 6.0, 5.5, 4.0), bg, 0.0);
            canvas.line(cx + 3.0, cy - 5.2, cx + 3.0, cy - 1.2, color, 1.35);
            canvas.line(cx + 3.0, cy - 1.2, cx - 0.5, cy - 2.0, color, 1.35);
        }
        _ => {}
    }
}

pub fn draw(
    canvas: &mut Canvas,
    state: &ExplorerState,
    layout: &LayoutData,
    shell_icons: &mut ShellIconCache,
) {
    // 3-tier neutral Windows 11 Dark Fluent chrome
    canvas.fill(layout.tab_bar, RAIL, 0.0);
    canvas.fill(layout.nav_bar, CHROME, 0.0);
    canvas.fill(layout.cmd_bar, VOID, 0.0);
    canvas.fill(layout.sidebar, VOID, 0.0);
    canvas.fill(layout.main_area, VOID, 0.0);
    canvas.fill(layout.status_bar, RAIL, 0.0);

    canvas.line(0.0, layout.nav_bar.bottom(), state.width, layout.nav_bar.bottom(), BORDER, 1.0);
    canvas.line(0.0, layout.cmd_bar.bottom(), state.width, layout.cmd_bar.bottom(), BORDER, 1.0);
    canvas.line(layout.sidebar.right(), layout.sidebar.y, layout.sidebar.right(), layout.sidebar.bottom(), BORDER, 1.0);
    canvas.line(0.0, layout.status_bar.y, state.width, layout.status_bar.y, BORDER, 1.0);

    // 1. Tab Strip (active tab seamlessly joins nav_bar below)
    for hit in &layout.hits {
        match hit.id {
            HitId::Tab(idx) => {
                let is_active = idx == state.active_tab;
                let is_hover = state.hover == HitId::Tab(idx) || state.hover == HitId::TabClose(idx);
                if is_active {
                    canvas.fill(hit.rect, CHROME, 6.0);
                    // Square off bottom corners so tab merges seamlessly with nav_bar
                    canvas.fill(rect(hit.rect.x, hit.rect.bottom() - 8.0, hit.rect.w, 8.0), CHROME, 0.0);
                } else if is_hover {
                    canvas.fill(rect(hit.rect.x, hit.rect.y, hit.rect.w, hit.rect.h - 4.0), HOVER, 6.0);
                }
                let tab_icon = match state.tabs[idx].mode {
                    TabMode::ThisPc => shell_icons.this_pc(),
                    TabMode::Recent => shell_icons.recent(),
                    _ => shell_icons.for_entry(Path::new(r"C:\"), "folder", true),
                };
                if let Some(bmp) = tab_icon {
                    canvas.bitmap(bmp, rect(hit.rect.x + 10.0, hit.rect.y + 8.0, 16.0, 16.0));
                }
                let title = &state.tabs[idx].title;
                let label_w = if state.tabs.len() > 1 {
                    (hit.rect.w - 58.0).max(20.0)
                } else {
                    (hit.rect.w - 38.0).max(20.0)
                };
                canvas.label(
                    title,
                    rect(hit.rect.x + 32.0, hit.rect.y, label_w, hit.rect.h),
                    12.0,
                    if is_active { INK } else { INK2 },
                    is_active,
                    false,
                );
            }
            HitId::TabClose(idx) => {
                let hovered = state.hover == HitId::TabClose(idx);
                if hovered {
                    canvas.fill(hit.rect, ACTIVE, 4.0);
                }
                canvas.label("x", hit.rect, 11.0, if hovered { INK } else { MUTED }, false, true);
            }
            HitId::NewTab => {
                let hovered = state.hover == HitId::NewTab;
                if hovered {
                    canvas.fill(hit.rect, HOVER, 5.0);
                }
                canvas.label("+", hit.rect, 15.0, if hovered { INK } else { INK2 }, false, true);
            }
            _ => {}
        }
    }

    // 2. Nav + Address + Search Bar (borderless hover-pill nav icons)
    let tab = state.active();
    let is_this_pc = tab.mode == TabMode::ThisPc;
    let is_recent = tab.mode == TabMode::Recent;
    let is_browse = tab.mode == TabMode::Browse;
    let sel_items = tab.selected_items();
    let has_sel = !sel_items.is_empty() && !matches!(tab.mode, TabMode::Duplicates | TabMode::ThisPc);
    let can_paste = is_browse;
    let can_rename = sel_items.len() == 1 && matches!(tab.mode, TabMode::Browse | TabMode::SearchResults);
    let can_zip = has_sel && !is_recent;
    let can_extract = sel_items.len() == 1
        && !sel_items[0].is_dir
        && sel_items[0].name.to_ascii_lowercase().ends_with(".zip")
        && matches!(tab.mode, TabMode::Browse | TabMode::SearchResults);
    let can_compact = matches!(tab.mode, TabMode::Browse | TabMode::SearchResults)
        && (!sel_items.is_empty() || parent_dir(&tab.cwd).is_some())
        && state.active_op.is_none();
    let compact_busy = state.active_op.as_ref().is_some_and(|op| {
        matches!(
            op.op_kind,
            FileOpKind::NtfsCompress(_) | FileOpKind::NtfsUncompress
        )
    });

    // Subtle hairline vertical dividers in command bar
    let mut prev_group_right: Option<f32> = None;
    for hit in &layout.hits {
        if hit.id == HitId::BtnNewFolder {
            prev_group_right = Some(hit.rect.right());
        } else if hit.id == HitId::BtnCut || hit.id == HitId::BtnZip {
            if let Some(pr) = prev_group_right {
                let dx = pr + 8.0;
                canvas.line(dx, layout.cmd_bar.y + 11.0, dx, layout.cmd_bar.bottom() - 11.0, BORDER, 1.0);
            }
        }
        if hit.id == HitId::BtnDelete {
            prev_group_right = Some(hit.rect.right());
        }
    }

    for hit in &layout.hits {
        match hit.id {
            HitId::NavBack => {
                let en = tab.can_back();
                let hov = state.hover == hit.id && en;
                if hov {
                    canvas.fill(hit.rect, HOVER, 5.0);
                }
                draw_nav_icon(canvas, hit.rect, hit.id, if en { INK } else { MUTED }, if hov { HOVER } else { CHROME });
            }
            HitId::NavForward => {
                let en = tab.can_forward();
                let hov = state.hover == hit.id && en;
                if hov {
                    canvas.fill(hit.rect, HOVER, 5.0);
                }
                draw_nav_icon(canvas, hit.rect, hit.id, if en { INK } else { MUTED }, if hov { HOVER } else { CHROME });
            }
            HitId::NavUp => {
                let en = tab.can_up();
                let hov = state.hover == hit.id && en;
                if hov {
                    canvas.fill(hit.rect, HOVER, 5.0);
                }
                draw_nav_icon(canvas, hit.rect, hit.id, if en { INK } else { MUTED }, if hov { HOVER } else { CHROME });
            }
            HitId::NavRefresh => {
                let hov = state.hover == hit.id;
                if hov {
                    canvas.fill(hit.rect, HOVER, 5.0);
                }
                draw_nav_icon(canvas, hit.rect, hit.id, INK, if hov { HOVER } else { CHROME });
            }
            HitId::BtnNewFolder => {
                draw_cmd_button(
                    canvas,
                    hit.rect,
                    "+ New folder",
                    state.hover == hit.id,
                    false,
                    tab.mode == TabMode::Browse,
                    false,
                );
            }
            HitId::BtnCut => {
                draw_cmd_button(canvas, hit.rect, "Cut", state.hover == hit.id, false, has_sel, false);
            }
            HitId::BtnCopy => {
                draw_cmd_button(canvas, hit.rect, "Copy", state.hover == hit.id, false, has_sel, false);
            }
            HitId::BtnPaste => {
                draw_cmd_button(canvas, hit.rect, "Paste", state.hover == hit.id, false, can_paste, false);
            }
            HitId::BtnRename => {
                draw_cmd_button(canvas, hit.rect, "Rename", state.hover == hit.id, false, can_rename, false);
            }
            HitId::BtnDelete => {
                draw_cmd_button(canvas, hit.rect, "Delete", state.hover == hit.id, false, has_sel, true);
            }
            HitId::BtnZip => {
                draw_cmd_button(canvas, hit.rect, "Zip", state.hover == hit.id, false, can_zip, false);
            }
            HitId::BtnExtract => {
                draw_cmd_button(canvas, hit.rect, "Extract", state.hover == hit.id, false, can_extract, false);
            }
            HitId::BtnCompact => {
                draw_cmd_button(
                    canvas,
                    hit.rect,
                    if compact_busy { "Compacting" } else { "Compact" },
                    state.hover == hit.id,
                    compact_busy,
                    can_compact,
                    false,
                );
            }
            HitId::BtnFolderSizes => {
                draw_cmd_button(
                    canvas,
                    hit.rect,
                    if tab.folder_sizes_busy { "Sizing..." } else { "Sizes" },
                    state.hover == hit.id,
                    tab.folder_sizes_enabled && !is_this_pc && !is_recent,
                    tab.mode == TabMode::Browse,
                    false,
                );
            }
            HitId::BtnShowHidden => {
                draw_cmd_button(
                    canvas,
                    hit.rect,
                    "Hidden",
                    state.hover == hit.id,
                    state.show_hidden,
                    true,
                    false,
                );
            }
            HitId::BtnDuplicates => {
                draw_cmd_button(
                    canvas,
                    hit.rect,
                    "Duplicates",
                    state.hover == hit.id,
                    tab.mode == TabMode::Duplicates,
                    true,
                    false,
                );
            }
            _ => {}
        }
    }

    // Address / Breadcrumb Bar
    if state.input_mode == InlineInputMode::AddressBar {
        draw_textbox(
            canvas,
            layout.address_rect,
            &state.text_box,
            12.0,
            "Enter path (e.g. C:\\ or D:\\)...",
            true,
        );
    } else {
        canvas.fill(layout.address_rect, SURFACE, 5.0);
        canvas.border(layout.address_rect, BORDER, 1.0, 5.0);
        let is_known_root = tab.cwd.parent().is_none()
            || state
                .quick_access
                .iter()
                .any(|q| q.path == tab.cwd);
        let addr_icon = if is_this_pc {
            shell_icons.this_pc()
        } else if is_recent {
            shell_icons.recent()
        } else if is_known_root && shell_icons.for_known_path(&tab.cwd).is_some() {
            shell_icons.for_known_path(&tab.cwd)
        } else {
            shell_icons.for_entry(Path::new(r"C:\"), "folder", true)
        };
        if let Some(bmp) = addr_icon {
            canvas.bitmap(bmp, rect(layout.address_rect.x + 8.0, layout.address_rect.y + 7.0, 16.0, 16.0));
        }
        canvas.clip(layout.address_rect);
        for (i, (seg_idx, seg, sr)) in layout.breadcrumb_segs.iter().enumerate() {
            let hovered = state.hover == HitId::Breadcrumb(*seg_idx);
            let drop_here = state
                .drop_highlight
                .as_ref()
                .is_some_and(|hl| hl.zone == DropTargetZone::Breadcrumb(*seg_idx));
            if drop_here {
                canvas.fill_rgba(*sr, ACCENT, 0.22, 4.0);
                canvas.border_rgba(*sr, ACCENT, 0.9, 1.2, 4.0);
            } else if hovered {
                canvas.fill(*sr, HOVER, 4.0);
            }
            let is_last = i + 1 == layout.breadcrumb_segs.len();
            canvas.label(
                &seg.label,
                *sr,
                12.0,
                if is_last { INK } else { INK2 },
                is_last,
                true,
            );
            if !is_last {
                canvas.label(
                    ">",
                    rect(sr.right(), sr.y, 12.0, sr.h),
                    11.0,
                    MUTED,
                    false,
                    true,
                );
            }
        }
        canvas.unclip();
    }

    // Search Bar
    if state.input_mode == InlineInputMode::SearchBar {
        draw_textbox(
            canvas,
            layout.search_rect,
            &state.text_box,
            12.0,
            "Search filenames...",
            true,
        );
    } else {
        let q = &tab.search_query;
        let active_search = tab.mode == TabMode::SearchResults && !q.is_empty();
        canvas.fill(layout.search_rect, SURFACE, 5.0);
        canvas.border(
            layout.search_rect,
            if active_search { ACCENT } else { BORDER },
            1.0,
            5.0,
        );
        let search_placeholder = if is_this_pc {
            "Search This PC".to_string()
        } else if is_recent {
            "Search Recent".to_string()
        } else {
            let folder = tab
                .cwd
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| tab.title.clone());
            format!("Search {folder}")
        };
        let text = if q.is_empty() {
            search_placeholder.as_str()
        } else {
            q.as_str()
        };
        canvas.label(
            text,
            rect(
                layout.search_rect.x + 10.0,
                layout.search_rect.y,
                layout.search_rect.w - 20.0,
                layout.search_rect.h,
            ),
            12.0,
            if q.is_empty() { MUTED } else { INK },
            false,
            false,
        );
    }

    // 4. Native Windows 11 Explorer Sidebar (real Windows shell icons, clean single-line drives)
    let cwd_low = tab.cwd.to_string_lossy().to_ascii_lowercase();
    let mut drew_divider = false;
    canvas.clip(layout.sidebar);
    for hit in &layout.hits {
        match hit.id {
            HitId::SidebarRecent => {
                let hovered = state.hover == HitId::SidebarRecent;
                if is_recent {
                    canvas.fill(hit.rect, ACTIVE, 5.0);
                    canvas.fill(rect(hit.rect.x, hit.rect.y + 7.0, 3.0, hit.rect.h - 14.0), ACCENT, 1.5);
                } else if hovered {
                    canvas.fill(hit.rect, HOVER, 5.0);
                }
                if let Some(bmp) = shell_icons.recent() {
                    canvas.bitmap(bmp, rect(hit.rect.x + 10.0, hit.rect.y + 6.0, 18.0, 18.0));
                }
                canvas.label(
                    "Recent",
                    rect(hit.rect.x + 36.0, hit.rect.y, hit.rect.w - 42.0, hit.rect.h),
                    12.5,
                    if is_recent { INK } else { INK2 },
                    is_recent,
                    false,
                );
            }
            HitId::ThisPcNav => {
                if !drew_divider {
                    canvas.line(
                        layout.sidebar.x + 14.0,
                        hit.rect.y - 9.0,
                        layout.sidebar.right() - 14.0,
                        hit.rect.y - 9.0,
                        BORDER,
                        1.0,
                    );
                    drew_divider = true;
                }
                let hovered = state.hover == HitId::ThisPcNav;
                if is_this_pc {
                    canvas.fill(hit.rect, ACTIVE, 5.0);
                    canvas.fill(rect(hit.rect.x, hit.rect.y + 7.0, 3.0, hit.rect.h - 14.0), ACCENT, 1.5);
                } else if hovered {
                    canvas.fill(hit.rect, HOVER, 5.0);
                }
                if let Some(bmp) = shell_icons.this_pc() {
                    canvas.bitmap(bmp, rect(hit.rect.x + 10.0, hit.rect.y + 6.0, 18.0, 18.0));
                }
                canvas.label(
                    "This PC",
                    rect(hit.rect.x + 36.0, hit.rect.y, hit.rect.w - 42.0, hit.rect.h),
                    12.5,
                    if is_this_pc { INK } else { INK2 },
                    is_this_pc,
                    false,
                );
            }
            HitId::SidebarItem(idx) => {
                if let Some(qa) = state.quick_access.get(idx) {
                    let is_curr = is_browse
                        && qa.path.to_string_lossy().to_ascii_lowercase() == cwd_low;
                    let hovered = state.hover == HitId::SidebarItem(idx);
                    let drop_here = state
                        .drop_highlight
                        .as_ref()
                        .is_some_and(|hl| hl.zone == DropTargetZone::SidebarItem(idx));
                    if drop_here {
                        canvas.fill_rgba(hit.rect, ACCENT, 0.20, 5.0);
                        canvas.border_rgba(hit.rect, ACCENT, 0.9, 1.3, 5.0);
                    } else if is_curr {
                        canvas.fill(hit.rect, ACTIVE, 5.0);
                        canvas.fill(rect(hit.rect.x, hit.rect.y + 7.0, 3.0, hit.rect.h - 14.0), ACCENT, 1.5);
                    } else if hovered {
                        canvas.fill(hit.rect, HOVER, 5.0);
                    }
                    if let Some(bmp) = shell_icons.for_known_path(&qa.path) {
                        canvas.bitmap(bmp, rect(hit.rect.x + 10.0, hit.rect.y + 6.0, 18.0, 18.0));
                    }
                    canvas.label(
                        &qa.label,
                        rect(hit.rect.x + 36.0, hit.rect.y, hit.rect.w - 42.0, hit.rect.h),
                        12.0,
                        if is_curr { INK } else { INK2 },
                        is_curr,
                        false,
                    );
                }
            }
            _ => {}
        }
    }
    canvas.unclip();

    // 5. Main Content Area
    if tab.mode == TabMode::ThisPc {
        draw_this_pc_view(canvas, state, layout, shell_icons);
    } else if tab.mode == TabMode::Duplicates {
        draw_duplicates_view(canvas, state, layout);
    } else {
        draw_file_table(canvas, state, layout, shell_icons);
    }

    // 4.5 Live Accelerated Copy / Compact / Fast-Delete Strip
    if layout.progress_strip.h > 0.0 {
        draw_progress_strip(canvas, state, layout);
    }

    // 5. Status Bar
    let status_text = if let Some(err) = &tab.error {
        err.as_str()
    } else {
        state.status_msg.as_str()
    };
    let counts = if tab.mode == TabMode::ThisPc {
        let folders = state.quick_access.iter().filter(|q| !q.is_drive).count();
        let drives = state.quick_access.iter().filter(|q| q.is_drive).count();
        format!("This PC · {folders} folders · {drives} drives")
    } else if tab.mode == TabMode::Duplicates {
        format!(
            "{} groups · {} selected ({})",
            state.dup.groups.len(),
            state.dup.selected_paths.len(),
            format_bytes(state.dup.selected_bytes())
        )
    } else {
        let total = tab.visible_entries().len();
        let sel_n = tab.selected.len();
        if sel_n > 0 {
            format!(
                "{total} items · {sel_n} selected ({})",
                format_bytes(tab.selected_bytes())
            )
        } else {
            format!("{total} items")
        }
    };
    canvas.label(
        &counts,
        rect(layout.status_bar.x + 12.0, layout.status_bar.y, 320.0, layout.status_bar.h),
        11.0,
        INK2,
        false,
        false,
    );
    canvas.label_right(
        status_text,
        rect(
            layout.status_bar.x + 340.0,
            layout.status_bar.y,
            (layout.status_bar.w - 352.0).max(60.0),
            layout.status_bar.h,
        ),
        11.0,
        if tab.error.is_some() { DANGER } else { MUTED },
        false,
    );

    // 6. Right-Click Context Menu Overlay
    if state.context_menu.visible && !state.context_menu.items.is_empty() {
        canvas.fill(layout.context_rect, SURFACE, 8.0);
        canvas.border(layout.context_rect, BORDER, 1.0, 8.0);
        for hit in &layout.hits {
            if let HitId::ContextItem(idx) = hit.id {
                if let Some(item) = state.context_menu.items.get(idx) {
                    let hovered = state.hover == HitId::ContextItem(idx) && item.enabled;
                    if hovered {
                        canvas.fill(hit.rect, HOVER, 5.0);
                    }
                    let fg = if !item.enabled {
                        MUTED
                    } else if item.danger {
                        DANGER
                    } else {
                        INK
                    };
                    if item.checked {
                        canvas.label(
                            "v",
                            rect(hit.rect.x + 6.0, hit.rect.y, 16.0, hit.rect.h),
                            11.0,
                            ACCENT,
                            true,
                            true,
                        );
                    }
                    canvas.label(
                        item.label,
                        rect(hit.rect.x + 22.0, hit.rect.y, hit.rect.w - 96.0, hit.rect.h),
                        12.0,
                        fg,
                        false,
                        false,
                    );
                    if !item.shortcut.is_empty() {
                        canvas.label_right(
                            item.shortcut,
                            rect(hit.rect.right() - 82.0, hit.rect.y, 72.0, hit.rect.h),
                            10.5,
                            MUTED,
                            false,
                        );
                    }
                }
            }
        }
    }
}

fn draw_this_pc_view(
    canvas: &mut Canvas,
    state: &ExplorerState,
    layout: &LayoutData,
    shell_icons: &mut ShellIconCache,
) {
    let pad_x = 24.0;
    let main = layout.main_area;
    canvas.clip(main);
    let content_w = (main.w - pad_x * 2.0).max(200.0);
    let folders_count = state.quick_access.iter().filter(|q| !q.is_drive).count();
    let drives_count = state.quick_access.iter().filter(|q| q.is_drive).count();

    let mut cy = main.y + 22.0 - state.active().scroll_y;
    let f_header = format!("v  Folders ({folders_count})");
    canvas.label(&f_header, rect(main.x + pad_x, cy, 180.0, 20.0), 12.5, INK2, true, false);
    canvas.line(
        main.x + pad_x + 114.0,
        cy + 10.0,
        main.x + pad_x + content_w,
        cy + 10.0,
        BORDER,
        1.0,
    );
    cy += 28.0;

    let folder_card_w = 192.0;
    let folder_card_h = 58.0;
    let gap = 12.0;
    let f_cols = ((content_w + gap) / (folder_card_w + gap)).floor().max(1.0) as usize;
    let mut fi = 0usize;
    for (idx, qa) in state.quick_access.iter().enumerate() {
        if qa.is_drive {
            continue;
        }
        let col = fi % f_cols;
        let row = fi / f_cols;
        let card = rect(
            main.x + pad_x + col as f32 * (folder_card_w + gap),
            cy + row as f32 * (folder_card_h + gap),
            folder_card_w,
            folder_card_h,
        );
        let hovered = state.hover == HitId::ThisPcCard(idx);
        let drop_here = state
            .drop_highlight
            .as_ref()
            .is_some_and(|hl| hl.zone == DropTargetZone::ThisPcCard(idx));
        if drop_here {
            canvas.fill_rgba(card, ACCENT, 0.20, 5.0);
            canvas.border_rgba(card, ACCENT, 0.9, 1.3, 5.0);
        } else if hovered {
            canvas.fill(card, HOVER, 5.0);
        }
        if let Some(bmp) = shell_icons.for_known_path(&qa.path) {
            canvas.bitmap(bmp, rect(card.x + 10.0, card.y + 11.0, 36.0, 36.0));
        }
        canvas.label(
            &qa.label,
            rect(card.x + 56.0, card.y, card.w - 64.0, card.h),
            12.5,
            INK,
            false,
            false,
        );
        fi += 1;
    }

    let f_rows = if fi == 0 { 0 } else { fi.div_ceil(f_cols) };
    cy += f_rows as f32 * (folder_card_h + gap) + 22.0;

    let d_header = format!("v  Devices and drives ({drives_count})");
    canvas.label(&d_header, rect(main.x + pad_x, cy, 220.0, 20.0), 12.5, INK2, true, false);
    canvas.line(
        main.x + pad_x + 178.0,
        cy + 10.0,
        main.x + pad_x + content_w,
        cy + 10.0,
        BORDER,
        1.0,
    );
    cy += 28.0;

    let drive_card_w = 272.0;
    let drive_card_h = 74.0;
    let d_cols = ((content_w + gap) / (drive_card_w + gap)).floor().max(1.0) as usize;
    let mut di = 0usize;
    for (idx, qa) in state.quick_access.iter().enumerate() {
        if !qa.is_drive {
            continue;
        }
        let col = di % d_cols;
        let row = di / d_cols;
        let card = rect(
            main.x + pad_x + col as f32 * (drive_card_w + gap),
            cy + row as f32 * (drive_card_h + gap),
            drive_card_w,
            drive_card_h,
        );
        let hovered = state.hover == HitId::ThisPcCard(idx);
        let drop_here = state
            .drop_highlight
            .as_ref()
            .is_some_and(|hl| hl.zone == DropTargetZone::ThisPcCard(idx));
        if drop_here {
            canvas.fill_rgba(card, ACCENT, 0.20, 5.0);
            canvas.border_rgba(card, ACCENT, 0.9, 1.3, 5.0);
        } else if hovered {
            canvas.fill(card, HOVER, 5.0);
        }
        if let Some(bmp) = shell_icons.for_known_path(&qa.path) {
            canvas.bitmap(bmp, rect(card.x + 10.0, card.y + 16.0, 40.0, 40.0));
        }

        let tx = card.x + 60.0;
        let tw = card.w - 70.0;
        canvas.label(&qa.label, rect(tx, card.y + 10.0, tw, 18.0), 12.5, INK, false, false);

        let bar_bg = rect(tx, card.y + 33.0, tw, 10.0);
        canvas.fill(bar_bg, 0x3A3A3A, 2.0);
        if qa.total_bytes > 0 {
            let used_frac = ((qa.total_bytes.saturating_sub(qa.free_bytes)) as f32
                / qa.total_bytes as f32)
                .clamp(0.0, 1.0);
            let bar_fg = rect(
                bar_bg.x,
                bar_bg.y,
                (bar_bg.w * used_frac).max(4.0),
                bar_bg.h,
            );
            canvas.fill(bar_fg, if used_frac > 0.85 { WARN } else { ACCENT }, 2.0);
        }

        let cap = format!(
            "{} free of {}",
            format_bytes_short(qa.free_bytes),
            format_bytes_short(qa.total_bytes)
        );
        canvas.label(&cap, rect(tx, card.y + 47.0, tw, 18.0), 11.0, MUTED, false, false);
        di += 1;
    }
    canvas.unclip();
}

fn draw_file_table(
    canvas: &mut Canvas,
    state: &ExplorerState,
    layout: &LayoutData,
    shell_icons: &mut ShellIconCache,
) {
    let tab = state.active();

    // Column Header (authentic Windows 11 Explorer neutral surface with subtle vertical ticks)
    canvas.fill(layout.table_header, VOID, 0.0);
    canvas.line(
        layout.table_header.x,
        layout.table_header.bottom(),
        layout.table_header.right(),
        layout.table_header.bottom(),
        BORDER,
        1.0,
    );

    let sort_mark = |col: SortColumn| -> &'static str {
        if tab.sort_col == col {
            if tab.sort_asc { " ^" } else { " v" }
        } else {
            ""
        }
    };

    let is_recent = tab.mode == TabMode::Recent;
    let fourth_title = if is_recent {
        "Location".to_string()
    } else {
        format!("Size{}", sort_mark(SortColumn::Size))
    };
    let cols = [
        (SortColumn::Name, layout.col_name, format!("Name{}", sort_mark(SortColumn::Name)), false),
        (SortColumn::Modified, layout.col_modified, format!("Date modified{}", sort_mark(SortColumn::Modified)), false),
        (SortColumn::Type, layout.col_type, format!("Type{}", sort_mark(SortColumn::Type)), false),
        (SortColumn::Size, layout.col_size, fourth_title, !is_recent),
    ];
    for (ci, (col, r, title, right)) in cols.iter().enumerate() {
        if state.hover == HitId::ColHeader(*col) {
            canvas.fill(*r, HOVER, 0.0);
        }
        if ci > 0 {
            canvas.line(r.x, r.y + 7.0, r.x, r.bottom() - 7.0, BORDER, 1.0);
        }
        let inner = rect(r.x + 10.0, r.y, (r.w - 20.0).max(10.0), r.h);
        if *right {
            canvas.label_right(title, inner, 11.5, if tab.sort_col == *col { INK } else { INK2 }, false);
        } else {
            canvas.label(title, inner, 11.5, if tab.sort_col == *col { INK } else { INK2 }, false, false);
        }
    }

    // Virtualized Rows
    canvas.clip(layout.table_body);
    let entries = tab.visible_entries();

    if entries.is_empty() && state.input_mode != InlineInputMode::NewFolder {
        let msg = if tab.loading || tab.search_busy {
            "Loading..."
        } else if tab.mode == TabMode::SearchResults {
            "No matching files found."
        } else if is_recent {
            "No recent files found."
        } else {
            "This folder is empty."
        };
        canvas.label(msg, layout.table_body, 13.0, MUTED, false, true);
    }

    for hit in &layout.hits {
        if let HitId::FileRow(idx) = hit.id {
            let Some(item) = entries.get(idx) else {
                continue;
            };
            let selected = tab.selected.contains(&idx);
            let hovered = state.hover == HitId::FileRow(idx);
            let drop_here = state
                .drop_highlight
                .as_ref()
                .is_some_and(|hl| hl.zone == DropTargetZone::FileRow(idx));
            if drop_here {
                canvas.fill_rgba(hit.rect, ACCENT, 0.22, 4.0);
                canvas.border_rgba(hit.rect, ACCENT, 0.9, 1.3, 4.0);
            } else if selected {
                canvas.fill(hit.rect, ACTIVE, 4.0);
                canvas.fill(rect(hit.rect.x, hit.rect.y + 6.0, 3.0, hit.rect.h - 12.0), ACCENT, 1.5);
            } else if hovered {
                canvas.fill(hit.rect, 0x262626, 4.0);
            }

            let row_alpha = if state.is_path_cut(&item.path) { 0.55 } else { 1.0 };

            if let Some(bmp) = shell_icons.for_entry(&item.path, &item.name, item.is_dir) {
                canvas.bitmap_alpha(bmp, rect(hit.rect.x + 10.0, hit.rect.y + 7.0, 18.0, 18.0), row_alpha);
            }

            let name_cell = rect(
                hit.rect.x + 36.0,
                hit.rect.y,
                (layout.col_name.w - 44.0).max(40.0),
                hit.rect.h,
            );

            let renaming_this = matches!(
                &state.input_mode,
                InlineInputMode::Rename { target } if target == &item.path
            );
            if renaming_this {
                draw_textbox(canvas, name_cell, &state.text_box, 12.0, "", true);
            } else {
                canvas.text_aligned(
                    &item.name,
                    name_cell,
                    12.5,
                    INK,
                    row_alpha,
                    false,
                    TextAlign::Left,
                );
            }

            let mod_str = format_local_timestamp(item.modified);
            canvas.text_aligned(
                &mod_str,
                rect(layout.col_modified.x + 10.0, hit.rect.y, layout.col_modified.w - 16.0, hit.rect.h),
                11.5,
                MUTED,
                row_alpha,
                false,
                TextAlign::Left,
            );

            canvas.text_aligned(
                &item.kind_label,
                rect(layout.col_type.x + 10.0, hit.rect.y, layout.col_type.w - 16.0, hit.rect.h),
                11.5,
                MUTED,
                row_alpha,
                false,
                TextAlign::Left,
            );

            if is_recent {
                let loc = parent_dir(&item.path)
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                canvas.text_aligned(
                    &loc,
                    rect(layout.col_size.x + 10.0, hit.rect.y, (layout.col_size.w - 18.0).max(20.0), hit.rect.h),
                    11.5,
                    MUTED,
                    row_alpha,
                    false,
                    TextAlign::Left,
                );
            } else {
                let size_str = if item.is_dir {
                    match item.folder_bytes {
                        Some(b) => format_bytes(b),
                        None if tab.folder_sizes_busy => "...".into(),
                        None => "--".into(),
                    }
                } else {
                    format_bytes(item.size)
                };
                canvas.text_aligned(
                    &size_str,
                    rect(layout.col_size.x + 6.0, hit.rect.y, layout.col_size.w - 18.0, hit.rect.h),
                    11.5,
                    if item.folder_bytes.is_some() { INK2 } else { MUTED },
                    row_alpha,
                    false,
                    TextAlign::Right,
                );
            }
        }
    }

    if state
        .drop_highlight
        .as_ref()
        .is_some_and(|hl| hl.zone == DropTargetZone::ActiveFolder)
    {
        let drop_box = rect(
            layout.table_body.x + 2.0,
            layout.table_body.y + 2.0,
            (layout.table_body.w - 4.0).max(10.0),
            (layout.table_body.h - 4.0).max(10.0),
        );
        canvas.border_rgba(drop_box, ACCENT, 0.75, 1.5, 4.0);
    }

    if let Some(m) = state.marquee {
        if m.active {
            let mr = m.rect();
            if mr.w > 2.0 || mr.h > 2.0 {
                canvas.fill_rgba(mr, ACCENT, 0.16, 2.0);
                canvas.border_rgba(mr, ACCENT, 0.85, 1.0, 2.0);
            }
        }
    }

    // New Folder inline prompt banner at top of table body
    if state.input_mode == InlineInputMode::NewFolder {
        let modal = rect(
            layout.table_body.x + 14.0,
            layout.table_body.y + 8.0,
            (layout.table_body.w - 28.0).min(420.0),
            64.0,
        );
        canvas.fill(modal, RAIL, 8.0);
        canvas.border(modal, ACCENT, 1.2, 8.0);
        canvas.label(
            "New Folder Name (Enter to create, Esc to cancel)",
            rect(modal.x + 10.0, modal.y + 4.0, modal.w - 20.0, 20.0),
            11.0,
            INK2,
            true,
            false,
        );
        draw_textbox(
            canvas,
            rect(modal.x + 10.0, modal.y + 28.0, modal.w - 20.0, 28.0),
            &state.text_box,
            12.0,
            "New Folder",
            true,
        );
    }

    canvas.unclip();

    // Scrollbar
    draw_scrollbar(canvas, layout.scrollbar, tab.scroll_y, layout.total_content_h);
}

fn draw_duplicates_view(canvas: &mut Canvas, state: &ExplorerState, layout: &LayoutData) {
    // Top Duplicate Controls Bar
    canvas.fill(layout.dup_bar, RAIL, 0.0);
    canvas.line(
        layout.dup_bar.x,
        layout.dup_bar.bottom(),
        layout.dup_bar.right(),
        layout.dup_bar.bottom(),
        BORDER,
        1.0,
    );

    if state.input_mode == InlineInputMode::DupRoot {
        draw_textbox(canvas, layout.dup_root_rect, &state.text_box, 12.0, "Folder to scan...", true);
    } else {
        canvas.fill(layout.dup_root_rect, SURFACE, 6.0);
        canvas.border(layout.dup_root_rect, BORDER, 1.0, 6.0);
        let root_str = state.dup.root.to_string_lossy();
        canvas.label(
            &root_str,
            rect(
                layout.dup_root_rect.x + 8.0,
                layout.dup_root_rect.y,
                layout.dup_root_rect.w - 16.0,
                layout.dup_root_rect.h,
            ),
            12.0,
            INK,
            false,
            false,
        );
    }

    for hit in &layout.hits {
        match hit.id {
            HitId::DupScanBtn => {
                draw_button(
                    canvas,
                    hit.rect,
                    if state.dup.scanning { "Cancel" } else { "Scan" },
                    state.hover == hit.id,
                    state.dup.scanning,
                    true,
                    state.dup.scanning,
                );
            }
            HitId::DupSelectAllExceptFirst => {
                draw_button(
                    canvas,
                    hit.rect,
                    "Select All Except First",
                    state.hover == hit.id,
                    false,
                    !state.dup.groups.is_empty() && !state.dup.scanning,
                    false,
                );
            }
            HitId::DupMoveToRecycle => {
                draw_button(
                    canvas,
                    hit.rect,
                    "Move to Recycle Bin",
                    state.hover == hit.id,
                    false,
                    !state.dup.selected_paths.is_empty(),
                    true,
                );
            }
            _ => {}
        }
    }

    // Virtualized Duplicate Groups List
    canvas.clip(layout.dup_list);
    let rows = state.dup.rows();
    if rows.is_empty() {
        let msg = if state.dup.scanning {
            "Scanning files (size -> 4 KB hash -> SHA-256)..."
        } else {
            &state.dup.status
        };
        canvas.label(msg, layout.dup_list, 12.5, MUTED, false, true);
    } else {
        for hit in &layout.hits {
            if let HitId::DupRow(idx) = hit.id {
                let Some(row) = rows.get(idx) else {
                    continue;
                };
                match row {
                    DupRow::GroupHeader(gi) => {
                        if let Some(g) = state.dup.groups.get(*gi) {
                            canvas.fill(hit.rect, SURFACE, 5.0);
                            let short_hash = &g.hash_hex[..g.hash_hex.len().min(10)];
                            let waste = g.size.saturating_mul((g.paths.len() as u64).saturating_sub(1));
                            let title = format!(
                                "Group #{} · {} copies · {} each · {} reclaimable · SHA-256 {}",
                                gi + 1,
                                g.paths.len(),
                                format_bytes(g.size),
                                format_bytes(waste),
                                short_hash
                            );
                            canvas.label(
                                &title,
                                rect(hit.rect.x + 10.0, hit.rect.y, hit.rect.w - 20.0, hit.rect.h),
                                11.5,
                                ACCENT,
                                true,
                                false,
                            );
                        }
                    }
                    DupRow::FileItem { group_idx, file_idx } => {
                        if let Some(p) = state
                            .dup
                            .groups
                            .get(*group_idx)
                            .and_then(|g| g.paths.get(*file_idx))
                        {
                            let checked = state.dup.selected_paths.contains(p);
                            let focused = state.dup.focused_path.as_ref() == Some(p);
                            let hovered = state.hover == HitId::DupRow(idx);
                            if focused {
                                canvas.fill(hit.rect, ACTIVE, 5.0);
                            } else if hovered {
                                canvas.fill(hit.rect, HOVER, 5.0);
                            }

                            let chk = rect(hit.rect.x + 12.0, hit.rect.y + 6.0, 14.0, 14.0);
                            canvas.fill(chk, if checked { ACCENT } else { SURFACE }, 3.0);
                            canvas.border(chk, if checked { ACCENT } else { BORDER }, 1.0, 3.0);
                            if checked {
                                canvas.label("v", chk, 10.0, VOID, true, true);
                            }

                            let badge = if *file_idx == 0 { "[keep] " } else { "" };
                            let text = format!("{badge}{}", p.to_string_lossy());
                            canvas.label(
                                &text,
                                rect(hit.rect.x + 34.0, hit.rect.y, hit.rect.w - 44.0, hit.rect.h),
                                11.5,
                                if *file_idx == 0 { SUCCESS } else { INK2 },
                                false,
                                false,
                            );
                        }
                    }
                }
            }
        }
    }
    canvas.unclip();

    draw_scrollbar(
        canvas,
        rect(layout.dup_list.right() - 10.0, layout.dup_list.y, 10.0, layout.dup_list.h),
        state.dup.scroll_y,
        layout.total_content_h,
    );

    // Right-hand Preview Pane
    canvas.line(
        layout.dup_preview.x,
        layout.dup_preview.y,
        layout.dup_preview.x,
        layout.dup_preview.bottom(),
        BORDER,
        1.0,
    );
    let card = rect(
        layout.dup_preview.x + 12.0,
        layout.dup_preview.y + 12.0,
        (layout.dup_preview.w - 24.0).max(120.0),
        (layout.dup_preview.h - 24.0).max(120.0),
    );
    canvas.fill(card, SURFACE, 8.0);
    canvas.border(card, BORDER, 1.0, 8.0);

    canvas.label(
        "DUPLICATE PREVIEW",
        rect(card.x + 12.0, card.y + 10.0, card.w - 24.0, 18.0),
        10.5,
        MUTED,
        true,
        false,
    );

    if let Some(focused) = &state.dup.focused_path {
        let img_box = rect(
            card.x + 12.0,
            card.y + 34.0,
            (card.w - 24.0).max(40.0),
            (card.h - 140.0).clamp(80.0, 260.0),
        );
        canvas.fill(img_box, VOID, 6.0);
        canvas.border(img_box, BORDER, 1.0, 6.0);
        if let Some(bmp) = &state.dup.preview_bitmap {
            canvas.bitmap(bmp, rect(img_box.x + 4.0, img_box.y + 4.0, img_box.w - 8.0, img_box.h - 8.0));
        } else {
            let ext = Path::new(focused)
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_uppercase())
                .unwrap_or_else(|| "FILE".into());
            canvas.label(&ext, img_box, 16.0, MUTED, true, true);
        }

        let name = focused
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        canvas.label(
            &name,
            rect(card.x + 12.0, img_box.bottom() + 10.0, card.w - 24.0, 22.0),
            13.0,
            INK,
            true,
            false,
        );
        canvas.label(
            &state.dup.preview_meta,
            rect(card.x + 12.0, img_box.bottom() + 34.0, card.w - 24.0, 20.0),
            11.5,
            INK2,
            false,
            false,
        );
        let full_str = focused.to_string_lossy();
        canvas.label(
            &full_str,
            rect(
                card.x + 12.0,
                img_box.bottom() + 56.0,
                card.w - 24.0,
                (card.bottom() - img_box.bottom() - 64.0).max(20.0),
            ),
            11.0,
            MUTED,
            false,
            false,
        );
    } else {
        canvas.label(
            "Select a duplicate file to inspect.",
            card,
            12.0,
            MUTED,
            false,
            true,
        );
    }
}

fn draw_progress_strip(canvas: &mut Canvas, state: &ExplorerState, layout: &LayoutData) {
    let strip = layout.progress_strip;
    canvas.fill(strip, RAIL, 0.0);
    canvas.line(strip.x, strip.y, strip.right(), strip.y, BORDER, 1.0);

    if let Some(confirm) = &state.fast_delete_confirm {
        canvas.dot(strip.x + 16.0, strip.cy(), 4.0, DANGER);
        let msg = format!(
            "Permanently delete {}? Skips Recycle Bin and cannot be undone.",
            confirm.summary
        );
        canvas.label(
            &msg,
            rect(strip.x + 28.0, strip.y, (strip.w - 226.0).max(80.0), strip.h),
            11.5,
            WARN,
            true,
            false,
        );
        for hit in &layout.hits {
            match hit.id {
                HitId::BtnConfirmFastDelete => {
                    draw_button(
                        canvas,
                        hit.rect,
                        "Fast Delete",
                        state.hover == hit.id,
                        false,
                        true,
                        true,
                    );
                }
                HitId::BtnCancelFastDelete => {
                    draw_button(
                        canvas,
                        hit.rect,
                        "Cancel",
                        state.hover == hit.id,
                        false,
                        true,
                        false,
                    );
                }
                _ => {}
            }
        }
        return;
    }

    let Some(op) = &state.active_op else {
        return;
    };

    let pct = if op.bytes_total > 0 {
        ((op.bytes_done as f64 / op.bytes_total as f64) * 100.0).clamp(0.0, 100.0)
    } else if op.files_total > 0 {
        ((op.files_done as f64 / op.files_total as f64) * 100.0).clamp(0.0, 100.0)
    } else {
        0.0
    };

    let label = if op.cancelling {
        format!("Cancelling {}...", op.op_kind.label())
    } else if op.current_file.is_empty() {
        format!("{}...", op.op_kind.label())
    } else {
        format!("{} · {}", op.op_kind.label(), op.current_file)
    };

    let left_w = (strip.w * 0.28).clamp(140.0, 290.0);
    canvas.label(
        &label,
        rect(strip.x + 12.0, strip.y, left_w, strip.h),
        11.5,
        INK,
        true,
        false,
    );

    let cancel_reserve = 92.0;
    let stats_w = 216.0;
    let stats_x = (strip.right() - cancel_reserve - stats_w).max(strip.x + left_w + 30.0);
    let stats_text = if op.throughput_bps > 0
        && !matches!(
            op.op_kind,
            FileOpKind::NtfsCompress(_) | FileOpKind::NtfsUncompress
        )
    {
        let mb_s = op.throughput_bps as f64 / (1024.0 * 1024.0);
        format!(
            "{:.0}% · {:.1} MB/s · {}/{}",
            pct, mb_s, op.files_done, op.files_total
        )
    } else {
        format!("{:.0}% · {}/{}", pct, op.files_done, op.files_total)
    };
    canvas.label_right(
        &stats_text,
        rect(stats_x, strip.y, stats_w, strip.h),
        11.5,
        INK2,
        false,
    );

    let bar_x = strip.x + 12.0 + left_w + 12.0;
    let bar_w = (stats_x - bar_x - 12.0).max(40.0);
    let bar_track = rect(bar_x, strip.cy() - 4.0, bar_w, 8.0);
    canvas.fill(bar_track, SURFACE, 4.0);
    canvas.border(bar_track, BORDER, 1.0, 4.0);
    if pct > 0.0 {
        let fill_w = (bar_track.w * (pct as f32 / 100.0)).clamp(4.0, bar_track.w);
        canvas.fill(
            rect(bar_track.x, bar_track.y, fill_w, bar_track.h),
            if op.cancelling { DANGER } else { ACCENT },
            4.0,
        );
    }

    for hit in &layout.hits {
        if hit.id == HitId::BtnCancelOp {
            draw_button(
                canvas,
                hit.rect,
                "Cancel",
                state.hover == hit.id,
                false,
                !op.cancelling,
                true,
            );
        }
    }
}

fn draw_scrollbar(canvas: &mut Canvas, track: Rect, scroll_y: f32, total_h: f32) {
    if total_h <= track.h || track.h <= 10.0 {
        return;
    }
    let thumb_h = (track.h * track.h / total_h).clamp(24.0, track.h);
    let max_scroll = (total_h - track.h).max(1.0);
    let ratio = (scroll_y / max_scroll).clamp(0.0, 1.0);
    let ty = track.y + (track.h - thumb_h) * ratio;
    canvas.fill(rect(track.x + 2.0, ty, (track.w - 4.0).max(4.0), thumb_h), BORDER, 3.0);
}
