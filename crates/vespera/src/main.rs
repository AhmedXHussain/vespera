#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use litewall_core::config::{Command as EngineCommand, Config as EngineConfig};
use litewall_core::settings::PlaybackSettings;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};

#[derive(Debug, PartialEq, Eq)]
enum Mode {
    Unified(Vec<String>),
    Files(Vec<String>),
    OpenSettings,
    MediaCli(Vec<String>),
    Engine { args: Vec<String>, console: bool },
    Restore,
    Quit,
    Uninstall,
    Cache30fps(String),
    ShellCli(Vec<String>),
}

fn classify_mode(exe: &str, args: &[String]) -> Mode {
    // Backward compatibility with older installers/scripts passing `--shell --quit`.
    let args: &[String] = if args.first().map(String::as_str) == Some("--shell") {
        &args[1..]
    } else {
        args
    };
    let first = args.first().map_or("", String::as_str);
    match first {
        "" | "--autostart" | "--background" | "--try" => {
            if args
                .iter()
                .all(|a| matches!(a.as_str(), "--autostart" | "--background" | "--try"))
            {
                Mode::Unified(args.to_vec())
            } else {
                Mode::Engine {
                    args: args.to_vec(),
                    console: false,
                }
            }
        }
        "--files" => {
            let mut forwarded = vec![exe.to_string()];
            forwarded.extend(args.iter().skip(1).cloned());
            Mode::Files(forwarded)
        }
        "--reveal" | "--duplicates" => {
            let mut forwarded = vec![exe.to_string()];
            forwarded.extend(args.iter().cloned());
            Mode::Files(forwarded)
        }
        "--studio" | "--settings" => Mode::OpenSettings,
        "--optimize" | "--analyze" | "--preview" => {
            let mut forwarded = vec![exe.to_string()];
            forwarded.extend(args.iter().cloned());
            Mode::MediaCli(forwarded)
        }
        "--uninstall" => Mode::Uninstall,
        "--engine" => Mode::Engine {
            args: args.iter().skip(1).cloned().collect(),
            console: args.iter().skip(1).any(|a| {
                matches!(
                    a.as_str(),
                    "--status" | "--diagnostics" | "--query-startup" | "--help"
                )
            }),
        },
        "--status" | "--diagnostics" | "--query-startup" => Mode::Engine {
            args: args.to_vec(),
            console: true,
        },
        "--start"
        | "--pause"
        | "--resume"
        | "--stop"
        | "--fix-fit"
        | "--set-video"
        | "--set-image"
        | "--set-gif"
        | "--set-web"
        | "--fit"
        | "--monitor-mode"
        | "--register-startup"
        | "--unregister-startup"
        | "--screensaver"
        | "/s"
        | "--tap-inject"
        | "--tap-inject-winui"
        | "--taskbar-restore"
        | "--start-menu-restore"
        | "--shell-panels-restore"
        | "--explorer-restore"
        | "--taskbar-hud-restore"
        | "--widgets-restore" => Mode::Engine {
            args: args.to_vec(),
            console: false,
        },
        "--restore" => Mode::Restore,
        "--quit" => Mode::Quit,
        "--cache-30fps" => Mode::Cache30fps(args.get(1).cloned().unwrap_or_default()),
        _ => Mode::ShellCli(args.to_vec()),
    }
}

fn attach_parent_console() {
    let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}

