//! Parallel disk analyzer, 3-stage duplicate finder, fast filename search, and read-only uninstall leftover scanner.
use ignore::{DirEntry, WalkBuilder, WalkState};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, UNIX_EPOCH};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderSize {
    pub path: PathBuf,
    pub name: String,
    pub bytes: u64,
    pub files: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DuplicateGroup {
    pub size: u64,
    pub hash_hex: String,
    pub paths: Vec<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileMatch {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub modified: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeftoverItem {
    pub path: PathBuf,
    pub bytes: u64,
}

fn worker_threads() -> usize {
    std::thread::available_parallelism()
        .map_or(4, |n| n.get().clamp(2, 8))
}

fn is_reparse_or_symlink_meta(meta: &fs::Metadata) -> bool {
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

fn is_reparse_or_symlink(entry: &DirEntry) -> bool {
    if entry.path_is_symlink() {
        return true;
    }
    if let Ok(meta) = entry.metadata() {
        return is_reparse_or_symlink_meta(&meta);
    }
    false
}

fn configure_walk(root: &Path) -> WalkBuilder {
    let mut builder = WalkBuilder::new(root);
    builder
        .follow_links(false)
        .hidden(false)
        .git_ignore(false)
        .git_global(false)
        .git_exclude(false)
        .ignore(false)
        .parents(false)
        .threads(worker_threads());
    builder
}

struct FolderAccum<'a> {
    shared: &'a Mutex<HashMap<PathBuf, (u64, u64)>>,
    local: HashMap<PathBuf, (u64, u64)>,
}

impl Drop for FolderAccum<'_> {
    fn drop(&mut self) {
        if self.local.is_empty() {
            return;
        }
        if let Ok(mut guard) = self.shared.lock() {
            for (path, (bytes, files)) in self.local.drain() {
                let entry = guard.entry(path).or_insert((0, 0));
                entry.0 = entry.0.saturating_add(bytes);
                entry.1 = entry.1.saturating_add(files);
            }
        }
    }
}

/// Parallel analyzer attributing regular file sizes to immediate child folders under `root`.
/// Skips symlinks/junctions and stops gracefully when `budget` expires.
pub fn largest_folders(root: &Path, top_n: usize, budget: Duration) -> Vec<FolderSize> {
    if top_n == 0 || !root.is_dir() {
        return vec![];
    }

    let deadline = Instant::now() + budget;
    let timed_out = AtomicBool::new(false);
    let shared: Mutex<HashMap<PathBuf, (u64, u64)>> = Mutex::new(HashMap::new());
    let root_owned = root.to_path_buf();

    let mut builder = configure_walk(root);
    builder.filter_entry(|entry| !(entry.depth() > 0 && is_reparse_or_symlink(entry)));

    builder.build_parallel().run(|| {
        let mut accum = FolderAccum {
            shared: &shared,
            local: HashMap::new(),
        };
        let mut ticks = 0usize;
        let root_ref = &root_owned;
        let timed_out_ref = &timed_out;

        Box::new(move |result| {
            if (ticks & 63) == 0 && Instant::now() >= deadline {
                timed_out_ref.store(true, Ordering::Relaxed);
                return WalkState::Quit;
            }
            ticks = ticks.wrapping_add(1);
            if timed_out_ref.load(Ordering::Relaxed) {
                return WalkState::Quit;
            }

            let Ok(entry) = result else {
                return WalkState::Continue;
            };
            if entry.depth() == 0 {
                return WalkState::Continue;
            }
            let Ok(rel) = entry.path().strip_prefix(root_ref) else {
                return WalkState::Continue;
            };
            let mut comps = rel.components();
            let Some(Component::Normal(first)) = comps.next() else {
                return WalkState::Continue;
            };

            let is_dir = entry.file_type().is_some_and(|t| t.is_dir());
            if entry.depth() == 1 && is_dir {
                accum.local.entry(root_ref.join(first)).or_insert((0, 0));
                return WalkState::Continue;
            }

            if comps.next().is_some() && entry.file_type().is_some_and(|t| t.is_file()) {
                if let Ok(meta) = entry.metadata() {
                    if !is_reparse_or_symlink_meta(&meta) && meta.is_file() {
                        let slot = accum.local.entry(root_ref.join(first)).or_insert((0, 0));
                        slot.0 = slot.0.saturating_add(meta.len());
                        slot.1 = slot.1.saturating_add(1);
                    }
                }
            }

            WalkState::Continue
        })
    });

    let map = shared.into_inner().unwrap_or_default();
    let mut out: Vec<FolderSize> = map
        .into_iter()
        .map(|(path, (bytes, files))| {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            FolderSize {
                path,
                name,
                bytes,
                files,
            }
        })
        .collect();

    out.sort_by(|a, b| {
        b.bytes
            .cmp(&a.bytes)
            .then_with(|| b.files.cmp(&a.files))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    out.truncate(top_n);
    out
}

struct SizeAccum<'a> {
    shared: &'a Mutex<HashMap<u64, Vec<PathBuf>>>,
    local: HashMap<u64, Vec<PathBuf>>,
}

impl Drop for SizeAccum<'_> {
    fn drop(&mut self) {
        if self.local.is_empty() {
            return;
        }
        if let Ok(mut guard) = self.shared.lock() {
            for (sz, mut paths) in self.local.drain() {
                guard.entry(sz).or_default().append(&mut paths);
            }
        }
    }
}

fn partial_sha256(path: &Path) -> Option<[u8; 32]> {
    let mut file = File::open(path).ok()?;
    let mut buf = [0u8; 4096];
    let mut total = 0usize;
    while total < buf.len() {
        match file.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(n) => total += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
    let digest = Sha256::digest(&buf[..total]);
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    Some(out)
}

fn full_sha256(path: &Path, cancel: Option<&AtomicBool>) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return None;
        }
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(hex, "{b:02x}");
    }
    Some(hex)
}

