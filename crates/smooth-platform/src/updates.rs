//! Unified system updates backend: Graphics Card (NVIDIA), AI Tools, Windows Apps, and Dev Runtimes.
pub use smooth_core::system_updates::{
    CategoryReport, UnifiedUpdatesSnapshot, UpdateActionKind, UpdateCategory, UpdateEntry,
};
use smooth_core::system_updates::{
    parse_nvidia_driver_version, parse_winget_upgrade_output, strip_ansi_and_spinners,
};
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows::core::HSTRING;
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
    SetupDiGetDeviceRegistryPropertyW, DIGCF_PRESENT, GUID_DEVCLASS_DISPLAY, SPDRP_DEVICEDESC,
    SPDRP_DRIVER, SP_DEVINFO_DATA,
};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO,
};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

static WINGET_BUSY: AtomicBool = AtomicBool::new(false);

struct WingetGuard;

impl WingetGuard {
    fn acquire() -> Option<Self> {
        if WINGET_BUSY
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
        {
            Some(Self)
        } else {
            None
        }
    }
}

impl Drop for WingetGuard {
    fn drop(&mut self) {
        WINGET_BUSY.store(false, Ordering::Release);
    }
}

const PROBE_TIMEOUT: Duration = Duration::from_secs(8);
const UPDATE_TIMEOUT: Duration = Duration::from_secs(60);
/// Big installers (Obsidian, HWiNFO, Epic) take far longer than a check does.
const INSTALL_TIMEOUT: Duration = Duration::from_secs(20 * 60);
const MAX_OUTPUT_BYTES: u64 = 4 << 20;
const WINGET_NO_APPLICATIONS_FOUND: i32 = 0x8A15_0014u32 as i32;
const WINGET_UPDATE_NOT_APPLICABLE: i32 = 0x8A15_002Bu32 as i32;
const NVIDIA_DRIVERS_URL: &str = "https://www.nvidia.com/en-us/geforce/drivers/";

#[derive(Debug)]
struct CmdResult {
    code: Option<i32>,
    stdout: String,
    stderr: String,
    timed_out: bool,
}

fn spawn_and_wait(mut cmd: Command, timeout: Duration) -> std::io::Result<CmdResult> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW.0);

    let mut child = cmd.spawn()?;
    let out_pipe = child.stdout.take();
    let err_pipe = child.stderr.take();

    let out_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(pipe) = out_pipe {
            let _ = pipe.take(MAX_OUTPUT_BYTES).read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    });
    let err_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(pipe) = err_pipe {
            let _ = pipe.take(MAX_OUTPUT_BYTES).read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    });

    let deadline = Instant::now() + timeout;
    let mut code = None;
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                code = status.code();
                break;
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => break,
        }
    }

    let stdout = out_thread.join().unwrap_or_default();
    let stderr = err_thread.join().unwrap_or_default();
    Ok(CmdResult {
        code,
        stdout,
        stderr,
        timed_out,
    })
}

fn build_cmd_shim_line(bin: &Path, args: &[&str]) -> String {
    let mut parts = Vec::with_capacity(args.len() + 1);
    parts.push(format!("\"{}\"", bin.display()));
    for a in args {
        if a.is_empty()
            || a.chars()
                .any(|c| c.is_whitespace() || matches!(c, '"' | '&' | '|' | '<' | '>' | '^'))
        {
            parts.push(format!("\"{}\"", a.replace('"', "\\\"")));
        } else {
            parts.push((*a).to_string());
        }
    }
    format!("/d /s /c \"{}\"", parts.join(" "))
}

fn is_batch_shim(bin: &Path) -> bool {
    bin.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
}

fn run_tool(bin: &Path, args: &[&str], timeout: Duration) -> std::io::Result<CmdResult> {
    if is_batch_shim(bin) {
        let mut cmd = Command::new(crate::util::system("cmd.exe"));
        cmd.raw_arg(build_cmd_shim_line(bin, args));
        spawn_and_wait(cmd, timeout)
    } else {
        let mut cmd = Command::new(bin);
        cmd.args(args);
        spawn_and_wait(cmd, timeout)
    }
}

fn find_in_path(names: &[&str]) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        for name in names {
            let cand = dir.join(name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

fn find_tool(names: &[&str], extra_paths: &[PathBuf]) -> Option<PathBuf> {
    find_in_path(names).or_else(|| extra_paths.iter().find(|p| p.is_file()).cloned())
}

fn first_non_empty_line(raw: &str) -> Option<String> {
    let clean = strip_ansi_and_spinners(raw);
    clean
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(str::to_string)
}

fn normalize_tool_version(raw: &str) -> String {
    let Some(line) = first_non_empty_line(raw) else {
        return String::new();
    };
    for token in line.split_whitespace() {
        let trimmed = token.trim_start_matches('v').trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '-');
        if trimmed.chars().next().is_some_and(|c| c.is_ascii_digit()) && trimmed.contains('.') {
            return trimmed.to_string();
        }
    }
    line
}

fn resolve_claude() -> Option<PathBuf> {
    let mut extras = Vec::new();
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let npm = PathBuf::from(appdata).join("npm");
        extras.push(npm.join("claude.cmd"));
        extras.push(npm.join("claude.exe"));
    }
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        let p = PathBuf::from(profile);
        extras.push(p.join(".local").join("bin").join("claude.exe"));
        extras.push(p.join(".claude").join("local").join("claude.exe"));
    }
    find_tool(&["claude.cmd", "claude.exe"], &extras)
}

