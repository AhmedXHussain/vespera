use smooth_core::date::{self, Date};
use smooth_core::edit::TextBox;
use smooth_core::{rect, Rect};
use smooth_platform::disk_tools::DuplicateGroup;
use std::collections::{BTreeSet, HashMap};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

// Authentic Windows 11 Dark Fluent neutral palette
pub const VOID: u32 = 0x191919;
pub const RAIL: u32 = 0x141414;
pub const CHROME: u32 = 0x1F1F1F;
pub const SURFACE: u32 = 0x242424;
pub const HOVER: u32 = 0x2C2C2C;
pub const ACTIVE: u32 = 0x333333;
pub const BORDER: u32 = 0x2D2D2D;
pub const ACCENT: u32 = 0x60CDFF;
pub const INK: u32 = 0xFFFFFF;
pub const INK2: u32 = 0xD0D0D0;
pub const MUTED: u32 = 0x8F8F8F;
pub const DANGER: u32 = 0xF1707A;
pub const WARN: u32 = 0xE89B3C;
pub const SUCCESS: u32 = 0x6CCB5F;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CliAction {
    OpenDir(PathBuf),
    RevealFile(PathBuf),
    OpenDuplicates(PathBuf),
}

pub fn default_home_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| PathBuf::from(r"C:\"))
}

pub fn parse_cli_args(args: &[String]) -> CliAction {
    parse_cli_args_with(
        args,
        default_home_dir(),
        |p| p.is_dir(),
        |p| p.is_file(),
    )
}