/// 3-stage duplicate finder: (1) file size, (2) 4 KB partial SHA-256, (3) full streaming SHA-256.
pub fn find_duplicates(
    root: &Path,
    min_size: u64,
    cancel: Option<&AtomicBool>,
) -> Vec<DuplicateGroup> {
    if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) || !root.is_dir() {
        return vec![];
    }

    let min_sz = min_size.max(1);
    let shared: Mutex<HashMap<u64, Vec<PathBuf>>> = Mutex::new(HashMap::new());
    let mut builder = configure_walk(root);
    builder.filter_entry(|entry| !(entry.depth() > 0 && is_reparse_or_symlink(entry)));

    builder.build_parallel().run(|| {
        let mut accum = SizeAccum {
            shared: &shared,
            local: HashMap::new(),
        };
        Box::new(move |result| {
            if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                return WalkState::Quit;
            }
            let Ok(entry) = result else {
                return WalkState::Continue;
            };
            if !entry.file_type().is_some_and(|t| t.is_file()) {
                return WalkState::Continue;
            }
            if let Ok(meta) = entry.metadata() {
                if !is_reparse_or_symlink_meta(&meta) && meta.is_file() && meta.len() >= min_sz {
                    accum
                        .local
                        .entry(meta.len())
                        .or_default()
                        .push(entry.into_path());
                }
            }
            WalkState::Continue
        })
    });

    if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
        return vec![];
    }

    let size_buckets = shared.into_inner().unwrap_or_default();
    let mut groups = Vec::new();

    for (size, paths) in size_buckets {
        if paths.len() < 2 {
            continue;
        }
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return vec![];
        }

        let mut partial_buckets: HashMap<[u8; 32], Vec<PathBuf>> = HashMap::new();
        for p in paths {
            if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                return vec![];
            }
            if let Some(h) = partial_sha256(&p) {
                partial_buckets.entry(h).or_default().push(p);
            }
        }

        for (_, candidates) in partial_buckets {
            if candidates.len() < 2 {
                continue;
            }
            let mut full_buckets: HashMap<String, Vec<PathBuf>> = HashMap::new();
            for p in candidates {
                if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                    return vec![];
                }
                if let Some(hex) = full_sha256(&p, cancel) {
                    full_buckets.entry(hex).or_default().push(p);
                }
            }

            for (hash_hex, mut dup_paths) in full_buckets {
                if dup_paths.len() >= 2 {
                    dup_paths.sort();
                    groups.push(DuplicateGroup {
                        size,
                        hash_hex,
                        paths: dup_paths,
                    });
                }
            }
        }
    }

    groups.sort_by(|a, b| {
        let waste_a = a.size.saturating_mul((a.paths.len() as u64).saturating_sub(1));
        let waste_b = b.size.saturating_mul((b.paths.len() as u64).saturating_sub(1));
        waste_b
            .cmp(&waste_a)
            .then_with(|| b.size.cmp(&a.size))
            .then_with(|| a.hash_hex.cmp(&b.hash_hex))
    });
    groups
}