fn resolve_codex() -> Option<PathBuf> {
    let mut extras = Vec::new();
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let npm = PathBuf::from(appdata).join("npm");
        extras.push(npm.join("codex.cmd"));
        extras.push(npm.join("codex.exe"));
    }
    find_tool(&["codex.cmd", "codex.exe"], &extras)
}

fn resolve_npm() -> Option<PathBuf> {
    let mut extras = Vec::new();
    if let Some(appdata) = std::env::var_os("APPDATA") {
        extras.push(PathBuf::from(appdata).join("npm").join("npm.cmd"));
    }
    if let Some(pf) = std::env::var_os("ProgramFiles") {
        extras.push(PathBuf::from(pf).join("nodejs").join("npm.cmd"));
    }
    find_tool(&["npm.cmd", "npm.exe"], &extras)
}

fn resolve_agy() -> Option<PathBuf> {
    let mut extras = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let base = PathBuf::from(local);
        extras.push(base.join("agy").join("bin").join("agy.exe"));
        extras.push(base.join("Programs").join("agy").join("agy.exe"));
        extras.push(base.join("Programs").join("Antigravity").join("bin").join("agy.cmd"));
        extras.push(base.join("Programs").join("Antigravity").join("bin").join("agy.exe"));
    }
    find_tool(&["agy.exe", "agy.cmd"], &extras)
}

fn resolve_winget() -> Option<PathBuf> {
    let mut extras = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        extras.push(
            PathBuf::from(local)
                .join("Microsoft")
                .join("WindowsApps")
                .join("winget.exe"),
        );
    }
    find_tool(&["winget.exe"], &extras)
}

fn resolve_nvidia_smi() -> Option<PathBuf> {
    let mut extras = vec![PathBuf::from(crate::util::system("nvidia-smi.exe"))];
    if let Some(pf) = std::env::var_os("ProgramFiles") {
        extras.push(
            PathBuf::from(pf)
                .join("NVIDIA Corporation")
                .join("NVSMI")
                .join("nvidia-smi.exe"),
        );
    }
    find_tool(&["nvidia-smi.exe"], &extras)
}

fn is_nvidia_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.contains("nvidia") || low.contains("geforce") || low.contains("quadro") || low.contains("rtx") || low.contains("gtx")
}

