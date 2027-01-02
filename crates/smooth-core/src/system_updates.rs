//! Pure domain model and parsers for Unified System Updates (GPU, AI Tools, Windows Apps, Runtimes).

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum UpdateCategory {
    #[default]
    Gpu,
    AiTools,
    WindowsApps,
    Runtimes,
}

impl UpdateCategory {
    pub const ALL: [UpdateCategory; 4] = [
        UpdateCategory::Gpu,
        UpdateCategory::AiTools,
        UpdateCategory::WindowsApps,
        UpdateCategory::Runtimes,
    ];

    pub const SAFE: [UpdateCategory; 3] = [
        UpdateCategory::AiTools,
        UpdateCategory::WindowsApps,
        UpdateCategory::Runtimes,
    ];

    pub fn index(self) -> usize {
        match self {
            UpdateCategory::Gpu => 0,
            UpdateCategory::AiTools => 1,
            UpdateCategory::WindowsApps => 2,
            UpdateCategory::Runtimes => 3,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            UpdateCategory::Gpu => "Graphics Card",
            UpdateCategory::AiTools => "AI Tools",
            UpdateCategory::WindowsApps => "Windows Apps",
            UpdateCategory::Runtimes => "Runtimes",
        }
    }

    pub fn button_label(self) -> &'static str {
        match self {
            UpdateCategory::Gpu => "Update GPU",
            UpdateCategory::AiTools => "Update AI",
            UpdateCategory::WindowsApps => "Update Apps",
            UpdateCategory::Runtimes => "Update Runtimes",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateActionKind {
    NvidiaUpdater,
    ClaudeUpdate,
    CodexNpmUpdate,
    AgyCheck,
    WingetUpgrade,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateEntry {
    pub id: String,
    pub name: String,
    pub installed: String,
    pub available: Option<String>,
    pub category: UpdateCategory,
    pub action_kind: UpdateActionKind,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CategoryReport {
    pub category: UpdateCategory,
    pub status: String,
    pub items: Vec<UpdateEntry>,
    pub outdated_count: usize,
    pub busy: bool,
    pub last_error: Option<String>,
    pub last_output: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnifiedUpdatesSnapshot {
    pub checked_at: i64,
    pub checking: bool,
    pub categories: [CategoryReport; 4],
}

impl Default for UnifiedUpdatesSnapshot {
    fn default() -> Self {
        Self {
            checked_at: 0,
            checking: false,
            categories: [
                CategoryReport { category: UpdateCategory::Gpu, ..Default::default() },
                CategoryReport { category: UpdateCategory::AiTools, ..Default::default() },
                CategoryReport { category: UpdateCategory::WindowsApps, ..Default::default() },
                CategoryReport { category: UpdateCategory::Runtimes, ..Default::default() },
            ],
        }
    }
}

impl UnifiedUpdatesSnapshot {
    pub fn total_outdated(&self) -> usize {
        self.categories.iter().map(|c| c.outdated_count).sum()
    }

    pub fn any_busy(&self) -> bool {
        self.checking || self.categories.iter().any(|c| c.busy)
    }

    pub fn get(&self, category: UpdateCategory) -> &CategoryReport {
        &self.categories[category.index()]
    }

    pub fn get_mut(&mut self, category: UpdateCategory) -> &mut CategoryReport {
        &mut self.categories[category.index()]
    }
}

/// Converts Windows WMI driver version (`"32.0.15.8278"` -> `"582.78"`) or accepts `"582.78"`.
pub fn parse_nvidia_driver_version(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let parts: Vec<&str> = s.split('.').collect();
    if parts.len() == 2
        && parts[0].len() == 3
        && parts[1].len() == 2
        && parts.iter().all(|p| p.bytes().all(|b| b.is_ascii_digit()))
    {
        return Some(format!("{}.{}", parts[0], parts[1]));
    }
    if parts.len() == 4
        && parts.iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    {
        let digits: String = parts.concat();
        if digits.len() >= 5 {
            let tail = &digits[digits.len() - 5..];
            return Some(format!("{}.{}", &tail[..3], &tail[3..]));
        }
    }
    None
}

/// Strips ANSI CSI/OSC escape sequences and terminal carriage-return spinner frames.
pub fn strip_ansi_and_spinners(raw: &str) -> String {
    let mut no_ansi = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    for ch in chars.by_ref() {
                        if ('@'..='~').contains(&ch) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    while let Some(ch) = chars.next() {
                        if ch == '\x07' {
                            break;
                        }
                        if ch == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                Some(_) => {
                    chars.next();
                }
                None => {}
            }
        } else {
            no_ansi.push(c);
        }
    }

    let normalized = no_ansi.replace("\r\n", "\n");
    let mut out = Vec::new();
    for line in normalized.split('\n') {
        let final_seg = if line.contains('\r') {
            line.split('\r')
                .rev()
                .find(|seg| !is_spinner_only(seg))
                .unwrap_or("")
        } else {
            line
        };
        let trimmed = final_seg.trim_end();
        if is_spinner_only(trimmed) {
            continue;
        }
        out.push(trimmed);
    }
    out.join("\n")
}

fn is_spinner_only(s: &str) -> bool {
    let t = s.trim();
    t.is_empty() || matches!(t, "-" | "\\" | "|" | "/")
}

/// Classifies a winget package into `Runtimes` or `WindowsApps`.
pub fn classify_winget_package(id: &str, name: &str) -> UpdateCategory {
    let id_low = id.trim().to_ascii_lowercase();
    let name_low = name.trim().to_ascii_lowercase();

    const RUNTIME_ID_PREFIXES: &[&str] = &[
        "python.",
        "openjs.nodejs",
        "git.git",
        "microsoft.dotnet",
        "microsoft.vcredist",
        "rustlang.",
        "golang.",
        "oracle.jdk",
        "eclipseadoptium.",
        "microsoft.openjdk",
        "azul.zulu",
        "microsoft.visualstudio.",
        "kitware.cmake",
        "llvm.",
        "msys2.",
        "astral-sh.uv",
        "oven-sh.bun",
        "deno.",
        "rubyinstallerteam.",
        "strawberryperl.",
    ];

    if RUNTIME_ID_PREFIXES.iter().any(|p| id_low.starts_with(p)) {
        return UpdateCategory::Runtimes;
    }

    if name_low == "python"
        || name_low.starts_with("python ")
        || name_low.starts_with("node.js")
        || name_low == "git"
        || name_low.starts_with("git ")
        || name_low.starts_with("microsoft .net")
        || name_low.starts_with(".net ")
        || name_low.starts_with("microsoft visual c++")
        || name_low.starts_with("cmake")
        || name_low.starts_with("go programming")
        || name_low.starts_with("rustup")
        || name_low.starts_with("eclipse temurin")
    {
        return UpdateCategory::Runtimes;
    }

    UpdateCategory::WindowsApps
}

fn slice_chars(s: &str, start: usize, end: Option<usize>) -> String {
    let iter = s.chars().skip(start);
    let collected: String = match end {
        Some(e) if e > start => iter.take(e - start).collect(),
        Some(_) => String::new(),
        None => iter.collect(),
    };
    collected.trim().to_string()
}

/// Parses `winget upgrade` stdout into classified `UpdateEntry` items.
pub fn parse_winget_upgrade_output(stdout: &str) -> Vec<UpdateEntry> {
    let cleaned = strip_ansi_and_spinners(stdout);
    let low = cleaned.to_ascii_lowercase();
    if low.is_empty() || low.contains("no installed package found matching input criteria") {
        return Vec::new();
    }

    let lines: Vec<&str> = cleaned.lines().collect();
    let Some(sep_idx) = lines.iter().position(|line| {
        let t = line.trim();
        t.len() >= 10
            && t.chars().all(|c| c == '-' || c == ' ')
            && t.chars().filter(|c| *c == '-').count() >= 10
    }) else {
        return Vec::new();
    };
    if sep_idx == 0 {
        return Vec::new();
    }

    // Locale-independent: infer column start offsets from the header words directly above `---`.
    let header = lines[sep_idx - 1];
    let mut cols: Vec<usize> = Vec::new();
    let mut in_word = false;
    for (ci, ch) in header.chars().enumerate() {
        let ws = ch.is_whitespace();
        if !ws && !in_word {
            cols.push(ci);
        }
        in_word = !ws;
    }
    if cols.len() < 4 {
        return Vec::new();
    }
    let (name_col, id_col, ver_col, avail_col) = (cols[0], cols[1], cols[2], cols[3]);
    let source_col = cols.get(4).copied();

    if !(name_col < id_col && id_col < ver_col && ver_col < avail_col) {
        return Vec::new();
    }
    if let Some(sc) = source_col {
        if sc <= avail_col {
            return Vec::new();
        }
    }

    let mut entries = Vec::new();
    for line in &lines[sep_idx + 1..] {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let low_line = trimmed.to_ascii_lowercase();
        if low_line.ends_with("upgrades available.")
            || low_line.ends_with("upgrade available.")
            || low_line.contains("cannot be determined")
            || low_line.starts_with("the following packages")
        {
            continue;
        }

        let name = slice_chars(line, name_col, Some(id_col));
        let id = slice_chars(line, id_col, Some(ver_col));
        let installed = slice_chars(line, ver_col, Some(avail_col));
        let available = slice_chars(line, avail_col, source_col);

        if name.is_empty()
            || id.is_empty()
            || id.contains(' ')
            || available.is_empty()
            || available.eq_ignore_ascii_case("unknown")
        {
            continue;
        }

        let category = classify_winget_package(&id, &name);
        entries.push(UpdateEntry {
            id,
            name,
            installed,
            available: Some(available),
            category,
            action_kind: UpdateActionKind::WingetUpgrade,
        });
    }

    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nvidia_driver_versions() {
        assert_eq!(parse_nvidia_driver_version("32.0.15.8278"), Some("582.78".into()));
        assert_eq!(parse_nvidia_driver_version(" 31.0.15.5123 \r\n"), Some("551.23".into()));
        assert_eq!(parse_nvidia_driver_version("27.21.14.5671"), Some("456.71".into()));
        assert_eq!(parse_nvidia_driver_version("582.78"), Some("582.78".into()));
        assert_eq!(parse_nvidia_driver_version(""), None);
        assert_eq!(parse_nvidia_driver_version("unknown"), None);
        assert_eq!(parse_nvidia_driver_version("32.0.15.82x8"), None);
    }

    #[test]
    fn classifies_winget_apps_vs_runtimes() {
        assert_eq!(classify_winget_package("Python.Python.3.12", "Python 3.12"), UpdateCategory::Runtimes);
        assert_eq!(classify_winget_package("OpenJS.NodeJS.LTS", "Node.js LTS"), UpdateCategory::Runtimes);
        assert_eq!(classify_winget_package("Git.Git", "Git"), UpdateCategory::Runtimes);
        assert_eq!(classify_winget_package("Microsoft.DotNet.SDK.8", "Microsoft .NET SDK 8.0"), UpdateCategory::Runtimes);
        assert_eq!(classify_winget_package("Microsoft.VCRedist.2015+.x64", "Microsoft Visual C++ 2015-2022 Redistributable (x64)"), UpdateCategory::Runtimes);
        assert_eq!(classify_winget_package("Kitware.CMake", "CMake"), UpdateCategory::Runtimes);

        assert_eq!(classify_winget_package("Brave.Brave", "Brave"), UpdateCategory::WindowsApps);
        assert_eq!(classify_winget_package("Discord.Discord", "Discord"), UpdateCategory::WindowsApps);
        assert_eq!(classify_winget_package("OpenAI.ChatGPT", "ChatGPT"), UpdateCategory::WindowsApps);
        assert_eq!(classify_winget_package("Microsoft.VisualStudioCode", "Microsoft Visual Studio Code"), UpdateCategory::WindowsApps);
    }

    #[test]
    fn parses_winget_table_with_ansi_spinners_and_truncated_ids() {
        let raw = "\x1b[?25l   -\r   \\\r   |\r   /\r\x1b[32mName                               Id                              Version        Available      Source\x1b[0m\r\n\
--------------------------------------------------------------------------------------------------------\r\n\
Brave                              Brave.Brave                     131.1.73.89    131.1.73.104   winget\r\n\
Microsoft Visual Studio Code       Microsoft.VisualStudioCo\u{2026}       1.95.0         1.96.2         winget\r\n\
Discord                            Discord.Discord...              1.0.9170       1.0.9175       winget\r\n\
Python 3.12.7 (64-bit)             Python.Python.3.12              3.12.7         3.12.8         winget\r\n\
Git                                Git.Git                         2.47.0         2.47.1         winget\r\n\
Microsoft .NET SDK 8.0.403 (x64)   Microsoft.DotNet.SDK.8          8.0.403        8.0.404        winget\r\n\
5 upgrades available.\r\n";

        let items = parse_winget_upgrade_output(raw);
        assert_eq!(items.len(), 6);
        assert_eq!(items[0].id, "Brave.Brave");
        assert_eq!(items[0].category, UpdateCategory::WindowsApps);
        assert_eq!(items[0].available.as_deref(), Some("131.1.73.104"));

        assert_eq!(items[1].id, "Microsoft.VisualStudioCo\u{2026}");
        assert_eq!(items[1].installed, "1.95.0");
        assert_eq!(items[1].available.as_deref(), Some("1.96.2"));
        assert_eq!(items[1].category, UpdateCategory::WindowsApps);

        assert_eq!(items[2].id, "Discord.Discord...");
        assert_eq!(items[2].category, UpdateCategory::WindowsApps);

        assert_eq!(items[3].id, "Python.Python.3.12");
        assert_eq!(items[3].category, UpdateCategory::Runtimes);
        assert_eq!(items[4].id, "Git.Git");
        assert_eq!(items[4].category, UpdateCategory::Runtimes);
        assert_eq!(items[5].id, "Microsoft.DotNet.SDK.8");
        assert_eq!(items[5].category, UpdateCategory::Runtimes);
    }

    #[test]
    fn handles_empty_and_no_packages_winget_output() {
        assert!(parse_winget_upgrade_output("").is_empty());
        assert!(parse_winget_upgrade_output("   -\r   \\\rNo installed package found matching input criteria.\r\n").is_empty());
        assert!(parse_winget_upgrade_output("Name Id Version Available Source\n---\n").is_empty());
    }

    #[test]
    fn snapshot_totals_and_categories_stay_aligned() {
        let mut snap = UnifiedUpdatesSnapshot::default();
        assert_eq!(snap.total_outdated(), 0);
        assert!(!snap.any_busy());
        for (idx, cat) in UpdateCategory::ALL.into_iter().enumerate() {
            assert_eq!(snap.categories[idx].category, cat);
        }
        snap.get_mut(UpdateCategory::WindowsApps).outdated_count = 2;
        snap.get_mut(UpdateCategory::Runtimes).outdated_count = 1;
        snap.get_mut(UpdateCategory::AiTools).busy = true;
        assert_eq!(snap.total_outdated(), 3);
        assert!(snap.any_busy());
    }
}