/// Searches `PATH` and standard tool folders for `goz.exe`.
pub fn find_goz() -> Option<PathBuf> {
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join("goz.exe");
            if cand.is_file() {
                return Some(cand);
            }
        }
    }

    let mut extra = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let base = PathBuf::from(local);
        extra.push(base.join("Programs").join("goz.exe"));
        extra.push(base.join("Programs").join("Goz").join("goz.exe"));
    }
    if let Some(home) = std::env::var_os("USERPROFILE") {
        extra.push(PathBuf::from(home).join(".cargo").join("bin").join("goz.exe"));
    }

    extra.into_iter().find(|p| p.is_file())
}

fn is_system_noise_dir(name: &std::ffi::OsStr) -> bool {
    let s = name.to_string_lossy();
    s.eq_ignore_ascii_case("$Recycle.Bin")
        || s.eq_ignore_ascii_case("System Volume Information")
        || s.eq_ignore_ascii_case("WinSxS")
}

fn file_match_from_path(path: PathBuf) -> Option<FileMatch> {
    let meta = fs::symlink_metadata(&path).ok()?;
    if is_reparse_or_symlink_meta(&meta) {
        return None;
    }
    let name = path.file_name()?.to_string_lossy().into_owned();
    let is_dir = meta.is_dir();
    let size = if is_dir { 0 } else { meta.len() };
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    Some(FileMatch {
        name,
        path,
        is_dir,
        size,
        modified,
    })
}

fn matches_words(name: &str, words: &[String]) -> bool {
    let low = name.to_lowercase();
    words.iter().all(|w| low.contains(w.as_str()))
}

fn search_with_goz(goz: &Path, root: Option<&Path>, query: &str, words: &[String], max: usize) -> Option<Vec<FileMatch>> {
    use std::os::windows::process::CommandExt;

    let scope = root
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from))?;
    if !scope.is_dir() {
        return None;
    }

    let mut cmd = Command::new(goz);
    cmd.arg(query)
        .current_dir(&scope)
        .creation_flags(windows::Win32::System::Threading::CREATE_NO_WINDOW.0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.take(512 * 1024).read_to_end(&mut buf);
        buf
    });

    let deadline = Instant::now() + Duration::from_millis(400);
    let mut exited_ok = false;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                exited_ok = status.success();
                break;
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => break,
        }
    }

    let raw = reader.join().unwrap_or_default();
    if !exited_ok {
        return None;
    }

    let text = String::from_utf8_lossy(&raw);
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let candidate = {
            let p = PathBuf::from(trimmed);
            if p.is_absolute() { p } else { scope.join(p) }
        };
        if candidate
            .components()
            .any(|c| matches!(c, Component::Normal(s) if is_system_noise_dir(s)))
        {
            continue;
        }
        let key = candidate.to_string_lossy().to_lowercase();
        if !seen.insert(key) {
            continue;
        }
        let Some(m) = file_match_from_path(candidate) else {
            continue;
        };
        if matches_words(&m.name, words) {
            out.push(m);
            if out.len() >= max {
                break;
            }
        }
    }

    (!out.is_empty()).then_some(out)
}

struct MatchAccum<'a> {
    shared: &'a Mutex<Vec<FileMatch>>,
    local: Vec<FileMatch>,
}

impl Drop for MatchAccum<'_> {
    fn drop(&mut self) {
        if self.local.is_empty() {
            return;
        }
        if let Ok(mut guard) = self.shared.lock() {
            guard.append(&mut self.local);
        }
    }
}