fn setupdi_prop(
    dev_info: windows::Win32::Devices::DeviceAndDriverInstallation::HDEVINFO,
    dev_data: &SP_DEVINFO_DATA,
    prop: windows::Win32::Devices::DeviceAndDriverInstallation::SETUP_DI_REGISTRY_PROPERTY,
) -> Option<String> {
    let mut buf = vec![0u8; 1024];
    let mut needed = 0u32;
    unsafe {
        SetupDiGetDeviceRegistryPropertyW(
            dev_info,
            dev_data,
            prop,
            None,
            Some(&mut buf),
            Some(&mut needed),
        )
    }
    .ok()?;
    let len = (needed as usize).min(buf.len());
    let text = crate::util::utf16(&buf[..len]);
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn detect_gpu_via_setupdi_and_registry() -> Option<(String, String)> {
    const CLASS_PATH: &str =
        r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
    let mut candidates: Vec<(String, String)> = Vec::new();

    unsafe {
        if let Ok(dev_info) =
            SetupDiGetClassDevsW(Some(&GUID_DEVCLASS_DISPLAY), None, None, DIGCF_PRESENT)
        {
            let mut idx = 0u32;
            loop {
                let mut dev_data = SP_DEVINFO_DATA {
                    cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
                    ..Default::default()
                };
                if SetupDiEnumDeviceInfo(dev_info, idx, &mut dev_data).is_err() {
                    break;
                }
                idx += 1;

                let desc = setupdi_prop(dev_info, &dev_data, SPDRP_DEVICEDESC).unwrap_or_default();
                if let Some(driver_sub) = setupdi_prop(dev_info, &dev_data, SPDRP_DRIVER) {
                    let key_path = format!(r"SYSTEM\CurrentControlSet\Control\Class\{driver_sub}");
                    let drv_ver = crate::util::reg_text(HKEY_LOCAL_MACHINE, &key_path, "DriverVersion");
                    let drv_desc = crate::util::reg_text(HKEY_LOCAL_MACHINE, &key_path, "DriverDesc")
                        .unwrap_or_default();
                    let name = if !desc.is_empty() { desc } else { drv_desc };
                    if let Some(ver) = drv_ver {
                        let norm = parse_nvidia_driver_version(&ver).unwrap_or_else(|| ver.trim().to_string());
                        if !norm.is_empty() {
                            candidates.push((name, norm));
                        }
                    }
                }
            }
            let _ = SetupDiDestroyDeviceInfoList(dev_info);
        }
    }

    if candidates.is_empty() {
        for sub in crate::util::reg_keys(HKEY_LOCAL_MACHINE, CLASS_PATH) {
            if sub.eq_ignore_ascii_case("Properties") {
                continue;
            }
            let key_path = format!(r"{CLASS_PATH}\{sub}");
            let Some(ver) = crate::util::reg_text(HKEY_LOCAL_MACHINE, &key_path, "DriverVersion")
            else {
                continue;
            };
            let name = crate::util::reg_text(HKEY_LOCAL_MACHINE, &key_path, "DriverDesc")
                .unwrap_or_default();
            let norm = parse_nvidia_driver_version(&ver).unwrap_or_else(|| ver.trim().to_string());
            if !norm.is_empty() {
                candidates.push((name, norm));
            }
        }
    }

    if let Some(nv) = candidates.iter().find(|(n, _)| is_nvidia_name(n)) {
        return Some(nv.clone());
    }
    candidates.into_iter().next()
}

fn detect_gpu_via_nvidia_smi() -> Option<(String, String)> {
    let smi = resolve_nvidia_smi()?;
    let res = run_tool(
        &smi,
        &["--query-gpu=name,driver_version", "--format=csv,noheader"],
        PROBE_TIMEOUT,
    )
    .ok()?;
    if res.timed_out || res.code != Some(0) {
        return None;
    }
    let line = first_non_empty_line(&res.stdout)?;
    let (name, ver) = line.split_once(',')?;
    let norm = parse_nvidia_driver_version(ver).unwrap_or_else(|| ver.trim().to_string());
    (!norm.is_empty()).then(|| (name.trim().to_string(), norm))
}

fn detect_gpu_vendor(name: &str) -> &'static str {
    let low = name.to_ascii_lowercase();
    if low.contains("nvidia")
        || low.contains("geforce")
        || low.contains("quadro")
        || low.contains("rtx")
        || low.contains("gtx")
    {
        "nvidia"
    } else if low.contains("amd") || low.contains("radeon") {
        "amd"
    } else if low.contains("intel") || low.contains("iris") || low.contains("uhd") || low.contains("arc") {
        "intel"
    } else {
        "other"
    }
}

pub fn check_gpu_status() -> CategoryReport {
    let detected = detect_gpu_via_setupdi_and_registry().or_else(detect_gpu_via_nvidia_smi);
    let mut report = CategoryReport {
        category: UpdateCategory::Gpu,
        ..Default::default()
    };

    match detected {
        Some((name, ver)) => {
            let display_name = if name.is_empty() {
                "Graphics Adapter".to_string()
            } else {
                name
            };
            let vendor = detect_gpu_vendor(&display_name);
            let (id, hint) = match vendor {
                "nvidia" => ("NVIDIA.GPU", "check via NVIDIA App"),
                "amd" => ("AMD.GPU", "check via AMD Adrenalin"),
                "intel" => ("INTEL.GPU", "check via Intel Arc Control"),
                _ => ("GPU.ADAPTER", "check vendor utility"),
            };
            report.status = format!("Driver {ver} installed ({hint})");
            report.items.push(UpdateEntry {
                id: id.into(),
                name: display_name,
                installed: ver,
                available: None,
                category: UpdateCategory::Gpu,
                action_kind: UpdateActionKind::NvidiaUpdater,
            });
        }
        None => {
            report.status = "GPU driver not detected".into();
        }
    }

    report
}

pub fn launch_nvidia_updater() -> std::result::Result<(), String> {
    let mut candidates = Vec::new();
    for env_key in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(pf) = std::env::var_os(env_key) {
            let base = PathBuf::from(pf).join("NVIDIA Corporation");
            candidates.push(base.join("NVIDIA app").join("CEF").join("NVIDIA app.exe"));
            candidates.push(base.join("NVIDIA App").join("CEF").join("NVIDIA App.exe"));
            candidates.push(
                base.join("NVIDIA GeForce Experience")
                    .join("NVIDIA GeForce Experience.exe"),
            );
        }
    }

    if let Some(app) = candidates.into_iter().find(|p| p.is_file()) {
        let path_str = app.to_string_lossy().into_owned();
        if crate::util::open(&path_str) {
            return Ok(());
        }
    }

    if crate::util::open(NVIDIA_DRIVERS_URL) {
        Ok(())
    } else {
        Err("Could not launch NVIDIA updater or browser".into())
    }
}