pub fn parse_cli_args_with<FD, FF>(
    args: &[String],
    default_home: PathBuf,
    is_dir: FD,
    is_file: FF,
) -> CliAction
where
    FD: Fn(&Path) -> bool,
    FF: Fn(&Path) -> bool,
{
    let tail: Vec<&str> = args.iter().skip(1).map(String::as_str).collect();
    if tail.is_empty() {
        return CliAction::OpenDir(default_home);
    }

    if tail[0].eq_ignore_ascii_case("--duplicates") {
        let dir = tail
            .get(1)
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(default_home);
        return CliAction::OpenDuplicates(dir);
    }

    if tail[0].eq_ignore_ascii_case("--reveal") {
        if let Some(target) = tail.get(1).map(PathBuf::from).filter(|p| !p.as_os_str().is_empty()) {
            return CliAction::RevealFile(target);
        }
        return CliAction::OpenDir(default_home);
    }

    let candidate = PathBuf::from(tail[0]);
    if candidate.as_os_str().is_empty() {
        return CliAction::OpenDir(default_home);
    }
    if is_dir(&candidate) {
        CliAction::OpenDir(candidate)
    } else if is_file(&candidate) || candidate.parent().is_some_and(&is_dir) {
        CliAction::RevealFile(candidate)
    } else {
        CliAction::OpenDir(candidate)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortColumn {
    Name,
    Modified,
    Type,
    Size,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabMode {
    ThisPc,
    Browse,
    Recent,
    SearchResults,
    Duplicates,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntryItem {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub modified: i64,
    pub kind_label: String,
    pub folder_bytes: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BreadcrumbSegment {
    pub label: String,
    pub path: PathBuf,
}

pub fn normalize_display_path(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    let stripped = if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw.into_owned()
    };
    let trimmed = stripped.trim_end_matches(['\\', '/']);
    if trimmed.len() == 2 && trimmed.as_bytes()[1] == b':' {
        PathBuf::from(format!("{trimmed}\\"))
    } else if trimmed.is_empty() && stripped.starts_with('\\') {
        PathBuf::from(r"\")
    } else if trimmed.is_empty() {
        PathBuf::from(r"C:\")
    } else {
        PathBuf::from(trimmed)
    }
}

pub fn path_cmp_key(path: &Path) -> String {
    let norm = normalize_display_path(path);
    norm.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

pub fn breadcrumbs(path: &Path) -> Vec<BreadcrumbSegment> {
    let norm = normalize_display_path(path);
    let mut segs = Vec::new();
    let mut acc = PathBuf::new();
    let mut prefix_buf = String::new();

    for comp in norm.components() {
        match comp {
            Component::Prefix(p) => {
                prefix_buf = p.as_os_str().to_string_lossy().into_owned();
                acc.push(comp.as_os_str());
            }
            Component::RootDir => {
                acc.push(comp.as_os_str());
                let label = if prefix_buf.is_empty() {
                    r"\".to_string()
                } else {
                    prefix_buf.clone()
                };
                segs.push(BreadcrumbSegment {
                    label,
                    path: acc.clone(),
                });
            }
            Component::Normal(part) => {
                acc.push(part);
                segs.push(BreadcrumbSegment {
                    label: part.to_string_lossy().into_owned(),
                    path: acc.clone(),
                });
            }
            Component::CurDir | Component::ParentDir => {}
        }
    }

    if segs.is_empty() {
        segs.push(BreadcrumbSegment {
            label: norm.to_string_lossy().into_owned(),
            path: norm,
        });
    }
    segs
}

pub fn dir_title(path: &Path) -> String {
    let norm = normalize_display_path(path);
    if let Some(name) = norm.file_name().map(|n| n.to_string_lossy().into_owned()) {
        if !name.is_empty() {
            return name;
        }
    }
    let s = norm.to_string_lossy().into_owned();
    if s.ends_with('\\') && s.len() == 3 {
        s[..2].to_string()
    } else {
        s
    }
}

pub fn parent_dir(path: &Path) -> Option<PathBuf> {
    let norm = normalize_display_path(path);
    norm.parent().filter(|p| !p.as_os_str().is_empty()).map(normalize_display_path)
}

pub fn parse_filename_query(raw: &str) -> Vec<String> {
    raw.split_whitespace()
        .map(|w| w.to_lowercase())
        .filter(|w| !w.is_empty())
        .collect()
}

pub fn file_kind_label(name: &str, is_dir: bool) -> String {
    if is_dir {
        return "Folder".into();
    }
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "" => "File".into(),
        "zip" => "ZIP Archive".into(),
        "7z" | "rar" | "tar" | "gz" => format!("{} Archive", ext.to_ascii_uppercase()),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "ico" | "svg" => {
            format!("{} Image", ext.to_ascii_uppercase())
        }
        "mp4" | "mkv" | "webm" | "mov" | "avi" => format!("{} Video", ext.to_ascii_uppercase()),
        "mp3" | "wav" | "flac" | "ogg" | "m4a" => format!("{} Audio", ext.to_ascii_uppercase()),
        "rs" => "Rust Source".into(),
        "toml" | "json" | "yaml" | "yml" | "xml" => format!("{} Data", ext.to_ascii_uppercase()),
        "txt" | "md" | "log" => "Text Document".into(),
        "pdf" => "PDF Document".into(),
        "exe" | "msi" => "Application".into(),
        "ps1" | "bat" | "cmd" | "sh" => "Script".into(),
        _ => format!("{} File", ext.to_ascii_uppercase()),
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MB {
        format!("{:.1} KB", b / KB)
    } else if b < GB {
        format!("{:.1} MB", b / MB)
    } else if b < TB {
        format!("{:.2} GB", b / GB)
    } else {
        format!("{:.2} TB", b / TB)
    }
}

pub fn format_bytes_short(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;
    let b = bytes as f64;
    if b < GB {
        format_bytes(bytes)
    } else if b < TB {
        let gb = b / GB;
        if gb >= 100.0 {
            format!("{gb:.0} GB")
        } else {
            format!("{gb:.1} GB")
        }
    } else {
        let tb = b / TB;
        if tb >= 100.0 {
            format!("{tb:.0} TB")
        } else {
            format!("{tb:.2} TB")
        }
    }
}

pub fn format_local_timestamp(local_secs: i64) -> String {
    if local_secs <= 0 {
        return "--".into();
    }
    let d = Date::of(local_secs);
    let mins = date::minutes(local_secs);
    let hh = mins / 60;
    let mm = mins % 60;
    format!("{:04}-{:02}-{:02} {:02}:{:02}", d.y, d.m, d.d, hh, mm)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewBitmap {
    pub id: u64,
    pub width: u32,
    pub height: u32,
    pub premultiplied: bool,
    pub pixels: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct TabState {
    pub id: u64,
    pub title: String,
    pub cwd: PathBuf,
    pub history: Vec<PathBuf>,
    pub history_idx: usize,
    pub entries: Vec<EntryItem>,
    pub selected: BTreeSet<usize>,
    pub anchor: Option<usize>,
    pub focus_idx: Option<usize>,
    pub scroll_y: f32,
    pub sort_col: SortColumn,
    pub sort_asc: bool,
    pub mode: TabMode,
    pub search_query: String,
    pub search_gen: u64,
    pub search_results: Vec<EntryItem>,
    pub search_busy: bool,
    pub loading: bool,
    pub folder_sizes_enabled: bool,
    pub folder_sizes_busy: bool,
    pub folder_sizes: HashMap<PathBuf, u64>,
    pub pending_reveal: Option<PathBuf>,
    pub pending_watch_refresh: bool,
    pub error: Option<String>,
}

impl TabState {
    pub fn new(id: u64, path: PathBuf) -> Self {
        let cwd = normalize_display_path(&path);
        let title = dir_title(&cwd);
        Self {
            id,
            title,
            cwd: cwd.clone(),
            history: vec![cwd],
            history_idx: 0,
            entries: Vec::new(),
            selected: BTreeSet::new(),
            anchor: None,
            focus_idx: None,
            scroll_y: 0.0,
            sort_col: SortColumn::Name,
            sort_asc: true,
            mode: TabMode::Browse,
            search_query: String::new(),
            search_gen: 0,
            search_results: Vec::new(),
            search_busy: false,
            loading: false,
            folder_sizes_enabled: false,
            folder_sizes_busy: false,
            folder_sizes: HashMap::new(),
            pending_reveal: None,
            pending_watch_refresh: false,
            error: None,
        }
    }

    pub fn new_this_pc(id: u64, fallback_dir: PathBuf) -> Self {
        let mut tab = Self::new(id, fallback_dir);
        tab.mode = TabMode::ThisPc;
        tab.title = "This PC".into();
        tab
    }

    pub fn new_recent(id: u64, fallback_dir: PathBuf) -> Self {
        let mut tab = Self::new(id, fallback_dir);
        tab.open_recent();
        tab
    }

    pub fn visible_entries(&self) -> &[EntryItem] {
        match self.mode {
            TabMode::SearchResults => &self.search_results,
            TabMode::ThisPc | TabMode::Browse | TabMode::Recent | TabMode::Duplicates => {
                &self.entries
            }
        }
    }

    pub fn remove_search_results(&mut self, deleted_paths: &[PathBuf]) {
        if deleted_paths.is_empty() || self.search_results.is_empty() {
            return;
        }
        let deleted_keys: Vec<String> = deleted_paths.iter().map(|p| path_cmp_key(p)).collect();
        let is_deleted = |p: &Path| -> bool {
            let k = path_cmp_key(p);
            deleted_keys.iter().any(|dk| {
                !dk.is_empty()
                    && (k == *dk
                        || (k.len() > dk.len()
                            && k.starts_with(dk.as_str())
                            && k.as_bytes()[dk.len()] == b'\\'))
            })
        };

        let prev_selected_keys: BTreeSet<String> = if self.mode == TabMode::SearchResults {
            self.selected
                .iter()
                .filter_map(|&i| self.search_results.get(i).map(|e| path_cmp_key(&e.path)))
                .collect()
        } else {
            BTreeSet::new()
        };
        let prev_anchor_key = if self.mode == TabMode::SearchResults {
            self.anchor
                .and_then(|i| self.search_results.get(i))
                .map(|e| path_cmp_key(&e.path))
        } else {
            None
        };

        self.search_results.retain(|e| !is_deleted(&e.path));

        if self.mode == TabMode::SearchResults {
            self.selected.clear();
            self.anchor = None;
            for (idx, item) in self.search_results.iter().enumerate() {
                let k = path_cmp_key(&item.path);
                if prev_selected_keys.contains(&k) {
                    self.selected.insert(idx);
                }
                if prev_anchor_key.as_ref() == Some(&k) {
                    self.anchor = Some(idx);
                }
            }
            if self.anchor.is_none() {
                self.anchor = self.selected.iter().next().copied();
            }
        }
    }

    pub fn rename_search_result(&mut self, old_path: &Path, new_path: &Path) -> bool {
        let old_norm = normalize_display_path(old_path);
        let old_key = path_cmp_key(&old_norm);
        let old_comp_count = old_norm.components().count();
        let new_norm = normalize_display_path(new_path);
        let new_name = new_norm
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if old_key.is_empty() || new_name.is_empty() {
            return false;
        }
        let mut updated = false;
        for item in &mut self.search_results {
            let item_norm = normalize_display_path(&item.path);
            let item_key = path_cmp_key(&item_norm);
            if item_key == old_key {
                item.name = new_name.clone();
                item.path = new_norm.clone();
                item.kind_label = file_kind_label(&item.name, item.is_dir);
                updated = true;
            } else if item_key.len() > old_key.len()
                && item_key.starts_with(old_key.as_str())
                && item_key.as_bytes()[old_key.len()] == b'\\'
            {
                let mut rebuilt = new_norm.clone();
                for comp in item_norm.components().skip(old_comp_count) {
                    rebuilt.push(comp.as_os_str());
                }
                item.path = rebuilt;
                updated = true;
            }
        }
        updated
    }

    pub fn can_back(&self) -> bool {
        self.history_idx > 0
    }

    pub fn can_forward(&self) -> bool {
        self.history_idx + 1 < self.history.len()
    }

    pub fn can_up(&self) -> bool {
        match self.mode {
            TabMode::ThisPc | TabMode::Recent => false,
            TabMode::Duplicates => parent_dir(&self.cwd).is_some(),
            TabMode::Browse | TabMode::SearchResults => true,
        }
    }

    pub fn open_this_pc(&mut self) {
        self.mode = TabMode::ThisPc;
        self.title = "This PC".into();
        self.selected.clear();
        self.anchor = None;
        self.scroll_y = 0.0;
        self.pending_watch_refresh = false;
        self.error = None;
    }

    pub fn open_recent(&mut self) {
        self.mode = TabMode::Recent;
        self.title = "Recent".into();
        self.sort_col = SortColumn::Modified;
        self.sort_asc = false;
        self.entries.clear();
        self.selected.clear();
        self.anchor = None;
        self.scroll_y = 0.0;
        self.loading = true;
        self.pending_watch_refresh = false;
        self.error = None;
    }

    pub fn navigate_to(&mut self, path: PathBuf) {
        let target = normalize_display_path(&path);
        if self.mode != TabMode::Browse {
            self.mode = TabMode::Browse;
            if self.sort_col == SortColumn::Modified && !self.sort_asc {
                self.sort_col = SortColumn::Name;
                self.sort_asc = true;
            }
        }
        if target != self.cwd {
            self.history.truncate(self.history_idx + 1);
            self.history.push(target.clone());
            self.history_idx = self.history.len() - 1;
            self.cwd = target;
        }
        self.title = dir_title(&self.cwd);
        self.selected.clear();
        self.anchor = None;
        self.scroll_y = 0.0;
        self.pending_watch_refresh = false;
        self.error = None;
    }

    pub fn go_back(&mut self) -> Option<PathBuf> {
        if !self.can_back() {
            return None;
        }
        self.history_idx -= 1;
        self.cwd = self.history[self.history_idx].clone();
        self.title = dir_title(&self.cwd);
        self.mode = TabMode::Browse;
        self.selected.clear();
        self.anchor = None;
        self.scroll_y = 0.0;
        Some(self.cwd.clone())
    }

    pub fn go_forward(&mut self) -> Option<PathBuf> {
        if !self.can_forward() {
            return None;
        }
        self.history_idx += 1;
        self.cwd = self.history[self.history_idx].clone();
        self.title = dir_title(&self.cwd);
        self.mode = TabMode::Browse;
        self.selected.clear();
        self.anchor = None;
        self.scroll_y = 0.0;
        Some(self.cwd.clone())
    }

    pub fn go_up(&mut self) -> Option<PathBuf> {
        let parent = parent_dir(&self.cwd)?;
        self.navigate_to(parent.clone());
        Some(parent)
    }

    pub fn set_entries(&mut self, mut items: Vec<EntryItem>) {
        if self.folder_sizes_enabled {
            for item in &mut items {
                if item.is_dir {
                    item.folder_bytes = self.folder_sizes.get(&item.path).copied();
                }
            }
        }
        self.entries = items;
        self.sort_entries();
        self.selected.clear();
        self.anchor = None;
    }

    pub fn set_entries_preserving_selection(&mut self, mut items: Vec<EntryItem>) {
        let prev_selected: BTreeSet<String> = self
            .selected
            .iter()
            .filter_map(|&i| self.entries.get(i).map(|e| path_cmp_key(&e.path)))
            .collect();
        let prev_anchor = self
            .anchor
            .and_then(|i| self.entries.get(i))
            .map(|e| path_cmp_key(&e.path));

        if self.folder_sizes_enabled {
            for item in &mut items {
                if item.is_dir {
                    item.folder_bytes = self.folder_sizes.get(&item.path).copied();
                }
            }
        }
        self.entries = items;
        self.sort_entries();
        self.selected.clear();
        self.anchor = None;
        if !prev_selected.is_empty() {
            for (idx, item) in self.entries.iter().enumerate() {
                let k = path_cmp_key(&item.path);
                if prev_selected.contains(&k) {
                    self.selected.insert(idx);
                }
                if prev_anchor.as_ref() == Some(&k) {
                    self.anchor = Some(idx);
                }
            }
            if self.anchor.is_none() {
                self.anchor = self.selected.iter().next().copied();
            }
        }
    }

    pub fn apply_folder_sizes(&mut self, sizes: HashMap<PathBuf, u64>) {
        self.folder_sizes = sizes;
        for item in &mut self.entries {
            if item.is_dir {
                item.folder_bytes = self.folder_sizes.get(&item.path).copied();
            }
        }
        if self.sort_col == SortColumn::Size {
            self.sort_entries();
        }
    }

    pub fn set_sort(&mut self, col: SortColumn) {
        if self.sort_col == col {
            self.sort_asc = !self.sort_asc;
        } else {
            self.sort_col = col;
            self.sort_asc = !matches!(col, SortColumn::Modified | SortColumn::Size);
        }
        self.sort_entries();
    }

    pub fn sort_entries(&mut self) {
        let col = self.sort_col;
        let asc = self.sort_asc;
        let group_dirs_first = self.mode != TabMode::Recent;
        let sort_slice = |list: &mut Vec<EntryItem>, sel: &mut BTreeSet<usize>, focus: &mut Option<usize>| {
            let selected_paths: BTreeSet<PathBuf> = sel
                .iter()
                .filter_map(|&i| list.get(i).map(|e| e.path.clone()))
                .collect();
            let focus_path = focus.and_then(|i| list.get(i).map(|e| e.path.clone()));
            list.sort_by(|a, b| {
                // Keep folders grouped before files for crisp Explorer navigation.
                if group_dirs_first {
                    let dir_ord = b.is_dir.cmp(&a.is_dir);
                    if dir_ord != std::cmp::Ordering::Equal {
                        return dir_ord;
                    }
                }
                let ord = match col {
                    SortColumn::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                    SortColumn::Modified => a.modified.cmp(&b.modified),
                    SortColumn::Type => a
                        .kind_label
                        .to_lowercase()
                        .cmp(&b.kind_label.to_lowercase())
                        .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
                    SortColumn::Size => {
                        let sa = if a.is_dir {
                            a.folder_bytes.unwrap_or(0)
                        } else {
                            a.size
                        };
                        let sb = if b.is_dir {
                            b.folder_bytes.unwrap_or(0)
                        } else {
                            b.size
                        };
                        sa.cmp(&sb)
                            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                    }
                };
                let ordered = if asc { ord } else { ord.reverse() };
                ordered.then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            });
            if !selected_paths.is_empty() {
                sel.clear();
                for (idx, item) in list.iter().enumerate() {
                    if selected_paths.contains(&item.path) {
                        sel.insert(idx);
                    }
                }
            }
            if let Some(fp) = focus_path {
                *focus = list.iter().position(|item| item.path == fp);
            }
        };
        if self.mode == TabMode::SearchResults {
            sort_slice(&mut self.search_results, &mut self.selected, &mut self.focus_idx);
        } else {
            sort_slice(&mut self.entries, &mut self.selected, &mut self.focus_idx);
        }
    }

    pub fn select_single(&mut self, idx: usize) {
        let len = self.visible_entries().len();
        self.selected.clear();
        if idx < len {
            self.selected.insert(idx);
            self.anchor = Some(idx);
            self.focus_idx = Some(idx);
        } else {
            self.anchor = None;
            self.focus_idx = None;
        }
    }

    pub fn toggle_select(&mut self, idx: usize) {
        let len = self.visible_entries().len();
        if idx >= len {
            return;
        }
        if !self.selected.remove(&idx) {
            self.selected.insert(idx);
        }
        self.anchor = Some(idx);
        self.focus_idx = Some(idx);
    }

    pub fn range_select(&mut self, idx: usize) {
        let len = self.visible_entries().len();
        if idx >= len {
            return;
        }
        let anchor = self.anchor.unwrap_or(idx).min(len.saturating_sub(1));
        let (lo, hi) = (anchor.min(idx), anchor.max(idx));
        self.selected.clear();
        for i in lo..=hi {
            self.selected.insert(i);
        }
        self.focus_idx = Some(idx);
    }

    pub fn select_all(&mut self) {
        let len = self.visible_entries().len();
        self.selected = (0..len).collect();
        if len > 0 {
            self.anchor = Some(0);
        }
    }

    pub fn selected_paths(&self) -> Vec<PathBuf> {
        let list = self.visible_entries();
        self.selected
            .iter()
            .filter_map(|&i| list.get(i).map(|e| e.path.clone()))
            .collect()
    }

    pub fn selected_items(&self) -> Vec<&EntryItem> {
        let list = self.visible_entries();
        self.selected.iter().filter_map(|&i| list.get(i)).collect()
    }

    pub fn selected_bytes(&self) -> u64 {
        let list = self.visible_entries();
        self.selected
            .iter()
            .filter_map(|&i| list.get(i))
            .map(|e| {
                if e.is_dir {
                    e.folder_bytes.unwrap_or(0)
                } else {
                    e.size
                }
            })
            .sum()
    }

    pub fn reveal_and_scroll(&mut self, target: &Path, viewport_h: f32, row_h: f32) -> bool {
        let target_low = normalize_display_path(target)
            .to_string_lossy()
            .to_lowercase();
        let found = self
            .visible_entries()
            .iter()
            .position(|e| normalize_display_path(&e.path).to_string_lossy().to_lowercase() == target_low);
        if let Some(idx) = found {
            self.select_single(idx);
            self.ensure_row_visible(idx, viewport_h, row_h);
            true
        } else {
            false
        }
    }

    pub fn ensure_row_visible(&mut self, idx: usize, viewport_h: f32, row_h: f32) {
        if row_h <= 0.0 || viewport_h <= 0.0 {
            return;
        }
        let top = idx as f32 * row_h;
        let bottom = top + row_h;
        if top < self.scroll_y {
            self.scroll_y = top;
        } else if bottom > self.scroll_y + viewport_h {
            self.scroll_y = (bottom - viewport_h).max(0.0);
        }
        let max_scroll = (self.visible_entries().len() as f32 * row_h - viewport_h).max(0.0);
        self.scroll_y = self.scroll_y.clamp(0.0, max_scroll);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DupRow {
    GroupHeader(usize),
    FileItem { group_idx: usize, file_idx: usize },
}

#[derive(Clone, Debug)]
pub struct DuplicateViewState {
    pub root: PathBuf,
    pub min_size: u64,
    pub scanning: bool,
    pub groups: Vec<DuplicateGroup>,
    pub selected_paths: BTreeSet<PathBuf>,
    pub focused_path: Option<PathBuf>,
    pub scroll_y: f32,
    pub preview_bitmap: Option<PreviewBitmap>,
    pub preview_meta: String,
    pub status: String,
}

impl DuplicateViewState {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root: normalize_display_path(&root),
            min_size: 1024,
            scanning: false,
            groups: Vec::new(),
            selected_paths: BTreeSet::new(),
            focused_path: None,
            scroll_y: 0.0,
            preview_bitmap: None,
            preview_meta: String::new(),
            status: "Choose a folder and click Scan to find exact SHA-256 duplicates.".into(),
        }
    }

    pub fn set_groups(&mut self, groups: Vec<DuplicateGroup>) {
        self.groups = groups;
        self.selected_paths.clear();
        self.focused_path = self
            .groups
            .first()
            .and_then(|g| g.paths.first().cloned());
        self.scroll_y = 0.0;
        let total_wasted = self.total_wasted_bytes();
        self.status = if self.groups.is_empty() {
            "No duplicates found.".into()
        } else {
            format!(
                "{} duplicate groups · {} reclaimable",
                self.groups.len(),
                format_bytes(total_wasted)
            )
        };
    }

    pub fn rows(&self) -> Vec<DupRow> {
        let mut out = Vec::new();
        for (gi, g) in self.groups.iter().enumerate() {
            out.push(DupRow::GroupHeader(gi));
            for fi in 0..g.paths.len() {
                out.push(DupRow::FileItem {
                    group_idx: gi,
                    file_idx: fi,
                });
            }
        }
        out
    }

    pub fn select_all_except_first(&mut self) {
        self.selected_paths.clear();
        for g in &self.groups {
            for p in g.paths.iter().skip(1) {
                self.selected_paths.insert(p.clone());
            }
        }
    }

    pub fn toggle_path(&mut self, path: &Path) {
        if !self.selected_paths.remove(path) {
            self.selected_paths.insert(path.to_path_buf());
        }
        self.focused_path = Some(path.to_path_buf());
    }

    pub fn remove_recycled(&mut self, recycled: &[PathBuf]) {
        let removed: BTreeSet<PathBuf> = recycled.iter().cloned().collect();
        self.selected_paths.retain(|p| !removed.contains(p));
        for g in &mut self.groups {
            g.paths.retain(|p| !removed.contains(p));
        }
        self.groups.retain(|g| g.paths.len() >= 2);
        if self
            .focused_path
            .as_ref()
            .is_some_and(|p| removed.contains(p))
        {
            self.focused_path = self
                .groups
                .first()
                .and_then(|g| g.paths.first().cloned());
            self.preview_bitmap = None;
            self.preview_meta.clear();
        }
        self.status = if self.groups.is_empty() {
            "All selected duplicates moved to Recycle Bin.".into()
        } else {
            format!(
                "{} duplicate groups remaining · {} reclaimable",
                self.groups.len(),
                format_bytes(self.total_wasted_bytes())
            )
        };
    }

    pub fn total_wasted_bytes(&self) -> u64 {
        self.groups
            .iter()
            .map(|g| g.size.saturating_mul((g.paths.len() as u64).saturating_sub(1)))
            .sum()
    }

    pub fn selected_bytes(&self) -> u64 {
        let mut total = 0u64;
        for g in &self.groups {
            for p in &g.paths {
                if self.selected_paths.contains(p) {
                    total = total.saturating_add(g.size);
                }
            }
        }
        total
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InlineInputMode {
    None,
    AddressBar,
    SearchBar,
    Rename { target: PathBuf },
    NewFolder,
    DupRoot,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipboardState {
    pub paths: Vec<PathBuf>,
    pub is_cut: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuickAccessItem {
    pub label: String,
    pub path: PathBuf,
    pub is_drive: bool,
    pub free_bytes: u64,
    pub total_bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NtfsAlgo {
    Xpress8k,
    Lzx,
}

impl NtfsAlgo {
    pub fn as_compact_flag(self) -> &'static str {
        match self {
            Self::Xpress8k => "/exe:xpress8k",
            Self::Lzx => "/exe:lzx",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Xpress8k => "XPRESS8K",
            Self::Lzx => "LZX",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileOpKind {
    Copy,
    Move,
    FastDelete,
    NtfsCompress(NtfsAlgo),
    NtfsUncompress,
}

impl FileOpKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Copy => "Copying",
            Self::Move => "Moving",
            Self::FastDelete => "Fast Deleting",
            Self::NtfsCompress(NtfsAlgo::Xpress8k) => "Compressing (XPRESS8K)",
            Self::NtfsCompress(NtfsAlgo::Lzx) => "Compressing (LZX)",
            Self::NtfsUncompress => "Uncompressing",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveOpProgress {
    pub op_id: u64,
    pub op_kind: FileOpKind,
    pub current_file: String,
    pub files_done: usize,
    pub files_total: usize,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub throughput_bps: u64,
    pub cancelling: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FastDeleteConfirm {
    pub paths: Vec<PathBuf>,
    pub summary: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FileSettings {
    #[serde(default)]
    pub show_hidden: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DropTargetZone {
    FileRow(usize),
    SidebarItem(usize),
    Breadcrumb(usize),
    ThisPcCard(usize),
    ActiveFolder,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropHighlight {
    pub zone: DropTargetZone,
    pub dest_dir: PathBuf,
    pub effect: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MarqueeState {
    pub active: bool,
    pub anchor_x: f32,
    pub anchor_y: f32,
    pub current_x: f32,
    pub current_y: f32,
}

impl MarqueeState {
    pub fn rect(&self) -> Rect {
        let x0 = self.anchor_x.min(self.current_x);
        let y0 = self.anchor_y.min(self.current_y);
        let x1 = self.anchor_x.max(self.current_x);
        let y1 = self.anchor_y.max(self.current_y);
        rect(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
    }
}

#[derive(Clone, Debug, Default)]
pub struct TypeAheadState {
    pub buf: String,
    pub last_at: Option<Instant>,
}

impl TypeAheadState {
    pub const TIMEOUT: Duration = Duration::from_millis(900);

    pub fn clear(&mut self) {
        self.buf.clear();
        self.last_at = None;
    }

    pub fn push_char(
        &mut self,
        ch: char,
        now: Instant,
        entries: &[EntryItem],
        current_sel: Option<usize>,
    ) -> Option<usize> {
        if entries.is_empty() || ch.is_control() || ch == ' ' {
            return None;
        }
        if self
            .last_at
            .is_some_and(|prev| now.saturating_duration_since(prev) > Self::TIMEOUT)
        {
            self.buf.clear();
        }
        for lc in ch.to_lowercase() {
            self.buf.push(lc);
        }
        self.last_at = Some(now);

        let chars: Vec<char> = self.buf.chars().collect();
        if chars.len() >= 2 && chars.iter().all(|&c| c == chars[0]) {
            let first = chars[0];
            let mut prefix = String::new();
            prefix.push(first);
            // If an entry literally starts with the repeated string (e.g. "aa..."), prefer it;
            // otherwise cycle through entries starting with `first`.
            if let Some(exact) = entries
                .iter()
                .position(|e| e.name.to_lowercase().starts_with(&self.buf))
            {
                return Some(exact);
            }
            let start = current_sel.map_or(0, |i| (i + 1) % entries.len());
            for offset in 0..entries.len() {
                let idx = (start + offset) % entries.len();
                if entries[idx].name.to_lowercase().starts_with(&prefix) {
                    return Some(idx);
                }
            }
            return None;
        }

        let start = if chars.len() == 1 {
            current_sel.map_or(0, |i| (i + 1) % entries.len())
        } else {
            current_sel.unwrap_or(0) % entries.len()
        };

        for offset in 0..entries.len() {
            let idx = (start + offset) % entries.len();
            if entries[idx].name.to_lowercase().starts_with(&self.buf) {
                return Some(idx);
            }
        }
        if chars.len() > 1 {
            for offset in 0..entries.len() {
                let idx = (start + offset) % entries.len();
                if entries[idx].name.to_lowercase().contains(&self.buf) {
                    return Some(idx);
                }
            }
        }
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextAction {
    Open,
    OpenInNewTab,
    OpenContainingFolder,
    OpenInTerminal,
    Copy,
    CopyPath,
    Cut,
    Paste,
    Rename,
    Zip,
    Extract,
    CompactXpress8k,
    CompactLzx,
    Uncompress,
    Delete,
    FastDelete,
    NewFolder,
    ScanDuplicates,
    ToggleHidden,
    Refresh,
    Properties,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextMenuItem {
    pub label: &'static str,
    pub shortcut: &'static str,
    pub action: ContextAction,
    pub enabled: bool,
    pub danger: bool,
    pub checked: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ContextMenuState {
    pub visible: bool,
    pub x: f32,
    pub y: f32,
    pub target_path: Option<PathBuf>,
    pub target_is_dir: bool,
    pub from_selection: bool,
    pub items: Vec<ContextMenuItem>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HitId {
    None,
    Tab(usize),
    TabClose(usize),
    NewTab,
    NavBack,
    NavForward,
    NavUp,
    NavRefresh,
    Breadcrumb(usize),
    AddressBar,
    SearchBar,
    BtnNewFolder,
    BtnCut,
    BtnCopy,
    BtnPaste,
    BtnRename,
    BtnDelete,
    BtnZip,
    BtnExtract,
    BtnCompact,
    BtnFolderSizes,
    BtnShowHidden,
    BtnDuplicates,
    BtnCancelOp,
    BtnConfirmFastDelete,
    BtnCancelFastDelete,
    SidebarRecent,
    SidebarItem(usize),
    ThisPcNav,
    ThisPcCard(usize),
    ColHeader(SortColumn),
    FileRow(usize),
    FileTableEmpty,
    ScrollbarTrack,
    ContextItem(usize),
    DupRootEdit,
    DupScanBtn,
    DupSelectAllExceptFirst,
    DupMoveToRecycle,
    DupRow(usize),
}

pub struct ExplorerState {
    pub tabs: Vec<TabState>,
    pub active_tab: usize,
    pub next_tab_id: u64,
    pub quick_access: Vec<QuickAccessItem>,
    pub clipboard: Option<ClipboardState>,
    pub input_mode: InlineInputMode,
    pub text_box: TextBox,
    pub dup: DuplicateViewState,
    pub context_menu: ContextMenuState,
    pub active_op: Option<ActiveOpProgress>,
    pub fast_delete_confirm: Option<FastDeleteConfirm>,
    pub status_msg: String,
    pub hover: HitId,
    pub width: f32,
    pub height: f32,
    pub show_hidden: bool,
    pub drop_highlight: Option<DropHighlight>,
    pub marquee: Option<MarqueeState>,
    pub typeahead: TypeAheadState,
    pub in_drag_drop: bool,
    pub sidebar_scroll_y: f32,
}

impl ExplorerState {
    pub fn new(initial_dir: PathBuf) -> Self {
        let dir = normalize_display_path(&initial_dir);
        let tab = TabState::new(1, dir.clone());
        Self {
            tabs: vec![tab],
            active_tab: 0,
            next_tab_id: 2,
            quick_access: Vec::new(),
            clipboard: None,
            input_mode: InlineInputMode::None,
            text_box: TextBox::default(),
            dup: DuplicateViewState::new(dir),
            context_menu: ContextMenuState::default(),
            active_op: None,
            fast_delete_confirm: None,
            status_msg: "Ready".into(),
            hover: HitId::None,
            width: 1180.0,
            height: 760.0,
            show_hidden: false,
            drop_highlight: None,
            marquee: None,
            typeahead: TypeAheadState::default(),
            in_drag_drop: false,
            sidebar_scroll_y: 0.0,
        }
    }

    pub fn active(&self) -> &TabState {
        &self.tabs[self.active_tab]
    }

    pub fn active_mut(&mut self) -> &mut TabState {
        &mut self.tabs[self.active_tab]
    }

    pub fn new_tab(&mut self, path: PathBuf) -> usize {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let tab = TabState::new(id, path);
        self.tabs.push(tab);
        self.active_tab = self.tabs.len() - 1;
        self.input_mode = InlineInputMode::None;
        self.context_menu.visible = false;
        self.typeahead.clear();
        self.active_tab
    }

    pub fn close_tab(&mut self, idx: usize) -> bool {
        if self.tabs.len() <= 1 || idx >= self.tabs.len() {
            return false;
        }
        self.tabs.remove(idx);
        if self.active_tab >= self.tabs.len() {
            self.active_tab = self.tabs.len() - 1;
        } else if idx < self.active_tab {
            self.active_tab -= 1;
        }
        self.input_mode = InlineInputMode::None;
        self.context_menu.visible = false;
        self.typeahead.clear();
        true
    }

    pub fn next_tab(&mut self) {
        if self.tabs.len() > 1 {
            self.active_tab = (self.active_tab + 1) % self.tabs.len();
            self.input_mode = InlineInputMode::None;
            self.context_menu.visible = false;
            self.typeahead.clear();
        }
    }

    pub fn switch_tab(&mut self, idx: usize) {
        if idx < self.tabs.len() {
            self.active_tab = idx;
            self.input_mode = InlineInputMode::None;
            self.context_menu.visible = false;
            self.typeahead.clear();
        }
    }

    pub fn new_tab_this_pc(&mut self, fallback_dir: PathBuf) -> usize {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let tab = TabState::new_this_pc(id, fallback_dir);
        self.tabs.push(tab);
        self.active_tab = self.tabs.len() - 1;
        self.input_mode = InlineInputMode::None;
        self.context_menu.visible = false;
        self.typeahead.clear();
        self.active_tab
    }

    pub fn new_tab_recent(&mut self, fallback_dir: PathBuf) -> usize {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let tab = TabState::new_recent(id, fallback_dir);
        self.tabs.push(tab);
        self.active_tab = self.tabs.len() - 1;
        self.input_mode = InlineInputMode::None;
        self.context_menu.visible = false;
        self.typeahead.clear();
        self.active_tab
    }

    pub fn is_path_cut(&self, path: &Path) -> bool {
        let Some(clip) = &self.clipboard else {
            return false;
        };
        if !clip.is_cut {
            return false;
        }
        let key = path_cmp_key(path);
        !key.is_empty() && clip.paths.iter().any(|p| path_cmp_key(p) == key)
    }

    pub fn start_address_edit(&mut self) {
        let path_str = if self.active().mode == TabMode::Duplicates {
            self.dup.root.to_string_lossy().into_owned()
        } else if matches!(self.active().mode, TabMode::ThisPc | TabMode::Recent) {
            String::new()
        } else {
            self.active().cwd.to_string_lossy().into_owned()
        };
        self.input_mode = if self.active().mode == TabMode::Duplicates {
            InlineInputMode::DupRoot
        } else {
            InlineInputMode::AddressBar
        };
        self.text_box = TextBox::new(&path_str);
        self.text_box.select_all();
        self.context_menu.visible = false;
    }

    pub fn start_search_edit(&mut self) {
        let q = self.active().search_query.clone();
        self.input_mode = InlineInputMode::SearchBar;
        self.text_box = TextBox::new(&q);
        self.text_box.select_all();
        self.context_menu.visible = false;
    }

    pub fn start_rename(&mut self) -> bool {
        if matches!(
            self.active().mode,
            TabMode::Duplicates | TabMode::ThisPc | TabMode::Recent
        ) {
            return false;
        }
        let Some(&idx) = self.active().selected.iter().next() else {
            return false;
        };
        let Some(item) = self.active().visible_entries().get(idx).cloned() else {
            return false;
        };
        self.input_mode = InlineInputMode::Rename { target: item.path };
        self.text_box = TextBox::new(&item.name);
        // Select stem before extension for files, or full name for folders.
        if !item.is_dir {
            if let Some(dot) = item.name.rfind('.') {
                if dot > 0 {
                    let stem_chars = item.name[..dot].chars().count();
                    self.text_box.anchor = 0;
                    self.text_box.caret = stem_chars;
                    return true;
                }
            }
        }
        self.text_box.select_all();
        true
    }

    pub fn start_new_folder(&mut self) {
        if self.active().mode != TabMode::Browse {
            return;
        }
        self.input_mode = InlineInputMode::NewFolder;
        self.text_box = TextBox::new("New Folder");
        self.text_box.select_all();
        self.context_menu.visible = false;
    }

    pub fn start_fast_delete_confirm(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let summary = if paths.len() == 1 {
            paths[0]
                .file_name()
                .map(|n| format!("\"{}\"", n.to_string_lossy()))
                .unwrap_or_else(|| "1 item".into())
        } else {
            format!("{} items", paths.len())
        };
        self.fast_delete_confirm = Some(FastDeleteConfirm { paths, summary });
        self.context_menu.visible = false;
    }

    pub fn cancel_input(&mut self) {
        self.input_mode = InlineInputMode::None;
        self.text_box = TextBox::default();
    }

    pub fn open_context_menu(&mut self, x: f32, y: f32, row_hit: Option<usize>, has_clipboard: bool) {
        fn item(
            label: &'static str,
            shortcut: &'static str,
            action: ContextAction,
            enabled: bool,
            danger: bool,
        ) -> ContextMenuItem {
            ContextMenuItem {
                label,
                shortcut,
                action,
                enabled,
                danger,
                checked: false,
            }
        }

        if let Some(idx) = row_hit {
            if !self.active().selected.contains(&idx) {
                self.active_mut().select_single(idx);
            }
        }
        let mode = self.active().mode;
        let sel = self.active().selected_items();
        let has_sel = !sel.is_empty();
        let single_zip = sel.len() == 1
            && !sel[0].is_dir
            && sel[0].name.to_ascii_lowercase().ends_with(".zip");
        let single_dir = sel.len() == 1 && sel[0].is_dir;
        let target_path = if sel.len() == 1 {
            Some(sel[0].path.clone())
        } else {
            Some(self.active().cwd.clone())
        };
        let target_is_dir = if sel.len() == 1 {
            sel[0].is_dir
        } else {
            mode == TabMode::Browse
        };
        let has_clip = has_clipboard
            || self
                .clipboard
                .as_ref()
                .is_some_and(|c| !c.paths.is_empty());

        let mut items = Vec::new();
        if mode == TabMode::Recent {
            if has_sel {
                items.push(item("Open", "Enter", ContextAction::Open, sel.len() == 1, false));
                if single_dir {
                    items.push(item("Open in New Tab", "", ContextAction::OpenInNewTab, true, false));
                }
                items.push(item(
                    "Open Containing Folder",
                    "",
                    ContextAction::OpenContainingFolder,
                    sel.len() == 1,
                    false,
                ));
                items.push(item("Copy", "Ctrl+C", ContextAction::Copy, true, false));
                items.push(item("Copy as path", "Ctrl+Shift+C", ContextAction::CopyPath, true, false));
                items.push(item("Properties", "Alt+Enter", ContextAction::Properties, true, false));
            } else {
                items.push(item("Refresh", "F5", ContextAction::Refresh, true, false));
            }
            self.context_menu = ContextMenuState {
                visible: true,
                x,
                y,
                target_path,
                target_is_dir,
                from_selection: has_sel,
                items,
            };
            return;
        }

        if has_sel {
            items.push(item("Open", "Enter", ContextAction::Open, sel.len() == 1, false));
            if single_dir {
                items.push(item("Open in New Tab", "", ContextAction::OpenInNewTab, true, false));
                items.push(item("Open in Terminal", "", ContextAction::OpenInTerminal, true, false));
            }
            items.push(item("Copy", "Ctrl+C", ContextAction::Copy, true, false));
            items.push(item("Copy as path", "Ctrl+Shift+C", ContextAction::CopyPath, true, false));
            items.push(item("Cut", "Ctrl+X", ContextAction::Cut, true, false));
            items.push(item(
                "Paste",
                "Ctrl+V",
                ContextAction::Paste,
                has_clip && mode == TabMode::Browse,
                false,
            ));
            items.push(item("Rename", "F2", ContextAction::Rename, sel.len() == 1, false));
            items.push(item("Zip", "", ContextAction::Zip, true, false));
            if single_zip {
                items.push(item("Extract", "", ContextAction::Extract, true, false));
            }
            if single_dir {
                items.push(item("Find Duplicates", "", ContextAction::ScanDuplicates, true, false));
            }
            items.push(item("Compress (XPRESS8K)", "", ContextAction::CompactXpress8k, true, false));
            items.push(item("Compress (LZX)", "", ContextAction::CompactLzx, true, false));
            items.push(item("Uncompress", "", ContextAction::Uncompress, true, false));
            items.push(item("Delete to Recycle Bin", "Del", ContextAction::Delete, true, true));
            items.push(item("Fast Delete (Permanent)", "Shift+Del", ContextAction::FastDelete, true, true));
            items.push(item("Properties", "Alt+Enter", ContextAction::Properties, true, false));
        } else if mode == TabMode::Browse {
            items.push(item("Paste", "Ctrl+V", ContextAction::Paste, has_clip, false));
            items.push(item("New Folder", "Ctrl+Shift+N", ContextAction::NewFolder, true, false));
            items.push(item("Open in Terminal", "", ContextAction::OpenInTerminal, true, false));
            items.push(item("Copy Path", "Ctrl+Shift+C", ContextAction::CopyPath, true, false));
            items.push(ContextMenuItem {
                label: "Show Hidden Files",
                shortcut: "Ctrl+H",
                action: ContextAction::ToggleHidden,
                enabled: true,
                danger: false,
                checked: self.show_hidden,
            });
            items.push(item("Refresh", "F5", ContextAction::Refresh, true, false));
            items.push(item("Find Duplicates Here", "", ContextAction::ScanDuplicates, true, false));
            let non_root = parent_dir(&self.active().cwd).is_some();
            items.push(item("Compress (XPRESS8K)", "", ContextAction::CompactXpress8k, non_root, false));
            items.push(item("Compress (LZX)", "", ContextAction::CompactLzx, non_root, false));
            items.push(item("Uncompress", "", ContextAction::Uncompress, non_root, false));
            items.push(item("Properties", "Alt+Enter", ContextAction::Properties, true, false));
        }

        self.context_menu = ContextMenuState {
            visible: true,
            x,
            y,
            target_path,
            target_is_dir,
            from_selection: has_sel,
            items,
        };
    }

    pub fn open_target_context_menu(
        &mut self,
        x: f32,
        y: f32,
        target: PathBuf,
        is_drive: bool,
    ) {
        let mut items = vec![
            ContextMenuItem {
                label: "Open",
                shortcut: "",
                action: ContextAction::Open,
                enabled: true,
                danger: false,
                checked: false,
            },
            ContextMenuItem {
                label: "Open in New Tab",
                shortcut: "",
                action: ContextAction::OpenInNewTab,
                enabled: true,
                danger: false,
                checked: false,
            },
            ContextMenuItem {
                label: "Open in Terminal",
                shortcut: "",
                action: ContextAction::OpenInTerminal,
                enabled: true,
                danger: false,
                checked: false,
            },
            ContextMenuItem {
                label: "Copy as path",
                shortcut: "Ctrl+Shift+C",
                action: ContextAction::CopyPath,
                enabled: true,
                danger: false,
                checked: false,
            },
            ContextMenuItem {
                label: "Find Duplicates",
                shortcut: "",
                action: ContextAction::ScanDuplicates,
                enabled: true,
                danger: false,
                checked: false,
            },
        ];
        if !is_drive && parent_dir(&target).is_some() {
            items.push(ContextMenuItem {
                label: "Compress (XPRESS8K)",
                shortcut: "",
                action: ContextAction::CompactXpress8k,
                enabled: true,
                danger: false,
                checked: false,
            });
        }
        items.push(ContextMenuItem {
            label: "Properties",
            shortcut: "Alt+Enter",
            action: ContextAction::Properties,
            enabled: true,
            danger: false,
            checked: false,
        });
        self.context_menu = ContextMenuState {
            visible: true,
            x,
            y,
            target_path: Some(target),
            target_is_dir: true,
            from_selection: false,
            items,
        };
    }

    pub fn open_empty_this_pc_menu(&mut self, x: f32, y: f32) {
        self.context_menu = ContextMenuState {
            visible: true,
            x,
            y,
            target_path: None,
            target_is_dir: false,
            from_selection: false,
            items: vec![
                ContextMenuItem {
                    label: "Show Hidden Files",
                    shortcut: "Ctrl+H",
                    action: ContextAction::ToggleHidden,
                    enabled: true,
                    danger: false,
                    checked: self.show_hidden,
                },
                ContextMenuItem {
                    label: "Refresh",
                    shortcut: "F5",
                    action: ContextAction::Refresh,
                    enabled: true,
                    danger: false,
                    checked: false,
                },
            ],
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &str) -> String {
        v.to_string()
    }

    fn item(name: &str, is_dir: bool, size: u64, modified: i64) -> EntryItem {
        EntryItem {
            name: name.into(),
            path: PathBuf::from(format!(r"C:\Root\{name}")),
            is_dir,
            size,
            modified,
            kind_label: file_kind_label(name, is_dir),
            folder_bytes: None,
        }
    }

    #[test]
    fn cli_parsing_handles_all_modes() {
        let home = PathBuf::from(r"C:\Users\Ahmed");
        assert_eq!(
            parse_cli_args_with(&[s("Vespera.Files.exe")], home.clone(), |_| true, |_| false),
            CliAction::OpenDir(home.clone())
        );
        assert_eq!(
            parse_cli_args_with(
                &[s("exe"), s("--reveal"), s(r"D:\Work\note.txt")],
                home.clone(),
                |_| false,
                |_| false,
            ),
            CliAction::RevealFile(PathBuf::from(r"D:\Work\note.txt"))
        );
        assert_eq!(
            parse_cli_args_with(
                &[s("exe"), s("--duplicates"), s(r"D:\Photos")],
                home.clone(),
                |_| true,
                |_| false,
            ),
            CliAction::OpenDuplicates(PathBuf::from(r"D:\Photos"))
        );
        assert_eq!(
            parse_cli_args_with(
                &[s("exe"), s(r"D:\Work\report.pdf")],
                home.clone(),
                |p| p == Path::new(r"D:\Work"),
                |p| p == Path::new(r"D:\Work\report.pdf"),
            ),
            CliAction::RevealFile(PathBuf::from(r"D:\Work\report.pdf"))
        );
        assert_eq!(
            parse_cli_args_with(
                &[s("exe"), s(r"D:\Work")],
                home,
                |p| p == Path::new(r"D:\Work"),
                |_| false,
            ),
            CliAction::OpenDir(PathBuf::from(r"D:\Work"))
        );
    }

    #[test]
    fn breadcrumbs_parse_drive_nested_and_unc_paths() {
        let b1 = breadcrumbs(Path::new(r"C:\Users\Alice\Documents"));
        assert_eq!(
            b1.iter().map(|s| (s.label.as_str(), s.path.to_str().unwrap())).collect::<Vec<_>>(),
            vec![
                ("C:", r"C:\"),
                ("Users", r"C:\Users"),
                ("Alice", r"C:\Users\Alice"),
                ("Documents", r"C:\Users\Alice\Documents"),
            ]
        );

        let b2 = breadcrumbs(Path::new(r"\\?\D:\"));
        assert_eq!(b2.len(), 1);
        assert_eq!(b2[0].label, "D:");
        assert_eq!(b2[0].path, PathBuf::from(r"D:\"));

        let b3 = breadcrumbs(Path::new(r"\\nas\media\movies"));
        assert_eq!(b3.len(), 2);
        assert_eq!(b3[0].label, r"\\nas\media");
        assert_eq!(b3[1].label, "movies");
    }

    #[test]
    fn tabs_create_switch_wrap_and_close_safely() {
        let mut st = ExplorerState::new(PathBuf::from(r"C:\A"));
        assert_eq!(st.tabs.len(), 1);
        assert!(!st.close_tab(0), "must keep at least one tab open");

        st.new_tab(PathBuf::from(r"D:\B"));
        st.new_tab(PathBuf::from(r"E:\C"));
        assert_eq!(st.tabs.len(), 3);
        assert_eq!(st.active_tab, 2);

        st.next_tab();
        assert_eq!(st.active_tab, 0);
        st.next_tab();
        assert_eq!(st.active_tab, 1);

        assert!(st.close_tab(0));
        assert_eq!(st.tabs.len(), 2);
        assert_eq!(st.active_tab, 0);
    }

    #[test]
    fn navigation_history_back_forward_up() {
        let mut tab = TabState::new(1, PathBuf::from(r"C:\Users"));
        assert!(!tab.can_back());
        assert!(tab.can_up());

        tab.navigate_to(PathBuf::from(r"C:\Users\Dev"));
        tab.navigate_to(PathBuf::from(r"C:\Users\Dev\Src"));
        assert!(tab.can_back());
        assert!(!tab.can_forward());

        assert_eq!(tab.go_back(), Some(PathBuf::from(r"C:\Users\Dev")));
        assert!(tab.can_forward());
        assert_eq!(tab.go_back(), Some(PathBuf::from(r"C:\Users")));
        assert_eq!(tab.go_forward(), Some(PathBuf::from(r"C:\Users\Dev")));

        // Navigating after Back truncates forward stack.
        tab.navigate_to(PathBuf::from(r"D:\Archive"));
        assert!(!tab.can_forward());
        assert_eq!(tab.go_up(), Some(PathBuf::from(r"D:\")));
        assert_eq!(tab.go_up(), None);
    }

    #[test]
    fn sorting_keeps_folders_first_and_respects_all_columns() {
        let mut tab = TabState::new(1, PathBuf::from(r"C:\Root"));
        let mut dir_b = item("Beta", true, 0, 100);
        dir_b.folder_bytes = Some(500);
        let mut dir_a = item("alpha", true, 0, 200);
        dir_a.folder_bytes = Some(2000);
        let f_zip = item("pack.zip", false, 300, 150);
        let f_txt = item("notes.txt", false, 900, 300);

        tab.set_entries(vec![f_zip, dir_b, f_txt, dir_a]);
        assert_eq!(
            tab.entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            vec!["alpha", "Beta", "notes.txt", "pack.zip"]
        );

        tab.set_sort(SortColumn::Size); // default descending
        assert_eq!(
            tab.entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            vec!["alpha", "Beta", "notes.txt", "pack.zip"]
        );

        tab.set_sort(SortColumn::Size); // toggle ascending
        assert_eq!(
            tab.entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            vec!["Beta", "alpha", "pack.zip", "notes.txt"]
        );

        tab.set_sort(SortColumn::Modified); // default descending
        assert_eq!(
            tab.entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            vec!["alpha", "Beta", "notes.txt", "pack.zip"]
        );
    }

    #[test]
    fn selection_and_reveal_scroll_behavior() {
        let mut tab = TabState::new(1, PathBuf::from(r"C:\Root"));
        tab.set_entries((0..10).map(|i| item(&format!("file-{i:02}.txt"), false, i as u64 * 10, i as i64)).collect());

        tab.select_single(2);
        tab.range_select(5);
        assert_eq!(tab.selected.iter().copied().collect::<Vec<_>>(), vec![2, 3, 4, 5]);

        tab.toggle_select(3);
        assert_eq!(tab.selected.iter().copied().collect::<Vec<_>>(), vec![2, 4, 5]);

        assert!(tab.reveal_and_scroll(Path::new(r"C:\Root\file-08.txt"), 100.0, 28.0));
        assert_eq!(tab.selected.iter().copied().collect::<Vec<_>>(), vec![8]);
        assert!(tab.scroll_y > 0.0);

        tab.select_all();
        assert_eq!(tab.selected.len(), 10);
    }

    #[test]
    fn filename_query_parsing_has_no_content_search_prefix() {
        assert_eq!(parse_filename_query("  Cargo   toml "), vec!["cargo", "toml"]);
        assert_eq!(parse_filename_query("in: hello"), vec!["in:", "hello"]);
        assert!(parse_filename_query("   ").is_empty());
    }

    #[test]
    fn duplicate_grouping_select_all_except_first_and_recycle_pruning() {
        let mut dup = DuplicateViewState::new(PathBuf::from(r"D:\Media"));
        dup.set_groups(vec![
            DuplicateGroup {
                size: 1000,
                hash_hex: "aaa".into(),
                paths: vec![
                    PathBuf::from(r"D:\Media\a1.png"),
                    PathBuf::from(r"D:\Media\a2.png"),
                    PathBuf::from(r"D:\Media\a3.png"),
                ],
            },
            DuplicateGroup {
                size: 500,
                hash_hex: "bbb".into(),
                paths: vec![
                    PathBuf::from(r"D:\Media\b1.png"),
                    PathBuf::from(r"D:\Media\b2.png"),
                ],
            },
        ]);

        assert_eq!(dup.total_wasted_bytes(), 2500);
        assert_eq!(dup.rows().len(), 7);

        dup.select_all_except_first();
        assert!(!dup.selected_paths.contains(Path::new(r"D:\Media\a1.png")));
        assert!(dup.selected_paths.contains(Path::new(r"D:\Media\a2.png")));
        assert!(dup.selected_paths.contains(Path::new(r"D:\Media\a3.png")));
        assert!(!dup.selected_paths.contains(Path::new(r"D:\Media\b1.png")));
        assert!(dup.selected_paths.contains(Path::new(r"D:\Media\b2.png")));
        assert_eq!(dup.selected_bytes(), 2500);

        // Removing b2 leaves group 2 with 1 item so group 2 is pruned.
        dup.remove_recycled(&[PathBuf::from(r"D:\Media\b2.png"), PathBuf::from(r"D:\Media\a2.png")]);
        assert_eq!(dup.groups.len(), 1);
        assert_eq!(dup.groups[0].paths.len(), 2);
        assert_eq!(dup.total_wasted_bytes(), 1000);
    }

    #[test]
    fn open_context_menu_enables_paste_for_external_clipboard() {
        let mut st = ExplorerState::new(PathBuf::from(r"C:\Root"));
        assert!(st.clipboard.is_none());

        st.open_context_menu(24.0, 36.0, None, false);
        let paste_disabled = st
            .context_menu
            .items
            .iter()
            .find(|i| i.action == ContextAction::Paste)
            .unwrap();
        assert!(!paste_disabled.enabled);

        st.open_context_menu(24.0, 36.0, None, true);
        let paste_enabled = st
            .context_menu
            .items
            .iter()
            .find(|i| i.action == ContextAction::Paste)
            .unwrap();
        assert!(paste_enabled.enabled);
    }

    #[test]
    fn search_results_remove_and_rename_updates_items_and_selection() {
        let mut tab = TabState::new(1, PathBuf::from(r"C:\Root"));
        tab.mode = TabMode::SearchResults;
        tab.search_results = vec![
            item("keep.txt", false, 10, 1),
            item("drop.txt", false, 20, 2),
            EntryItem {
                name: "sub".into(),
                path: PathBuf::from(r"C:\Root\sub"),
                is_dir: true,
                size: 0,
                modified: 3,
                kind_label: "Folder".into(),
                folder_bytes: None,
            },
            EntryItem {
                name: "nested.rs".into(),
                path: PathBuf::from(r"C:\Root\sub\nested.rs"),
                is_dir: false,
                size: 30,
                modified: 4,
                kind_label: "Rust Source".into(),
                folder_bytes: None,
            },
        ];
        tab.selected.insert(1);
        tab.selected.insert(3);
        tab.anchor = Some(1);

        // Case-insensitive + \\?\ prefix path comparison removes drop.txt and remaps selection of nested.rs.
        tab.remove_search_results(&[PathBuf::from(r"\\?\c:\root\DROP.TXT")]);
        assert_eq!(tab.search_results.len(), 3);
        assert_eq!(
            tab.selected.iter().copied().collect::<Vec<_>>(),
            vec![2]
        );
        assert_eq!(tab.anchor, Some(2));

        // Renaming a file updates name, path, and kind_label.
        assert!(tab.rename_search_result(
            Path::new(r"c:\root\keep.txt"),
            Path::new(r"C:\Root\renamed.md"),
        ));
        assert_eq!(tab.search_results[0].name, "renamed.md");
        assert_eq!(tab.search_results[0].path, PathBuf::from(r"C:\Root\renamed.md"));
        assert_eq!(tab.search_results[0].kind_label, "Text Document");

        // Renaming a folder updates the folder and any descendant search results.
        assert!(tab.rename_search_result(
            Path::new(r"C:\Root\sub"),
            Path::new(r"C:\Root\sub_new"),
        ));
        assert_eq!(tab.search_results[1].name, "sub_new");
        assert_eq!(tab.search_results[1].path, PathBuf::from(r"C:\Root\sub_new"));
        assert_eq!(
            tab.search_results[2].path,
            PathBuf::from(r"C:\Root\sub_new\nested.rs")
        );
    }

    #[test]
    fn this_pc_mode_defaults_title_and_transitions_cleanly() {
        let mut st = ExplorerState::new(PathBuf::from(r"C:\Users\Ahmed"));
        let idx = st.new_tab_this_pc(PathBuf::from(r"C:\Users\Ahmed"));
        assert_eq!(idx, 1);
        assert_eq!(st.active().mode, TabMode::ThisPc);
        assert_eq!(st.active().title, "This PC");
        assert!(!st.active().can_up());

        st.active_mut().navigate_to(PathBuf::from(r"D:\"));
        assert_eq!(st.active().mode, TabMode::Browse);
        assert_eq!(st.active().title, "D:");
        assert!(st.active().can_up());

        st.active_mut().open_this_pc();
        assert_eq!(st.active().mode, TabMode::ThisPc);
        assert_eq!(st.active().title, "This PC");

        st.start_address_edit();
        assert_eq!(st.text_box.text, "");
        assert_eq!(st.input_mode, InlineInputMode::AddressBar);
        assert_eq!(format_bytes_short(12_800_000_000), "11.9 GB");
        assert_eq!(format_bytes_short(146_000_000_000), "136 GB");
    }

    #[test]
    fn type_ahead_prefix_repeat_cycling_and_timeout_reset() {
        let entries = vec![
            item("alpha.txt", false, 10, 1),
            item("sand.txt", false, 10, 2),
            item("ship.txt", false, 10, 3),
            item("star.txt", false, 10, 4),
            item("zebra.txt", false, 10, 5),
        ];
        let mut ta = TypeAheadState::default();
        let t0 = Instant::now();

        // Single 's' -> sand.txt (idx 1)
        let i1 = ta.push_char('s', t0, &entries, None);
        assert_eq!(i1, Some(1));

        // Second 's' within timeout cycles -> ship.txt (idx 2)
        let i2 = ta.push_char('s', t0 + Duration::from_millis(200), &entries, i1);
        assert_eq!(i2, Some(2));

        // Third 's' within timeout cycles -> star.txt (idx 3)
        let i3 = ta.push_char('s', t0 + Duration::from_millis(400), &entries, i2);
        assert_eq!(i3, Some(3));

        // Fourth 's' wraps around -> sand.txt (idx 1)
        let i4 = ta.push_char('s', t0 + Duration::from_millis(600), &entries, i3);
        assert_eq!(i4, Some(1));

        // Space is ignored
        assert_eq!(ta.push_char(' ', t0 + Duration::from_millis(700), &entries, i4), None);

        // After >900ms timeout, buffer resets so "st" jumps to "star.txt" (idx 3)
        let t_later = t0 + Duration::from_millis(1600);
        let j1 = ta.push_char('s', t_later, &entries, Some(0));
        assert_eq!(j1, Some(1));
        let j2 = ta.push_char('t', t_later + Duration::from_millis(100), &entries, j1);
        assert_eq!(j2, Some(3));
        assert_eq!(ta.buf, "st");
    }

    #[test]
    fn preserve_selection_keeps_selected_paths_across_watcher_reload() {
        let mut tab = TabState::new(1, PathBuf::from(r"C:\Root"));
        tab.set_entries(vec![
            item("a.txt", false, 10, 1),
            item("b.txt", false, 20, 2),
        ]);
        tab.select_single(1);
        assert_eq!(tab.selected_paths(), vec![PathBuf::from(r"C:\Root\b.txt")]);

        // Reload with a new file inserted before b.txt
        tab.set_entries_preserving_selection(vec![
            item("00_new.txt", false, 5, 3),
            item("a.txt", false, 10, 1),
            item("b.txt", false, 20, 2),
        ]);
        assert_eq!(tab.selected_paths(), vec![PathBuf::from(r"C:\Root\b.txt")]);
        assert_eq!(tab.selected.iter().copied().collect::<Vec<_>>(), vec![2]);
    }
}