/// Fast filename search using `goz.exe` (<5 ms when installed) with a parallel Rust walk fallback.
pub fn search_files_fast(root: Option<&Path>, query: &str, max: usize) -> Vec<FileMatch> {
    let words: Vec<String> = query
        .split_whitespace()
        .map(|w| w.to_lowercase())
        .filter(|w| !w.is_empty())
        .collect();
    if words.is_empty() || max == 0 {
        return vec![];
    }

    if let Some(goz) = find_goz() {
        if let Some(hits) = search_with_goz(&goz, root, query, &words, max) {
            return hits;
        }
    }

    let base = root
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from(r"C:\"));
    if !base.is_dir() {
        return vec![];
    }

    let deadline = Instant::now() + Duration::from_millis(1500);
    let cap = max.saturating_mul(2).max(16);
    let count = AtomicUsize::new(0);
    let shared: Mutex<Vec<FileMatch>> = Mutex::new(Vec::new());

    let mut builder = configure_walk(&base);
    builder.filter_entry(|entry| {
        if entry.depth() > 0 && is_reparse_or_symlink(entry) {
            return false;
        }
        if entry.depth() > 0
            && entry.file_type().is_some_and(|t| t.is_dir())
            && is_system_noise_dir(entry.file_name())
        {
            return false;
        }
        true
    });

    builder.build_parallel().run(|| {
        let mut accum = MatchAccum {
            shared: &shared,
            local: Vec::new(),
        };
        let mut ticks = 0usize;
        let words_ref = &words;
        let count_ref = &count;

        Box::new(move |result| {
            if (ticks & 63) == 0 && Instant::now() >= deadline {
                return WalkState::Quit;
            }
            ticks = ticks.wrapping_add(1);
            if count_ref.load(Ordering::Relaxed) >= cap {
                return WalkState::Quit;
            }

            let Ok(entry) = result else {
                return WalkState::Continue;
            };
            if entry.depth() == 0 {
                return WalkState::Continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if !matches_words(&name, words_ref) {
                return WalkState::Continue;
            }

            let Ok(meta) = entry.metadata() else {
                return WalkState::Continue;
            };
            if is_reparse_or_symlink_meta(&meta) {
                return WalkState::Continue;
            }
            let is_dir = meta.is_dir();
            let size = if is_dir { 0 } else { meta.len() };
            let modified = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());

            accum.local.push(FileMatch {
                name,
                path: entry.into_path(),
                is_dir,
                size,
                modified,
            });
            if count_ref.fetch_add(1, Ordering::Relaxed) + 1 >= cap {
                return WalkState::Quit;
            }
            WalkState::Continue
        })
    });

    let mut out = shared.into_inner().unwrap_or_default();
    let first = &words[0];
    out.sort_by(|a, b| {
        let a_prefix = a.name.to_lowercase().starts_with(first);
        let b_prefix = b.name.to_lowercase().starts_with(first);
        b_prefix
            .cmp(&a_prefix)
            .then_with(|| b.is_dir.cmp(&a.is_dir))
            .then_with(|| b.modified.cmp(&a.modified))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    out.truncate(max);
    out
}

const GENERIC_TOKENS: &[&str] = &[
    "microsoft",
    "windows",
    "common",
    "program",
    "cache",
    "temp",
    "vespera",
    "litewallpaper",
    "installer",
    "setup",
    "update",
    "updater",
    "install",
    "files",
    "local",
    "roaming",
    "appdata",
    "programs",
    "users",
    "studio",
    "desktop",
    "client",
    "launcher",
    "player",
    "editor",
    "tools",
    "nvidia",
    "adobe",
    "google",
    "games",
    "music",
    "video",
    "media",
    "office",
    "viewer",
    "manager",
    "helper",
    "service",
    "server",
    "driver",
    "system",
    "runtime",
    "shared",
];

fn normalize_app_tokens(raw: &str) -> (String, Vec<String>) {
    let mut stripped = String::with_capacity(raw.len());
    let mut depth = 0usize;
    for ch in raw.chars() {
        match ch {
            '(' => depth += 1,
            ')' if depth > 0 => depth -= 1,
            c if depth == 0 => stripped.push(c),
            _ => {}
        }
    }

    let plain = smooth_core::search::plain(&stripped);
    let mut tokens: Vec<String> = Vec::new();
    for tok in plain.split(|c: char| !c.is_alphanumeric()) {
        if tok.is_empty() {
            continue;
        }
        let ver = tok.trim_start_matches('v');
        let is_version = !ver.is_empty() && ver.chars().all(|c| c.is_ascii_digit());
        if is_version || matches!(tok, "x64" | "x86" | "64" | "32" | "bit" | "version") {
            continue;
        }
        if tok.chars().count() >= 4
            && !GENERIC_TOKENS.contains(&tok)
            && !tokens.iter().any(|existing| existing == tok)
        {
            tokens.push(tok.to_string());
        }
    }

    let joined = tokens.join(" ");
    (joined, tokens)
}

fn dir_matches_app(dir_name: &str, app_name: &str) -> bool {
    let (app_plain, app_tokens) = normalize_app_tokens(app_name);
    let (dir_plain, dir_tokens) = normalize_app_tokens(dir_name);
    if dir_plain.is_empty() || app_plain.is_empty() {
        return false;
    }
    if dir_plain == app_plain
        || (app_plain.len() >= 5 && dir_plain.contains(&app_plain))
        || (dir_plain.len() >= 5 && app_plain.contains(&dir_plain))
    {
        return true;
    }
    let overlap = dir_tokens
        .iter()
        .filter(|dt| app_tokens.contains(dt))
        .count();
    overlap >= 2 || (overlap == 1 && app_tokens.len() == 1 && dir_tokens.len() == 1)
}

fn is_shared_root_name(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "program files"
            | "program files (x86)"
            | "programs"
            | "programdata"
            | "common files"
            | "windows"
            | "users"
            | "appdata"
            | "local"
            | "roaming"
            | "locallow"
            | "temp"
            | "tmp"
            | "games"
            | "package cache"
            | "vespera"
            | "litewallpaper"
    )
}

fn is_user_shell_folder_name(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "desktop"
            | "documents"
            | "downloads"
            | "pictures"
            | "videos"
            | "music"
            | "public"
            | "onedrive"
            | "contacts"
            | "favorites"
            | "links"
            | "saved games"
            | "searches"
    )
}

fn is_safe_install_location(loc: &Path) -> bool {
    if !loc.is_absolute() || !loc.is_dir() {
        return false;
    }
    let Ok(meta) = fs::symlink_metadata(loc) else {
        return false;
    };
    if is_reparse_or_symlink_meta(&meta) {
        return false;
    }

    let canonical = fs::canonicalize(loc).unwrap_or_else(|_| loc.to_path_buf());
    let total_components = canonical.components().count();
    let normal_components: Vec<String> = canonical
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect();
    if total_components < 4 || normal_components.len() < 2 {
        return false;
    }

    let Some(last) = canonical.file_name().map(|n| n.to_string_lossy()) else {
        return false;
    };
    if is_shared_root_name(&last) {
        return false;
    }

    let n = normal_components.len();
    if n >= 3 && normal_components[n - 3] == "users" && is_user_shell_folder_name(&normal_components[n - 1]) {
        return false;
    }
    if n >= 2 && normal_components[n - 2] == "users" && normal_components[n - 1] == "public" {
        return false;
    }

    let loc_low = loc
        .to_string_lossy()
        .trim_end_matches(['\\', '/'])
        .to_lowercase();
    let canon_low = canonical
        .to_string_lossy()
        .trim_end_matches(['\\', '/'])
        .to_lowercase();
    let canon_parent = canonical.parent().map(|p| {
        p.to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .to_lowercase()
    });
    let loc_parent = loc.parent().map(|p| {
        p.to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .to_lowercase()
    });

    for env_key in [
        "USERPROFILE",
        "LOCALAPPDATA",
        "APPDATA",
        "ProgramData",
        "SystemRoot",
        "ProgramFiles",
        "ProgramFiles(x86)",
    ] {
        if let Some(val) = std::env::var_os(env_key) {
            let env_low = val
                .to_string_lossy()
                .trim_end_matches(['\\', '/'])
                .to_lowercase();
            let env_canon_low = fs::canonicalize(&val)
                .ok()
                .map(|p| {
                    p.to_string_lossy()
                        .trim_end_matches(['\\', '/'])
                        .to_lowercase()
                });
            if !env_low.is_empty()
                && (loc_low == env_low
                    || canon_low == env_low
                    || env_canon_low.as_deref() == Some(canon_low.as_str()))
            {
                return false;
            }
            if env_key == "USERPROFILE" && is_user_shell_folder_name(&last) {
                let under_userprofile = (!env_low.is_empty()
                    && (loc_parent.as_deref() == Some(env_low.as_str())
                        || canon_parent.as_deref() == Some(env_low.as_str())))
                    || env_canon_low.as_deref().is_some_and(|ec| {
                        !ec.is_empty() && canon_parent.as_deref() == Some(ec)
                    });
                if under_userprofile {
                    return false;
                }
            }
        }
    }

    true
}

fn dir_size_budgeted(root: &Path, deadline: Instant) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![root.to_path_buf()];
    let mut ticks = 0usize;

    while let Some(dir) = stack.pop() {
        if (ticks & 63) == 0 && Instant::now() >= deadline {
            break;
        }
        ticks = ticks.wrapping_add(1);

        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if (ticks & 63) == 0 && Instant::now() >= deadline {
                return total;
            }
            ticks = ticks.wrapping_add(1);
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if is_reparse_or_symlink_meta(&meta) {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                total = total.saturating_add(meta.len());
            }
        }
    }

    total
}