fn probe_ai_tool(
    id: &str,
    display_name: &str,
    bin: Option<PathBuf>,
    action_kind: UpdateActionKind,
) -> UpdateEntry {
    let installed = match bin {
        Some(path) => match run_tool(&path, &["--version"], PROBE_TIMEOUT) {
            Ok(res) if !res.timed_out && res.code == Some(0) => {
                let ver = normalize_tool_version(&res.stdout);
                if ver.is_empty() {
                    "Installed".into()
                } else {
                    ver
                }
            }
            Ok(res) if res.timed_out => "Timed out".into(),
            _ => "Installed".into(),
        },
        None => "Not installed".into(),
    };

    UpdateEntry {
        id: id.into(),
        name: display_name.into(),
        installed,
        available: None,
        category: UpdateCategory::AiTools,
        action_kind,
    }
}

fn parse_msix_package_version(pkg_full_name: &str) -> Option<String> {
    let mut parts = pkg_full_name.trim().split('_');
    let _name = parts.next()?;
    let ver = parts.next()?.trim();
    if ver.is_empty() || !ver.chars().next()?.is_ascii_digit() {
        return None;
    }
    Some(ver.to_string())
}

fn file_version_native(path: &Path) -> Option<String> {
    let wide = HSTRING::from(path.as_os_str());
    let mut handle = 0u32;
    let size = unsafe { GetFileVersionInfoSizeW(&wide, Some(&mut handle)) };
    if size == 0 || size > (4 << 20) {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    unsafe { GetFileVersionInfoW(&wide, Some(handle), size, buf.as_mut_ptr().cast()) }.ok()?;
    let mut ptr: *mut core::ffi::c_void = std::ptr::null_mut();
    let mut len = 0u32;
    let ok = unsafe {
        VerQueryValueW(
            buf.as_ptr().cast(),
            windows::core::w!("\\"),
            &mut ptr,
            &mut len,
        )
    };
    if !ok.as_bool() || ptr.is_null() || (len as usize) < std::mem::size_of::<VS_FIXEDFILEINFO>() {
        return None;
    }
    let info = unsafe { std::ptr::read_unaligned(ptr.cast::<VS_FIXEDFILEINFO>()) };
    if info.dwSignature != 0xFEEF_04BD {
        return None;
    }
    let major = (info.dwFileVersionMS >> 16) & 0xFFFF;
    let minor = info.dwFileVersionMS & 0xFFFF;
    let build = (info.dwFileVersionLS >> 16) & 0xFFFF;
    let rev = info.dwFileVersionLS & 0xFFFF;
    if rev > 0 {
        Some(format!("{major}.{minor}.{build}.{rev}"))
    } else {
        Some(format!("{major}.{minor}.{build}"))
    }
}

fn probe_antigravity_desktop_version() -> Option<String> {
    let mut candidates = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(PathBuf::from(local).join("Programs").join("antigravity").join("Antigravity.exe"));
    }
    candidates.push(PathBuf::from(r"C:\Program Files\Antigravity\Antigravity.exe"));
    let exe = candidates.into_iter().find(|p| p.is_file())?;
    file_version_native(&exe)
}

fn probe_codex_desktop_version() -> Option<String> {
    const PACKAGES_KEY: &str =
        r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages";
    let keys = crate::util::reg_keys(HKEY_CURRENT_USER, PACKAGES_KEY);
    let best = keys
        .iter()
        .find(|name| name.starts_with("OpenAI.Codex_"))
        .or_else(|| keys.iter().find(|name| name.starts_with("OpenAI.ChatGPT_")))?;
    parse_msix_package_version(best)
}

