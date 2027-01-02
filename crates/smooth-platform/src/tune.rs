//! 100% reversible system tuning: Power Plans, Game Mode, Startup Apps, Eco Governor, ISLC state, and ParkControl.
use crate::util::{reg_bytes, reg_set_bytes, reg_set_u32, reg_u32, text, utf16};
pub use smooth_core::tune::TuneState;
use std::collections::HashMap;
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use windows::core::{GUID, HSTRING, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, LocalFree, ERROR_INVALID_PARAMETER, ERROR_MORE_DATA, ERROR_SUCCESS,
    E_ACCESSDENIED, E_FAIL, HLOCAL,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Power::{
    PowerGetActiveScheme, PowerReadACValueIndex, PowerSetActiveScheme, PowerWriteACValueIndex,
};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_EXPAND_SZ,
    REG_SZ,
};
use windows::Win32::System::Threading::{
    GetPriorityClass, GetProcessInformation, OpenProcess, ProcessPowerThrottling,
    SetPriorityClass, SetProcessInformation, BELOW_NORMAL_PRIORITY_CLASS, CREATE_NO_WINDOW,
    NORMAL_PRIORITY_CLASS, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION,
};

const GAME_BAR_KEY: &str = r"Software\Microsoft\GameBar";
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const STARTUP_APPROVED_RUN_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

const SUB_PROCESSOR: GUID = GUID::from_u128(0x54533251_82be_4824_96c1_47b60b740d00);
const CPMINCORES: GUID = GUID::from_u128(0x0cc5b647_c1df_4637_891a_dec35c318583);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PowerPlan {
    pub guid: u128,
    pub name: String,
    pub active: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartupApp {
    pub name: String,
    pub command: String,
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunningAppEntry {
    pub name: String,
    pub exe: String,
    pub pids: Vec<u32>,
    pub mem_bytes: u64,
    pub eco_active: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoreParkingStatus {
    pub supported: bool,
    pub min_cores_pct: u32,
    pub unparked: bool,
}

pub fn list_power_plans() -> Vec<PowerPlan> {
    crate::power::plans()
        .into_iter()
        .map(|p| PowerPlan {
            guid: p.id,
            name: p.name,
            active: p.active,
        })
        .collect()
}

pub fn set_power_plan(guid: u128) -> crate::Result<()> {
    let scheme = GUID::from_u128(guid);
    unsafe { PowerSetActiveScheme(None, Some(&scheme)) }.ok()
}

pub fn game_mode_enabled() -> bool {
    reg_u32(HKEY_CURRENT_USER, GAME_BAR_KEY, "AllowAutoGameMode") != Some(0)
}

pub fn set_game_mode(enabled: bool) -> crate::Result<()> {
    reg_set_u32(
        HKEY_CURRENT_USER,
        GAME_BAR_KEY,
        "AllowAutoGameMode",
        u32::from(enabled),
    )
}

fn is_startup_approved(bytes: Option<&[u8]>) -> bool {
    match bytes {
        Some(b) if !b.is_empty() => b[0] % 2 == 0,
        _ => true,
    }
}

pub fn list_startup_apps() -> Vec<StartupApp> {
    let mut apps = Vec::new();
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            &HSTRING::from(RUN_KEY),
            None,
            KEY_READ,
            &mut key,
        )
        .is_err()
        {
            return apps;
        }

        let mut name_buf = vec![0u16; 512];
        let mut data_buf = vec![0u8; 4096];
        let mut index = 0u32;

        loop {
            let mut retried = false;
            loop {
                let mut name_len = name_buf.len() as u32;
                let mut data_len = data_buf.len() as u32;
                let mut val_type = 0u32;
                let err = RegEnumValueW(
                    key,
                    index,
                    Some(PWSTR(name_buf.as_mut_ptr())),
                    &mut name_len,
                    None,
                    Some(&mut val_type),
                    Some(data_buf.as_mut_ptr()),
                    Some(&mut data_len),
                );

                if err == ERROR_MORE_DATA && !retried {
                    retried = true;
                    if name_len as usize >= name_buf.len() {
                        name_buf.resize(name_len as usize + 64, 0);
                    }
                    if data_len as usize > data_buf.len() {
                        data_buf.resize(data_len as usize, 0);
                    }
                    continue;
                }

                if err != ERROR_SUCCESS {
                    let _ = RegCloseKey(key);
                    apps.sort_by(|a: &StartupApp, b: &StartupApp| {
                        a.name.to_lowercase().cmp(&b.name.to_lowercase())
                    });
                    return apps;
                }

                if val_type == REG_SZ.0 || val_type == REG_EXPAND_SZ.0 {
                    let name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
                    if !name.is_empty() {
                        let command = utf16(&data_buf[..data_len as usize]);
                        let approved = reg_bytes(
                            HKEY_CURRENT_USER,
                            STARTUP_APPROVED_RUN_KEY,
                            &name,
                        );
                        let enabled = is_startup_approved(approved.as_deref());
                        apps.push(StartupApp {
                            name,
                            command,
                            enabled,
                        });
                    }
                }
                break;
            }
            index += 1;
        }
    }
}

pub fn set_startup_app_enabled(name: &str, enabled: bool) -> crate::Result<()> {
    if name.trim().is_empty() {
        return ERROR_INVALID_PARAMETER.ok();
    }
    let mut blob = [0u8; 12];
    blob[0] = if enabled { 0x02 } else { 0x03 };
    reg_set_bytes(HKEY_CURRENT_USER, STARTUP_APPROVED_RUN_KEY, name, &blob)
}

/// Shared `%LOCALAPPDATA%\Vespera\system-tune.json` path.
pub fn tune_state_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("Vespera").join("system-tune.json")
}