fn scan_leftovers_in_roots(
    app_name: &str,
    roots: &[PathBuf],
    install_location: Option<&Path>,
) -> Vec<LeftoverItem> {
    let (_, app_tokens) = normalize_app_tokens(app_name);
    if app_tokens.is_empty() {
        return vec![];
    }

    let mut candidates = Vec::new();
    let mut seen = HashSet::new();

    for root in roots {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if is_reparse_or_symlink_meta(&meta) || !meta.is_dir() {
                continue;
            }
            let dir_name = entry.file_name().to_string_lossy().into_owned();
            if is_shared_root_name(&dir_name) {
                continue;
            }
            if dir_matches_app(&dir_name, app_name) {
                let key = path.to_string_lossy().to_lowercase();
                if seen.insert(key) {
                    candidates.push(path);
                }
            }
        }
    }

    if let Some(loc) = install_location {
        if is_safe_install_location(loc) {
            let key = loc
                .to_string_lossy()
                .trim_end_matches('\\')
                .to_lowercase();
            if seen.insert(key) {
                candidates.push(loc.to_path_buf());
            }
        }
    }

    let deadline = Instant::now() + Duration::from_secs(2);
    let mut items: Vec<LeftoverItem> = candidates
        .into_iter()
        .map(|path| LeftoverItem {
            bytes: dir_size_budgeted(&path, deadline),
            path,
        })
        .collect();

    items.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.path.cmp(&b.path)));
    items
}