pub fn check_ai_tools() -> CategoryReport {
    let (claude_entry, codex_entry, agy_entry) = std::thread::scope(|s| {
        let h1 = s.spawn(|| {
            probe_ai_tool(
                "claude",
                "Claude Code",
                resolve_claude(),
                UpdateActionKind::ClaudeUpdate,
            )
        });
        let h2 = s.spawn(|| {
            if let Some(codex) = resolve_codex() {
                probe_ai_tool("codex", "Codex", Some(codex), UpdateActionKind::CodexNpmUpdate)
            } else if let Some(ver) = probe_codex_desktop_version() {
                UpdateEntry {
                    id: "codex".into(),
                    name: "Codex".into(),
                    installed: ver,
                    available: None,
                    category: UpdateCategory::AiTools,
                    action_kind: UpdateActionKind::CodexNpmUpdate,
                }
            } else {
                probe_ai_tool("codex", "Codex", None, UpdateActionKind::CodexNpmUpdate)
            }
        });
        let h3 = s.spawn(|| {
            if let Some(ver) = probe_antigravity_desktop_version() {
                UpdateEntry {
                    id: "agy".into(),
                    name: "Antigravity".into(),
                    installed: ver,
                    available: None,
                    category: UpdateCategory::AiTools,
                    action_kind: UpdateActionKind::AgyCheck,
                }
            } else {
                probe_ai_tool(
                    "agy",
                    "Antigravity",
                    resolve_agy(),
                    UpdateActionKind::AgyCheck,
                )
            }
        });
        (
            h1.join().unwrap_or_else(|_| UpdateEntry {
                id: "claude".into(),
                name: "Claude Code".into(),
                installed: "Error".into(),
                available: None,
                category: UpdateCategory::AiTools,
                action_kind: UpdateActionKind::ClaudeUpdate,
            }),
            h2.join().unwrap_or_else(|_| UpdateEntry {
                id: "codex".into(),
                name: "Codex".into(),
                installed: "Error".into(),
                available: None,
                category: UpdateCategory::AiTools,
                action_kind: UpdateActionKind::CodexNpmUpdate,
            }),
            h3.join().unwrap_or_else(|_| UpdateEntry {
                id: "agy".into(),
                name: "Antigravity".into(),
                installed: "Error".into(),
                available: None,
                category: UpdateCategory::AiTools,
                action_kind: UpdateActionKind::AgyCheck,
            }),
        )
    });

    let items = vec![claude_entry, codex_entry, agy_entry];
    let ready = items
        .iter()
        .filter(|e| e.installed != "Not installed" && e.installed != "Error")
        .count();

    CategoryReport {
        category: UpdateCategory::AiTools,
        status: format!("{ready}/3 AI tools installed"),
        items,
        outdated_count: 0,
        busy: false,
        last_error: None,
        last_output: None,
    }
}

fn summarize_cmd_output(label: &str, res: std::io::Result<CmdResult>, ignore_nonzero: bool) -> (Option<String>, Option<String>) {
    match res {
        Ok(r) => {
            let combined = strip_ansi_and_spinners(&format!("{}\n{}", r.stdout, r.stderr));
            let first = combined
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .take(2)
                .collect::<Vec<_>>()
                .join(" ");
            if r.timed_out {
                (
                    Some(format!("{label}: timed out")),
                    Some(format!("{label} timed out after {}s", UPDATE_TIMEOUT.as_secs())),
                )
            } else if r.code == Some(0) || ignore_nonzero {
                let msg = if first.is_empty() {
                    format!("{label}: done")
                } else {
                    format!("{label}: {first}")
                };
                (Some(msg), None)
            } else {
                let err = if first.is_empty() {
                    format!("{label} failed (exit {:?})", r.code)
                } else {
                    format!("{label}: {first}")
                };
                (Some(err.clone()), Some(err))
            }
        }
        Err(e) => {
            let msg = format!("{label}: {e}");
            (Some(msg.clone()), Some(msg))
        }
    }
}

pub fn run_ai_tools_update() -> CategoryReport {
    let mut outputs = Vec::new();
    let mut errors = Vec::new();

    if let Some(claude) = resolve_claude() {
        let (out, err) = summarize_cmd_output(
            "Claude Code",
            run_tool(&claude, &["update"], UPDATE_TIMEOUT),
            false,
        );
        if let Some(o) = out {
            outputs.push(o);
        }
        if let Some(e) = err {
            errors.push(e);
        }
    } else {
        outputs.push("Claude Code: not installed".into());
    }

    if let Some(npm) = resolve_npm() {
        let (out, err) = summarize_cmd_output(
            "Codex CLI",
            run_tool(&npm, &["update", "-g", "@openai/codex"], UPDATE_TIMEOUT),
            false,
        );
        if let Some(o) = out {
            outputs.push(o);
        }
        if let Some(e) = err {
            errors.push(e);
        }
    } else {
        outputs.push("Codex CLI: npm not found".into());
    }

    if let Some(agy) = resolve_agy() {
        let (out, _) = summarize_cmd_output(
            "Antigravity",
            run_tool(&agy, &["update"], UPDATE_TIMEOUT),
            true,
        );
        if let Some(o) = out {
            outputs.push(o);
        }
    } else {
        outputs.push("Antigravity: not installed".into());
    }

    let mut report = check_ai_tools();
    report.busy = false;
    report.last_output = (!outputs.is_empty()).then(|| outputs.join("\n"));
    if errors.is_empty() {
        report.status = "AI tools updated".into();
        report.last_error = None;
    } else {
        report.status = "AI update completed with notes".into();
        report.last_error = Some(errors.join("; "));
    }
    report
}

fn skip_file() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Vespera").join("updates-skip.txt"))
}

fn legacy_skip_file() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("LiteWallpaper").join("updates-skip.txt"))
}

/// Packages winget lists but says do not fit this PC; they are hidden instead of failing on every click.
fn skip_set() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    static SET: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> = std::sync::OnceLock::new();
    SET.get_or_init(|| {
        let loaded: std::collections::HashSet<String> = skip_file()
            .filter(|p| p.exists())
            .or_else(legacy_skip_file)
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|t| t.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect())
            .unwrap_or_default();
        std::sync::Mutex::new(loaded)
    })
}