fn legacy_tune_state_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("LiteWallpaper").join("system-tune.json")
}

fn load_tune_state_from(path: &Path) -> TuneState {
    crate::util::read(path)
        .map(|s| TuneState::parse(&s))
        .unwrap_or_default()
}

fn save_tune_state_to(path: &Path, state: &TuneState) -> crate::Result<()> {
    let json = state
        .to_json()
        .map_err(|e| crate::Error::new(E_FAIL, format!("serialize system-tune.json: {e}")))?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| crate::Error::new(E_FAIL, format!("create tune dir: {e}")))?;
    }
    let tmp = path.with_extension("json.tmp");
    // Write UTF-8 without BOM atomically.
    std::fs::write(&tmp, json.as_bytes())
        .map_err(|e| crate::Error::new(E_FAIL, format!("write tune temp file: {e}")))?;
    if let Err(err) = std::fs::rename(&tmp, path) {
        if std::fs::write(path, json.as_bytes()).is_ok() {
            let _ = std::fs::remove_file(&tmp);
        } else {
            let _ = std::fs::remove_file(&tmp);
            return Err(crate::Error::new(E_FAIL, format!("rename tune file: {err}")));
        }
    }
    Ok(())
}

pub fn load_tune_state() -> TuneState {
    let p = tune_state_path();
    if p.exists() {
        load_tune_state_from(&p)
    } else {
        load_tune_state_from(&legacy_tune_state_path())
    }
}

pub fn save_tune_state(state: &TuneState) -> crate::Result<()> {
    save_tune_state_to(&tune_state_path(), state)
}

fn process_mem_and_eco(pid: u32) -> (u64, bool) {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return (0, false);
        };
        let mut pmc = PROCESS_MEMORY_COUNTERS {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            ..Default::default()
        };
        let mem = if GetProcessMemoryInfo(h, &mut pmc, pmc.cb).is_ok() {
            pmc.WorkingSetSize as u64
        } else {
            0
        };

        let mut pt = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ..Default::default()
        };
        let eco_qos = GetProcessInformation(
            h,
            ProcessPowerThrottling,
            (&mut pt as *mut PROCESS_POWER_THROTTLING_STATE).cast(),
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
        .is_ok()
            && (pt.StateMask & PROCESS_POWER_THROTTLING_EXECUTION_SPEED) != 0;

        let prio_low = GetPriorityClass(h) == BELOW_NORMAL_PRIORITY_CLASS.0;
        let _ = CloseHandle(h);
        (mem, eco_qos || prio_low)
    }
}