fn engine_bridge(verb: &str, payload: Option<&str>) -> Result<String, String> {
    if verb == "cache-30fps" {
        let video = payload.unwrap_or("").trim();
        if video.is_empty() {
            return Err("No active video wallpaper".into());
        }
        let dir = litewall_win::paths::data_directory().map_err(|e| e.to_string())?;
        let dest = litewall_runtime::cached_30fps_path_for(&dir, video)
            .ok_or_else(|| "Video file not found".to_string())?;
        let res = litewall_ui::media_jobs::cache_video_30fps(Path::new(video), &dest)
            .map_err(|e| e.to_string())?;
        if res.bool_field("skipped") == Some(true) {
            return Ok("Source is already 30 FPS or lower".into());
        }
        // Only reload the engine if it is currently active (never unpause a paused wallpaper).
        if let Ok(status_raw) = send_ipc_verb("status", None) {
            if let Ok(status) = litewall_core::Json::parse(&status_raw) {
                let is_active = status
                    .get("configuration")
                    .and_then(|c| c.bool_field("active"))
                    .unwrap_or(false);
                let is_paused = status
                    .num_field("gates")
                    .is_some_and(|g| (g as u64 & 1) != 0);
                if is_active && !is_paused {
                    let _ = send_ipc_verb("start", None);
                }
            }
        }
        return Ok("30 FPS NVDEC cache ready".into());
    }
    if verb == "set-wallpaper" {
        let raw = payload.unwrap_or("").trim();
        if raw.is_empty() {
            return Err("No file chosen".into());
        }
        let low = raw.to_ascii_lowercase();
        let identity = litewall_win::ipc::local_identity().map_err(|e| e.to_string())?;
        let dir = litewall_win::paths::data_directory().map_err(|e| e.to_string())?;
        let mut cmd = EngineCommand::default();
        if let Ok(existing_json) =
            litewall_win::fileio::read_json(&dir.join("config.json"), litewall_win::fileio::MESSAGE_LIMIT)
        {
            if let Ok(existing) = EngineConfig::parse(&existing_json) {
                cmd.fit = existing.fit;
                cmd.rotation = existing.rotation;
                cmd.monitor_mode = existing.monitor_mode;
                cmd.settings = existing.settings;
            }
        }
        cmd.path = raw.to_string();
        if low.ends_with(".mp4")
            || low.ends_with(".mkv")
            || low.ends_with(".webm")
            || low.ends_with(".mov")
        {
            let poster_dir = dir.join("posters");
            let _ = std::fs::create_dir_all(&poster_dir);
            let mut h = 0xcbf2_9ce4_8422_2325u64;
            for b in raw.to_lowercase().bytes() {
                h = (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
            }
            let poster = poster_dir.join(format!("picker-{h:016x}.png"));
            litewall_ui::media_jobs::make_preview(Path::new(raw), &poster)
                .map_err(|e| e.to_string())?;
            cmd.verb = "set-video".into();
            cmd.poster = poster.to_string_lossy().to_string();
        } else if low.ends_with(".gif") {
            cmd.verb = "set-gif".into();
        } else {
            cmd.verb = "set-image".into();
        }
        let resp = litewall_win::ipc::send_command(&identity, &cmd).map_err(|e| e.to_string())?;
        if resp.bool_field("ok") == Some(false) {
            return Err(resp.str_field("error").unwrap_or("Engine rejected wallpaper").into());
        }
        return Ok(resp.dump());
    }
    send_ipc_verb(verb, payload)
}

fn send_ipc_verb(verb: &str, payload: Option<&str>) -> Result<String, String> {
    let identity = litewall_win::ipc::local_identity().map_err(|e| e.to_string())?;
    let mut cmd = EngineCommand {
        verb: verb.to_string(),
        ..Default::default()
    };
    match verb {
        "fit" => {
            if let Some(fit) = payload {
                cmd.fit = fit.to_string();
            }
        }
        "settings" => {
            if let Some(raw) = payload {
                let json = litewall_core::Json::parse(raw)?;
                cmd.settings = PlaybackSettings::parse(&json).map_err(|e| e.to_string())?;
            }
        }
        "widgets-config" | "radial-config" | "accent-override" => {
            if let Some(raw) = payload {
                cmd.payload = litewall_core::Json::parse(raw)?;
            }
        }
        _ => {}
    }
    let resp = litewall_win::ipc::send_command(&identity, &cmd).map_err(|e| e.to_string())?;
    if resp.bool_field("ok") == Some(false) {
        return Err(resp.str_field("error").unwrap_or("Engine command failed").into());
    }
    Ok(resp.dump())
}

fn run_unified(args: Vec<String>) {
    smooth_shell::set_engine_bridge(engine_bridge);
    let stop_flag = Arc::new(AtomicBool::new(false));
    let supervisor_slot: Arc<Mutex<Option<std::thread::JoinHandle<()>>>> =
        Arc::new(Mutex::new(None));

    let stop_for_start = stop_flag.clone();
    let slot_for_start = supervisor_slot.clone();
    let stop_for_exit = stop_flag;
    let slot_for_exit = supervisor_slot;

    smooth_shell::run_unified_shell(
        args,
        move || {
            let handle = std::thread::Builder::new()
                .name("vespera-engine-supervisor".into())
                .spawn(move || {
                    let mut recent_restarts = 0u32;
                    let mut window_start = Instant::now();
                    while !stop_for_start.load(Ordering::Acquire) {
                        let engine_thread = std::thread::Builder::new()
                            .name("vespera-engine".into())
                            .spawn(litewall_runtime::run_embedded_engine);
                        match engine_thread {
                            Ok(h) => {
                                let _ = h.join();
                            }
                            Err(_) => break,
                        }
                        if stop_for_start.load(Ordering::Acquire) {
                            break;
                        }
                        if window_start.elapsed() >= Duration::from_secs(300) {
                            window_start = Instant::now();
                            recent_restarts = 0;
                        }
                        recent_restarts = recent_restarts.saturating_add(1);
                        if recent_restarts > 4 {
                            // Avoid spin-looping on a hard driver/environment fault; Shell bar stays alive.
                            break;
                        }
                        let backoff_secs = match recent_restarts {
                            1 => 2,
                            2 => 5,
                            _ => 15,
                        };
                        let deadline = Instant::now() + Duration::from_secs(backoff_secs);
                        while Instant::now() < deadline && !stop_for_start.load(Ordering::Acquire) {
                            std::thread::sleep(Duration::from_millis(100));
                        }
                    }
                })
                .ok();
            if let Ok(mut guard) = slot_for_start.lock() {
                *guard = handle;
            }
        },
        move || {
            stop_for_exit.store(true, Ordering::Release);
            litewall_runtime::request_embedded_shutdown();
            let handle = slot_for_exit.lock().ok().and_then(|mut g| g.take());
            if let Some(h) = handle {
                let start = Instant::now();
                while !h.is_finished() && start.elapsed() < Duration::from_millis(6000) {
                    std::thread::sleep(Duration::from_millis(25));
                }
                if h.is_finished() {
                    let _ = h.join();
                }
            }
        },
    );
}

fn main() -> std::process::ExitCode {
    let raw: Vec<String> = std::env::args_os()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
    let exe = raw.first().cloned().unwrap_or_else(|| "Vespera.exe".into());
    let args = if raw.len() > 1 { &raw[1..] } else { &[] };

    match classify_mode(&exe, args) {
        Mode::Unified(shell_args) => {
            run_unified(shell_args);
            std::process::ExitCode::SUCCESS
        }
        Mode::Files(files_args) => {
            let code = vespera_files::run_files(files_args);
            std::process::ExitCode::from(code as u8)
        }
        Mode::OpenSettings => {
            if !smooth_shell::open_settings(true) {
                run_unified(vec![]);
            }
            std::process::ExitCode::SUCCESS
        }
        Mode::MediaCli(media_args) => {
            let code = litewall_ui::run_media_cli(media_args);
            std::process::ExitCode::from(code as u8)
        }
        Mode::Engine { args, console } => {
            if console {
                attach_parent_console();
            }
            let code = litewall_runtime::run_engine(args);
            std::process::ExitCode::from(code as u8)
        }
        Mode::Restore => {
            attach_parent_console();
            smooth_shell::restore_taskbar();
            let code = litewall_runtime::run_engine(vec!["--restore".into()]);
            std::process::ExitCode::from(code as u8)
        }
        Mode::Quit => {
            if !smooth_shell::quit_running() {
                let _ = send_ipc_verb("stop", None);
            }
            std::process::ExitCode::SUCCESS
        }
        Mode::Uninstall => {
            attach_parent_console();
            smooth_shell::restore_taskbar();
            let _ = litewall_runtime::run_engine(vec!["--restore".into()]);
            smooth_shell::run_shell_cli(vec!["--uninstall".into()]);
            std::process::ExitCode::SUCCESS
        }
        Mode::Cache30fps(video) => {
            attach_parent_console();
            if video.trim().is_empty() {
                eprintln!("Usage: Vespera.exe --cache-30fps <video_path>");
                return std::process::ExitCode::from(2);
            }
            match engine_bridge("cache-30fps", Some(&video)) {
                Ok(msg) => {
                    let mut obj = litewall_core::Json::object();
                    obj.set("ok", true).set("message", msg);
                    println!("{}", obj.dump());
                    std::process::ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("Vespera: {err}");
                    std::process::ExitCode::from(1)
                }
            }
        }
        Mode::ShellCli(shell_args) => {
            smooth_shell::run_shell_cli(shell_args);
            std::process::ExitCode::SUCCESS
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{classify_mode, Mode};

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_string()).collect()
    }

    #[test]
    fn cli_router_dispatches_all_unified_modes() {
        assert_eq!(classify_mode("Vespera.exe", &s(&[])), Mode::Unified(vec![]));
        assert_eq!(
            classify_mode("Vespera.exe", &s(&["--autostart"])),
            Mode::Unified(s(&["--autostart"]))
        );
        assert_eq!(
            classify_mode("Vespera.exe", &s(&["--files", r"D:\Downloads"])),
            Mode::Files(s(&["Vespera.exe", r"D:\Downloads"]))
        );
        assert_eq!(
            classify_mode("Vespera.exe", &s(&["--files"])),
            Mode::Files(s(&["Vespera.exe"]))
        );
        assert_eq!(
            classify_mode("Vespera.exe", &s(&["--studio"])),
            Mode::OpenSettings
        );
        assert_eq!(
            classify_mode("Vespera.exe", &s(&["--settings"])),
            Mode::OpenSettings
        );
        assert_eq!(
            classify_mode("Vespera.exe", &s(&["--analyze", "a.mp4", "b", "c"])),
            Mode::MediaCli(s(&["Vespera.exe", "--analyze", "a.mp4", "b", "c"]))
        );
        assert_eq!(
            classify_mode("Vespera.exe", &s(&["--status"])),
            Mode::Engine {
                args: s(&["--status"]),
                console: true
            }
        );
        assert_eq!(
            classify_mode("Vespera.exe", &s(&["--pause"])),
            Mode::Engine {
                args: s(&["--pause"]),
                console: false
            }
        );
        assert_eq!(classify_mode("Vespera.exe", &s(&["--restore"])), Mode::Restore);
        assert_eq!(classify_mode("Vespera.exe", &s(&["--quit"])), Mode::Quit);
        assert_eq!(
            classify_mode("Vespera.exe", &s(&["--cache-30fps", r"D:\v.mp4"])),
            Mode::Cache30fps(r"D:\v.mp4".into())
        );
        assert_eq!(
            classify_mode("Vespera.exe", &s(&["--watch", "1234"])),
            Mode::ShellCli(s(&["--watch", "1234"]))
        );
    }
}