fn remember_not_applicable(id: &str) {
    let mut set = match skip_set().lock() {
        Ok(s) => s,
        Err(e) => e.into_inner(),
    };
    if set.insert(id.to_string()) {
        if let Some(p) = skip_file() {
            if let Some(parent) = p.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let mut ids: Vec<&str> = set.iter().map(String::as_str).collect();
            ids.sort_unstable();
            let _ = std::fs::write(p, ids.join("\n"));
        }
    }
}

fn skip_version_key(id: &str, available: Option<&str>) -> Option<String> {
    let v = available?.trim();
    if v.is_empty() {
        return None;
    }
    Some(format!("{id}@{v}"))
}

fn drop_skipped(entries: Vec<UpdateEntry>, skip: &std::collections::HashSet<String>) -> Vec<UpdateEntry> {
    entries
        .into_iter()
        .filter(|e| {
            !skip.contains(&e.id)
                && !skip_version_key(&e.id, e.available.as_deref()).is_some_and(|k| skip.contains(&k))
        })
        .collect()
}

fn winget_report_for(category: UpdateCategory, items: Vec<UpdateEntry>) -> CategoryReport {
    let outdated_count = items.len();
    let status = match outdated_count {
        0 => "Up to date".into(),
        1 => "1 update available".into(),
        n => format!("{n} updates available"),
    };
    CategoryReport {
        category,
        status,
        items,
        outdated_count,
        busy: false,
        last_error: None,
        last_output: None,
    }
}

pub fn check_winget_upgrades() -> (CategoryReport, CategoryReport) {
    let Some(_guard) = WingetGuard::acquire() else {
        let mut apps = winget_report_for(UpdateCategory::WindowsApps, Vec::new());
        let mut runtimes = winget_report_for(UpdateCategory::Runtimes, Vec::new());
        apps.status = "Update check in progress".into();
        runtimes.status = "Update check in progress".into();
        return (apps, runtimes);
    };
    check_winget_upgrades_inner()
}

fn check_winget_upgrades_inner() -> (CategoryReport, CategoryReport) {
    let Some(winget) = resolve_winget() else {
        let mut apps = winget_report_for(UpdateCategory::WindowsApps, Vec::new());
        let mut runtimes = winget_report_for(UpdateCategory::Runtimes, Vec::new());
        apps.status = "winget not installed".into();
        runtimes.status = "winget not installed".into();
        return (apps, runtimes);
    };

    let res = run_tool(
        &winget,
        &[
            "upgrade",
            "--include-unknown",
            "--disable-interactivity",
            "--accept-source-agreements",
        ],
        UPDATE_TIMEOUT,
    );

    let (stdout, err_msg) = match res {
        Ok(r) if r.timed_out => (String::new(), Some("winget upgrade check timed out".to_string())),
        Ok(r) => {
            let clean = strip_ansi_and_spinners(&r.stdout);
            let low = clean.to_ascii_lowercase();
            let no_apps = r.code == Some(0)
                || r.code == Some(WINGET_NO_APPLICATIONS_FOUND)
                || low.contains("no installed package found matching input criteria");
            if no_apps {
                (clean, None)
            } else {
                let err = first_non_empty_line(&r.stderr)
                    .or_else(|| first_non_empty_line(&clean))
                    .unwrap_or_else(|| format!("winget exited with {:?}", r.code));
                (clean, Some(err))
            }
        }
        Err(e) => (String::new(), Some(format!("Failed to launch winget: {e}"))),
    };

    if let Some(err) = err_msg {
        let mut apps = winget_report_for(UpdateCategory::WindowsApps, Vec::new());
        let mut runtimes = winget_report_for(UpdateCategory::Runtimes, Vec::new());
        apps.status = "Check failed".into();
        runtimes.status = "Check failed".into();
        apps.last_error = Some(err.clone());
        runtimes.last_error = Some(err);
        return (apps, runtimes);
    }

    let skip = skip_set().lock().map(|s| s.clone()).unwrap_or_default();
    let entries = drop_skipped(parse_winget_upgrade_output(&stdout), &skip);
    let mut app_items = Vec::new();
    let mut runtime_items = Vec::new();
    for entry in entries {
        match entry.category {
            UpdateCategory::Runtimes => runtime_items.push(entry),
            _ => app_items.push(entry),
        }
    }

    (
        winget_report_for(UpdateCategory::WindowsApps, app_items),
        winget_report_for(UpdateCategory::Runtimes, runtime_items),
    )
}

fn is_truncated_winget_col(s: &str) -> bool {
    s.ends_with("...") || s.ends_with('\u{2026}')
}