/// Strictly read-only scanner for leftover app folders under `%LOCALAPPDATA%`, `%APPDATA%`, `%ProgramData%`,
/// and a validated `install_location`.
pub fn scan_uninstall_leftovers(
    app_name: &str,
    install_location: Option<&Path>,
) -> Vec<LeftoverItem> {
    let roots: Vec<PathBuf> = ["LOCALAPPDATA", "APPDATA", "ProgramData"]
        .into_iter()
        .filter_map(|k| std::env::var_os(k).map(PathBuf::from))
        .filter(|p| p.is_dir())
        .collect();

    scan_leftovers_in_roots(app_name, &roots, install_location)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("vespera-disktools-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn largest_folders_orders_descending_and_respects_top_n() {
        let root = test_root("largest");
        let small = root.join("small");
        let big = root.join("big");
        let nested = big.join("deep");
        let medium = root.join("medium");
        fs::create_dir_all(&small).unwrap();
        fs::create_dir_all(&nested).unwrap();
        fs::create_dir_all(&medium).unwrap();

        fs::write(root.join("top_level_ignored.bin"), vec![0u8; 9999]).unwrap();
        fs::write(small.join("a.bin"), vec![0u8; 100]).unwrap();
        fs::write(medium.join("b.bin"), vec![0u8; 500]).unwrap();
        fs::write(big.join("c.bin"), vec![0u8; 1000]).unwrap();
        fs::write(nested.join("d.bin"), vec![0u8; 2000]).unwrap();

        let top2 = largest_folders(&root, 2, Duration::from_secs(5));
        assert_eq!(top2.len(), 2);
        assert_eq!(top2[0].name, "big");
        assert_eq!(top2[0].bytes, 3000);
        assert_eq!(top2[0].files, 2);
        assert_eq!(top2[1].name, "medium");
        assert_eq!(top2[1].bytes, 500);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn find_duplicates_uses_three_stages_and_handles_same_prefix_different_tail() {
        let root = test_root("dups");
        let sub = root.join("sub");
        fs::create_dir_all(&sub).unwrap();

        // Two identical files > 4096 bytes.
        let mut content_a = vec![0xAAu8; 5000];
        content_a[4999] = 0x11;
        let mut content_b = vec![0xAAu8; 5000];
        content_b[4999] = 0x22;

        fs::write(root.join("dup1.bin"), &content_a).unwrap();
        fs::write(sub.join("dup2.bin"), &content_a).unwrap();
        // Same size and same first 4 KB, different tail: must NOT be grouped with dup1/dup2.
        fs::write(root.join("same_prefix_only.bin"), &content_b).unwrap();
        // Unique smaller file.
        fs::write(root.join("unique.bin"), vec![1u8; 128]).unwrap();

        let groups = find_duplicates(&root, 100, None);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].size, 5000);
        assert_eq!(groups[0].paths.len(), 2);
        assert_eq!(groups[0].hash_hex.len(), 64);

        let cancelled = AtomicBool::new(true);
        assert!(find_duplicates(&root, 100, Some(&cancelled)).is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn search_files_fast_finds_matching_names_in_root() {
        let root = test_root("search");
        let sub = root.join("projects");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("VesperaReport2026.txt"), b"ok").unwrap();
        fs::write(sub.join("OtherFile.txt"), b"no").unwrap();

        let hits = search_files_fast(Some(&root), "vespera report", 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "VesperaReport2026.txt");
        assert!(!hits[0].is_dir);

        assert!(search_files_fast(Some(&root), "   ", 10).is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn scan_uninstall_leftovers_is_read_only_and_guards_shared_roots() {
        let root = test_root("leftovers");
        let fake_local = root.join("LocalAppData");
        let fake_roaming = root.join("Roaming");
        let app_dir = fake_local.join("Acme Studio");
        let unrelated = fake_local.join("OtherApp");
        let install_dir = root.join("Apps").join("Acme Studio");
        fs::create_dir_all(&app_dir).unwrap();
        fs::create_dir_all(&unrelated).unwrap();
        fs::create_dir_all(&install_dir).unwrap();
        fs::write(app_dir.join("cache.dat"), vec![0u8; 256]).unwrap();
        fs::write(install_dir.join("app.bin"), vec![0u8; 512]).unwrap();

        let found = scan_leftovers_in_roots(
            "Acme Studio 2.1 (x64)",
            &[fake_local.clone(), fake_roaming],
            Some(&install_dir),
        );
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].path, install_dir);
        assert_eq!(found[0].bytes, 512);
        assert_eq!(found[1].path, app_dir);
        assert_eq!(found[1].bytes, 256);

        // Read-only guarantee: files still exist untouched.
        assert!(app_dir.join("cache.dat").is_file());
        assert!(install_dir.join("app.bin").is_file());

        // Never match generic/protected names or shallow shared roots.
        assert!(scan_leftovers_in_roots("Microsoft", std::slice::from_ref(&fake_local), None).is_empty());
        assert!(!is_safe_install_location(Path::new(r"C:\Program Files")));
        assert!(!is_safe_install_location(Path::new(r"C:\Windows")));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn dir_matches_app_rejects_generic_studio_overlap_and_matches_unique_name() {
        assert!(!dir_matches_app("OBS Studio", "Acme Studio 2.1"));
        assert!(!dir_matches_app("Android Studio", "Acme Studio 2.1"));
        assert!(!dir_matches_app("Acme Studio 2.1", "OBS Studio"));
        assert!(!dir_matches_app("Acme Studio 2.1", "Android Studio"));
        assert!(dir_matches_app("TestUniqueVesperaApp", "TestUniqueVesperaApp"));
        assert!(dir_matches_app("Blender", "Blender"));
    }

    #[test]
    fn is_safe_install_location_rejects_user_shell_folders() {
        if let Some(userprofile) = std::env::var_os("USERPROFILE").map(PathBuf::from) {
            assert!(!is_safe_install_location(&userprofile.join("Downloads")));
            assert!(!is_safe_install_location(&userprofile.join("Desktop")));
            assert!(!is_safe_install_location(&userprofile.join("Documents")));
        }

        let root = test_root("shell-folders");
        for folder in ["Downloads", "Desktop", "Documents"] {
            let dir = root.join("Users").join("alice").join(folder);
            fs::create_dir_all(&dir).unwrap();
            assert!(
                !is_safe_install_location(&dir),
                "expected shell folder to be rejected: {}",
                dir.display()
            );
        }
        let safe_app = root.join("Users").join("alice").join("Apps").join("VesperaTestApp");
        fs::create_dir_all(&safe_app).unwrap();
        assert!(is_safe_install_location(&safe_app));
        let _ = fs::remove_dir_all(&root);
    }
}