fn display_name_for_exe(exe: &str) -> String {
    let stem = exe
        .rsplit_once('.')
        .map_or(exe, |(s, _)| s)
        .trim();
    if stem.is_empty() {
        exe.to_string()
    } else {
        stem.to_string()
    }
}

/// Snapshots running user apps eligible for EcoQoS throttling (excludes OS critical & Vespera processes).
pub fn list_throttleable_apps() -> Vec<RunningAppEntry> {
    let self_pid = std::process::id();
    let mut grouped: HashMap<String, RunningAppEntry> = HashMap::new();

    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return Vec::new();
        };
        let mut pe = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut pe).is_ok() {
            loop {
                let pid = pe.th32ProcessID;
                if pid != 0 && pid != 4 && pid != self_pid {
                    let exe = text(&pe.szExeFile);
                    if !exe.is_empty() && !crate::stats::is_protected_process(&exe) {
                        let key = exe.to_ascii_lowercase();
                        let (mem, eco) = process_mem_and_eco(pid);
                        grouped
                            .entry(key)
                            .and_modify(|entry| {
                                entry.pids.push(pid);
                                entry.mem_bytes = entry.mem_bytes.saturating_add(mem);
                                entry.eco_active |= eco;
                            })
                            .or_insert_with(|| RunningAppEntry {
                                name: display_name_for_exe(&exe),
                                exe,
                                pids: vec![pid],
                                mem_bytes: mem,
                                eco_active: eco,
                            });
                    }
                }
                if Process32NextW(snap, &mut pe).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }

    let mut out: Vec<RunningAppEntry> = grouped.into_values().collect();
    out.sort_by(|a, b| {
        b.mem_bytes
            .cmp(&a.mem_bytes)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    out
}

/// Safely enables or reverses EcoQoS + Below-Normal priority for all running instances of `exe_name`.
/// Never kills processes and refuses protected OS/Vespera executables.
pub fn apply_eco_qos(exe_name: &str, enable: bool) -> crate::Result<u32> {
    let target = exe_name
        .trim()
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or("")
        .trim();
    if target.is_empty() {
        ERROR_INVALID_PARAMETER.ok()?;
    }
    if crate::stats::is_protected_process(target) {
        return Err(crate::Error::new(
            E_ACCESSDENIED,
            "Protected system or Vespera process cannot be throttled",
        ));
    }

    let self_pid = std::process::id();
    let mut updated = 0u32;

    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?;
        let mut pe = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut pe).is_ok() {
            loop {
                let pid = pe.th32ProcessID;
                if pid != 0 && pid != 4 && pid != self_pid {
                    let exe = text(&pe.szExeFile);
                    if exe.eq_ignore_ascii_case(target) {
                        if let Ok(h) = OpenProcess(
                            PROCESS_SET_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION,
                            false,
                            pid,
                        ) {
                            let state = PROCESS_POWER_THROTTLING_STATE {
                                Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
                                ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
                                StateMask: if enable {
                                    PROCESS_POWER_THROTTLING_EXECUTION_SPEED
                                } else {
                                    0
                                },
                            };
                            let pt_ok = SetProcessInformation(
                                h,
                                ProcessPowerThrottling,
                                (&state as *const PROCESS_POWER_THROTTLING_STATE).cast(),
                                std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
                            )
                            .is_ok();
                            let prio_ok = SetPriorityClass(
                                h,
                                if enable {
                                    BELOW_NORMAL_PRIORITY_CLASS
                                } else {
                                    NORMAL_PRIORITY_CLASS
                                },
                            )
                            .is_ok();
                            if pt_ok || prio_ok {
                                updated = updated.saturating_add(1);
                            }
                            let _ = CloseHandle(h);
                        }
                    }
                }
                if Process32NextW(snap, &mut pe).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }

    Ok(updated)
}

fn active_scheme_guid() -> Option<GUID> {
    unsafe {
        let mut ptr: *mut GUID = std::ptr::null_mut();
        if PowerGetActiveScheme(None, &mut ptr) != ERROR_SUCCESS || ptr.is_null() {
            return None;
        }
        let scheme = *ptr;
        let _ = LocalFree(Some(HLOCAL(ptr.cast())));
        Some(scheme)
    }
}

fn guid_string(g: &GUID) -> String {
    format!(
        "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7]
    )
}

fn run_powercfg(args: &[&str]) -> Option<(i32, String)> {
    let mut cmd = Command::new(crate::util::system("powercfg.exe"));
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW.0);

    let mut child = cmd.spawn().ok()?;
    let out_pipe = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = out_pipe {
            let _ = p.take(128 * 1024).read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    });

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut code = None;
    loop {
        match child.try_wait() {
            Ok(Some(s)) => {
                code = s.code();
                break;
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => break,
        }
    }

    let stdout = reader.join().unwrap_or_default();
    Some((code?, stdout))
}

fn parse_powercfg_ac_index(stdout: &str) -> Option<u32> {
    for line in stdout.lines() {
        let low = line.to_ascii_lowercase();
        if low.contains("current ac power setting index:") {
            if let Some((_, rhs)) = line.split_once(':') {
                let token = rhs.trim();
                if let Some(hex) = token.strip_prefix("0x").or_else(|| token.strip_prefix("0X")) {
                    if let Ok(val) = u32::from_str_radix(hex.trim(), 16) {
                        return Some(val);
                    }
                } else if let Ok(val) = token.parse::<u32>() {
                    return Some(val);
                }
            }
        }
    }
    None
}

pub fn core_parking_status() -> CoreParkingStatus {
    if let Some(scheme) = active_scheme_guid() {
        let mut val = 0u32;
        let err = unsafe {
            PowerReadACValueIndex(
                None,
                Some(&scheme),
                Some(&SUB_PROCESSOR),
                Some(&CPMINCORES),
                &mut val,
            )
        };
        if err == ERROR_SUCCESS {
            return CoreParkingStatus {
                supported: true,
                min_cores_pct: val,
                unparked: val >= 100,
            };
        }
    }

    if let Some((0, stdout)) = run_powercfg(&["/q", "SCHEME_CURRENT", "SUB_PROCESSOR", "CPMINCORES"]) {
        if let Some(val) = parse_powercfg_ac_index(&stdout) {
            return CoreParkingStatus {
                supported: true,
                min_cores_pct: val,
                unparked: val >= 100,
            };
        }
    }

    CoreParkingStatus {
        supported: false,
        min_cores_pct: 0,
        unparked: false,
    }
}

pub fn set_core_parking_unparked(unparked: bool) -> crate::Result<CoreParkingStatus> {
    let scheme = active_scheme_guid()
        .ok_or_else(|| crate::Error::new(E_FAIL, "Could not query active power scheme"))?;
    let scheme_str = guid_string(&scheme);
    let current = core_parking_status();

    let mut state = load_tune_state();
    let target_val = if unparked {
        if current.supported
            && (current.min_cores_pct < 100
                || state
                    .prior_core_parking
                    .as_ref()
                    .is_none_or(|(g, _)| !g.eq_ignore_ascii_case(&scheme_str)))
        {
            state.prior_core_parking = Some((scheme_str.clone(), current.min_cores_pct.min(100)));
            let _ = save_tune_state(&state);
        }
        100
    } else {
        let restore = match &state.prior_core_parking {
            Some((g, pct)) if g.eq_ignore_ascii_case(&scheme_str) => (*pct).min(100),
            _ => 5,
        };
        state.prior_core_parking = None;
        let _ = save_tune_state(&state);
        restore
    };

    let write_err = unsafe {
        PowerWriteACValueIndex(
            None,
            &scheme,
            Some(&SUB_PROCESSOR),
            Some(&CPMINCORES),
            target_val,
        )
    };
    let active_err = if write_err == ERROR_SUCCESS {
        unsafe { PowerSetActiveScheme(None, Some(&scheme)) }
    } else {
        write_err
    };

    if active_err != ERROR_SUCCESS {
        let val_str = target_val.to_string();
        let set_res = run_powercfg(&[
            "/setacvalueindex",
            "SCHEME_CURRENT",
            "SUB_PROCESSOR",
            "CPMINCORES",
            &val_str,
        ]);
        let act_res = run_powercfg(&["/setactive", "SCHEME_CURRENT"]);
        if !matches!(set_res, Some((0, _))) || !matches!(act_res, Some((0, _))) {
            return active_err.ok().map(|_| core_parking_status());
        }
    }

    Ok(core_parking_status())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_power_plans_returns_non_empty_with_one_active() {
        let plans = list_power_plans();
        assert!(!plans.is_empty(), "Windows should report at least one power plan");
        assert!(plans.iter().all(|p| !p.name.is_empty()));
        assert!(plans.iter().any(|p| p.active));
    }

    #[test]
    fn list_startup_apps_runs_cleanly_and_parses_approval_bytes() {
        let apps = list_startup_apps();
        assert!(apps.iter().all(|a| !a.name.is_empty()));
        assert!(is_startup_approved(None));
        assert!(is_startup_approved(Some(&[])));
        assert!(is_startup_approved(Some(&[0x02, 0, 0, 0])));
        assert!(!is_startup_approved(Some(&[0x03, 0, 0, 0])));
        assert!(!is_startup_approved(Some(&[0x01])));
    }

    #[test]
    fn tune_state_saves_and_loads_without_utf8_bom() {
        let dir = std::env::temp_dir().join(format!("vespera-tune-test-{}", std::process::id()));
        let path = dir.join("system-tune.json");
        let state = TuneState {
            eco_enabled: true,
            eco_apps: vec!["discord.exe".into()],
            islc_enabled: true,
            islc_threshold_gb: 2.5,
            islc_poll_secs: 45,
            prior_core_parking: Some(("381b4222-f694-41f0-9685-ff5bb260df2e".into(), 5)),
        };

        save_tune_state_to(&path, &state).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert!(!bytes.starts_with(&[0xEF, 0xBB, 0xBF]), "must not write UTF-8 BOM");
        assert_eq!(load_tune_state_from(&path), state);

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn eco_qos_refuses_protected_processes_and_roundtrips_child_process() {
        assert!(apply_eco_qos("explorer.exe", true).is_err());
        assert!(apply_eco_qos(r"C:\Windows\System32\csrss.exe", true).is_err());
        assert!(apply_eco_qos("Vespera.Engine.exe", true).is_err());

        let mut child = Command::new(crate::util::system("ping.exe"))
            .args(["-n", "30", "127.0.0.1"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW.0)
            .spawn()
            .unwrap();

        let applied = apply_eco_qos("ping.exe", true).unwrap();
        assert!(applied >= 1);
        let apps = list_throttleable_apps();
        assert!(
            apps.iter()
                .any(|a| a.exe.eq_ignore_ascii_case("ping.exe") && a.eco_active),
            "ping.exe should appear with eco_active == true"
        );

        let restored = apply_eco_qos("ping.exe", false).unwrap();
        assert!(restored >= 1);

        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn core_parking_status_and_powercfg_parser_work_cleanly() {
        let sample = "\
Power Scheme GUID: 381b4222-f694-41f0-9685-ff5bb260df2e  (Balanced)
  Subgroup GUID: 54533251-82be-4824-96c1-47b60b740d00  (Processor power management)
    Power Setting GUID: 0cc5b647-c1df-4637-891a-dec35c318583  (Processor performance core parking min cores)
      Current AC Power Setting Index: 0x00000005
      Current DC Power Setting Index: 0x00000005
";
        assert_eq!(parse_powercfg_ac_index(sample), Some(5));
        assert_eq!(parse_powercfg_ac_index("Current AC Power Setting Index: 0x00000064"), Some(100));

        let status = core_parking_status();
        if status.supported {
            assert_eq!(status.unparked, status.min_cores_pct >= 100);
        }
    }
}