fn upgrade_winget_target_args(id: &str, name: Option<&str>) -> Option<(bool, String)> {
    let trimmed = id.trim();
    if trimmed.is_empty() {
        return None;
    }
    if is_truncated_winget_col(trimmed) {
        if let Some(n) = name.map(str::trim).filter(|n| !n.is_empty() && !is_truncated_winget_col(n)) {
            return Some((false, n.to_string()));
        }
        return None;
    }
    Some((true, trimmed.to_string()))
}

pub fn run_winget_category_update(category: UpdateCategory, ids: &[String]) -> CategoryReport {
    if !matches!(category, UpdateCategory::WindowsApps | UpdateCategory::Runtimes) {
        return CategoryReport {
            category,
            status: "Unsupported category".into(),
            ..Default::default()
        };
    }

    let Some(_guard) = WingetGuard::acquire() else {
        return CategoryReport {
            category,
            status: "Another winget operation is already running".into(),
            ..Default::default()
        };
    };

    let Some(winget) = resolve_winget() else {
        return CategoryReport {
            category,
            status: "winget not installed".into(),
            last_error: Some("winget.exe not found".into()),
            ..Default::default()
        };
    };

    let (apps_before, runtimes_before) = check_winget_upgrades_inner();
    let existing = if category == UpdateCategory::Runtimes {
        &runtimes_before.items
    } else {
        &apps_before.items
    };

    let targets: Vec<(String, Option<String>)> = if ids.is_empty() {
        existing
            .iter()
            .map(|e| (e.id.clone(), Some(e.name.clone())))
            .collect()
    } else {
        ids.iter()
            .map(|id| {
                let name = existing
                    .iter()
                    .find(|e| e.id == *id)
                    .map(|e| e.name.clone());
                (id.clone(), name)
            })
            .collect()
    };

    let mut outputs = Vec::new();
    let mut errors = Vec::new();
    let mut succeeded_ids = std::collections::HashSet::new();

    for (id, name) in targets {
        let Some((by_id, selector)) = upgrade_winget_target_args(&id, name.as_deref()) else {
            outputs.push(format!("{id}: skipped truncated winget id"));
            continue;
        };

        let mut args: Vec<&str> = vec!["upgrade"];
        if by_id {
            args.push("--id");
            args.push(&selector);
            args.push("--exact");
        } else {
            args.push("--name");
            args.push(&selector);
            args.push("--exact");
        }
        args.extend_from_slice(&[
            "--silent",
            "--include-unknown",
            "--disable-interactivity",
            "--accept-package-agreements",
            "--accept-source-agreements",
        ]);

        match run_tool(&winget, &args, INSTALL_TIMEOUT) {
            Ok(r) if r.timed_out => {
                let msg = format!("{selector}: timed out");
                outputs.push(msg.clone());
                errors.push(msg);
            }
            Ok(r) if r.code == Some(WINGET_UPDATE_NOT_APPLICABLE) => {
                remember_not_applicable(&id);
                outputs.push(format!("{selector}: no newer version fits this PC, hidden"));
            }
            Ok(r) if r.code == Some(0) || r.code == Some(WINGET_NO_APPLICATIONS_FOUND) => {
                if r.code == Some(0) {
                    succeeded_ids.insert(id.clone());
                }
                outputs.push(format!("{selector}: updated"));
            }
            Ok(r) => {
                let detail = first_non_empty_line(&r.stderr)
                    .or_else(|| first_non_empty_line(&r.stdout))
                    .unwrap_or_else(|| format!("exit {:?}", r.code));
                let msg = format!("{selector}: {detail}");
                outputs.push(msg.clone());
                errors.push(msg);
            }
            Err(e) => {
                let msg = format!("{selector}: {e}");
                outputs.push(msg.clone());
                errors.push(msg);
            }
        }
    }

    let (apps_after, runtimes_after) = check_winget_upgrades_inner();
    let after = if category == UpdateCategory::Runtimes {
        runtimes_after
    } else {
        apps_after
    };
    for item in &after.items {
        if succeeded_ids.contains(&item.id) && item.installed.eq_ignore_ascii_case("unknown") {
            if let Some(vk) = skip_version_key(&item.id, item.available.as_deref()) {
                remember_not_applicable(&vk);
            }
        }
    }
    let skip_after = skip_set().lock().map(|s| s.clone()).unwrap_or_default();
    let filtered = drop_skipped(after.items, &skip_after);
    let mut report = winget_report_for(category, filtered);
    report.busy = false;
    report.last_output = (!outputs.is_empty()).then(|| outputs.join("\n"));
    if !errors.is_empty() {
        report.last_error = Some(errors.join("; "));
    }
    report
}

