//! Platform-independent product logic shared by the runtime, the control app
//! and the regression suites. No Windows API is used here.

pub mod adapter_domains;
pub mod adaptive;
pub mod admission;
pub mod blocker;
pub mod build;
pub mod config;
pub mod coverage;
pub mod cursor;
pub mod error;
pub mod explorer;
pub mod gpu_guard;
pub mod host;
pub mod ipc;
pub mod json;
pub mod library_logic;
pub mod lock_screen;
pub mod optimizer;
pub mod output_policy;
pub mod output_selection;
pub mod output_topology;
pub mod playlist;
pub mod policy;
pub mod poster;
pub mod presenters;
pub mod producer;
pub mod radial;
pub mod resource_gate;
pub mod restore_journal;
pub mod session_gate;
pub mod settings;
pub mod setup;
pub mod sha256;
pub mod shell_panels;
pub mod speed;
pub mod start_menu;
pub mod startup_mapping;
pub mod startup_trace;
pub mod status;
pub mod taskbar;
pub mod taskbar_hud;
pub mod time;
pub mod top_bar;
pub mod trace;
pub mod traits;
pub mod updates;
pub mod web_wallpaper;
pub mod widgets;

pub use config::{Command, Config, OutputAssignment};
pub use error::Error;
pub use json::Json;
pub use result::Result;

pub const VESPERA_PRODUCT_NAME: &str = "Vespera";
pub const VESPERA_APP_ID: &str = "Vespera";
pub const VESPERA_DATA_DIR_NAME: &str = "Vespera";
pub const VESPERA_LEGACY_DATA_DIR_NAME: &str = "LiteWallpaper";
pub const VESPERA_UI_EXE: &str = "Vespera.exe";
pub const VESPERA_ENGINE_EXE: &str = "Vespera.Engine.exe";
pub const VESPERA_SHELL_EXE: &str = "Vespera.Shell.exe";
pub const VESPERA_FILES_EXE: &str = "Vespera.Files.exe";
pub const VESPERA_TASKBAR_TAP_DLL: &str = "Vespera.TaskbarTap.dll";
pub const VESPERA_LOCK_TAP_DLL: &str = "Vespera.LockTap.dll";
pub const VESPERA_LOCK_SVC_EXE: &str = "Vespera.LockSvc.exe";
pub const VESPERA_CURSORS_PAK: &str = "Vespera.Cursors.pak";
pub const VESPERA_LOCK_SVC_NAME: &str = "VesperaLockSvc";
pub const VESPERA_TAP_VERSION: u32 = 48;
pub const VESPERA_STARTUP_TASK_NAME: &str = "Vespera Startup";
pub const VESPERA_STARTUP_TASK_SOURCE: &str = "Vespera/Startup/v1";
pub const VESPERA_IPC_PREFIX: &str = "VesperaEngine";
pub const VESPERA_STUDIO_CLASS: &str = "VesperaStudioWindow";
pub const VESPERA_STUDIO_MUTEX: &str = "Local\\VesperaStudioSingleInstance";
pub const VESPERA_HOST_CLASS: &str = "VesperaWallpaperHost";
pub const VESPERA_USER_AGENT: &str = "Vespera/1.0";

mod result {
    pub type Result<T> = std::result::Result<T, crate::Error>;
}

/// Monotonic microseconds used by admission, coverage and media deadlines.
pub fn now_us() -> i64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    let epoch = EPOCH.get_or_init(Instant::now);
    epoch.elapsed().as_micros() as i64
}

#[cfg(test)]
mod default_config_tests {
    use crate::explorer::ExplorerSettings;
    use crate::shell_panels::ShellPanelsSettings;
    use crate::start_menu::StartMenuSettings;
    use crate::taskbar::TaskbarSettings;
    use crate::taskbar_hud::TaskbarHudSettings;
    use crate::top_bar::TopBarSettings;

    #[test]
    fn production_defaults_match_locked_user_configuration() {
        let tb = TaskbarSettings::default();
        assert!(tb.enabled);
        assert_eq!(tb.style, "tiles");
        assert_eq!(tb.opacity, 0);
        assert!(tb.hide_border);
        assert!(!tb.floating);
        assert_eq!(tb.margin_x, 14);
        assert_eq!(tb.margin_y, 4);
        assert_eq!(tb.corner_radius, 0);
        assert_eq!(tb.maximized_style, "same");
        assert!(tb.all_monitors);
        assert!(tb.win11_xaml_tap);
        assert_eq!(tb.rim_intensity, 100);
        assert!(tb.adaptive_frost);
        assert!(tb.compact_height);

        let sm = StartMenuSettings::default();
        assert!(sm.enabled);
        assert_eq!(sm.style, "clear");
        assert_eq!(sm.opacity, 0);
        assert_eq!(sm.corner_radius, 28);
        assert_eq!(sm.size, "compact");
        assert!(sm.hide_recommended);
        assert!(sm.hide_all_apps);
        assert!(!sm.hide_search);
        assert!(!sm.hide_footer);
        assert!(sm.win11_xaml_tap);
        assert_eq!(sm.float_gap, 0);

        let sp = ShellPanelsSettings::default();
        assert!(sp.enabled);
        assert_eq!(sp.style, "glass");
        assert_eq!(sp.control_center_style, "match");
        assert_eq!(sp.opacity, 100);
        assert_eq!(sp.blur_amount, 40);
        assert_eq!(sp.corner_radius, 28);
        assert_eq!(sp.tile_shape, "pill");
        assert!(sp.style_notifications && sp.style_control_center && sp.style_toasts);
        assert!(sp.hide_focus_section && sp.hide_scrollbars && sp.hide_pipspager);
        assert!(sp.win11_xaml_tap);

        let ex = ExplorerSettings::default();
        assert!(ex.enabled);
        assert_eq!(ex.style, "clear");
        assert_eq!(ex.blur_amount, 16);
        assert_eq!(ex.opacity, 14);
        assert_eq!(ex.corner_radius, 20);
        assert_eq!(ex.drive_shape, "segmented");
        assert_eq!(ex.icon_style, "pill");
        assert!(ex.clean_scrollbars && ex.hide_command_dividers && ex.compact_tabs);
        assert!(ex.win11_xaml_tap);

        let island = TopBarSettings::default();
        assert!(island.enabled);
        assert_eq!(island.mode, "split");
        assert_eq!(island.surface, "obsidian");
        assert_eq!(island.opacity, 78);
        assert_eq!(island.height_px, 29);
        assert_eq!(island.mascot, "cat");
        assert!(island.reactive_eyes);
        assert_eq!(island.glow_theme, "violet");
        assert!(island.clock_24h);
        assert_eq!(island.position, "top-center");
        assert_eq!(island.trigger_mode, "hover");
        assert_eq!(island.hover_delay_ms, 180);
        assert_eq!(island.scale_pct, 100);
        assert!(
            island.show_media
                && island.media_only_when_playing
                && island.show_brightness
                && island.show_volume
                && island.show_clock
                && island.show_battery
                && island.show_notifications
                && island.show_quick_actions
                && island.show_shelf
                && island.show_focus
        );

        let hud = TaskbarHudSettings::default();
        assert!(hud.enabled);
        assert!(hud.show_cpu && hud.show_ram && hud.show_gpu && hud.show_net);
        assert!(!hud.show_ssd);
        assert_eq!(hud.refresh_ms, 1000);
        assert_eq!(hud.style_preset, "minimal");
        assert_eq!(hud.accent_theme, "mono");
    }
}