pub fn check_all_updates() -> UnifiedUpdatesSnapshot {
    let (gpu, ai, (apps, runtimes)) = std::thread::scope(|s| {
        let h_gpu = s.spawn(check_gpu_status);
        let h_ai = s.spawn(check_ai_tools);
        let h_winget = s.spawn(check_winget_upgrades);
        (
            h_gpu.join().unwrap_or_else(|_| CategoryReport {
                category: UpdateCategory::Gpu,
                status: "Check failed".into(),
                ..Default::default()
            }),
            h_ai.join().unwrap_or_else(|_| CategoryReport {
                category: UpdateCategory::AiTools,
                status: "Check failed".into(),
                ..Default::default()
            }),
            h_winget.join().unwrap_or_else(|_| {
                (
                    CategoryReport {
                        category: UpdateCategory::WindowsApps,
                        status: "Check failed".into(),
                        ..Default::default()
                    },
                    CategoryReport {
                        category: UpdateCategory::Runtimes,
                        status: "Check failed".into(),
                        ..Default::default()
                    },
                )
            }),
        )
    });

    UnifiedUpdatesSnapshot {
        checked_at: crate::util::now(),
        checking: false,
        categories: [gpu, ai, apps, runtimes],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packages_winget_says_do_not_fit_are_hidden() {
        let e = |id: &str| UpdateEntry {
            id: id.into(),
            name: id.into(),
            installed: "1".into(),
            available: Some("2".into()),
            category: UpdateCategory::WindowsApps,
            action_kind: UpdateActionKind::WingetUpgrade,
        };
        let skip: std::collections::HashSet<String> = ["Epic.Launcher".to_string()].into();
        let kept = drop_skipped(vec![e("Epic.Launcher"), e("Obsidian.Obsidian")], &skip);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].id, "Obsidian.Obsidian");
    }

    #[test]
    fn installed_unknown_version_package_hides_same_version_only() {
        let mk = |available: &str| UpdateEntry {
            id: "CreativeTechnology.OpenAL".into(),
            name: "OpenAL".into(),
            installed: "Unknown".into(),
            available: Some(available.into()),
            category: UpdateCategory::WindowsApps,
            action_kind: UpdateActionKind::WingetUpgrade,
        };
        let skip: std::collections::HashSet<String> =
            [skip_version_key("CreativeTechnology.OpenAL", Some("1.1")).unwrap()].into();
        let kept = drop_skipped(vec![mk("1.1"), mk("1.2")], &skip);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].available.as_deref(), Some("1.2"));
    }

    #[test]
    fn cmd_shim_line_quotes_spaces_and_special_chars() {
        let line = build_cmd_shim_line(
            Path::new(r"C:\Program Files\nodejs\npm.cmd"),
            &["update", "-g", "@openai/codex", "a&b"],
        );
        assert_eq!(
            line,
            r#"/d /s /c ""C:\Program Files\nodejs\npm.cmd" update -g @openai/codex "a&b"""#
        );
    }

    #[test]
    fn parses_msix_package_version_for_codex_desktop() {
        assert_eq!(
            parse_msix_package_version("OpenAI.Codex_26.1218.14179.0_x64__2p2nqsd0c76g0"),
            Some("26.1218.14179.0".into())
        );
        assert_eq!(parse_msix_package_version("OpenAI.Codex"), None);
        assert_eq!(parse_msix_package_version("OpenAI.Codex_abc_x64__123"), None);
    }

    #[test]
    fn normalize_tool_version_extracts_semver() {
        assert_eq!(normalize_tool_version("2.1.76 (Claude Code)\n"), "2.1.76");
        assert_eq!(normalize_tool_version("codex-cli v0.42.0"), "0.42.0");
        assert_eq!(normalize_tool_version("\x1b[32m1.2.3\x1b[0m"), "1.2.3");
        assert_eq!(normalize_tool_version("   "), "");
    }

    #[test]
    fn winget_target_selector_handles_truncated_ids() {
        assert_eq!(
            upgrade_winget_target_args("Brave.Brave", Some("Brave")),
            Some((true, "Brave.Brave".into()))
        );
        assert_eq!(
            upgrade_winget_target_args("Microsoft.VisualStudioCo\u{2026}", Some("Visual Studio Code")),
            Some((false, "Visual Studio Code".into()))
        );
        assert_eq!(
            upgrade_winget_target_args("Discord.Discord...", Some("Discord...")),
            None
        );
    }

    #[test]
    fn gpu_status_probe_does_not_panic_and_uses_safe_status() {
        let rep = check_gpu_status();
        assert_eq!(rep.category, UpdateCategory::Gpu);
        assert!(!rep.status.is_empty());
        assert_eq!(rep.outdated_count, 0);
        if let Some(item) = rep.items.first() {
            assert!(!item.installed.is_empty());
            assert!(rep.status.contains("NVIDIA App") || rep.status.contains("installed"));
        }
    }

    #[test]
    fn spawn_and_wait_enforces_timeout_with_no_window() {
        let mut cmd = Command::new(crate::util::system("ping.exe"));
        cmd.args(["-n", "10", "127.0.0.1"]);
        let res = spawn_and_wait(cmd, Duration::from_millis(200)).unwrap();
        assert!(res.timed_out);
    }
}
