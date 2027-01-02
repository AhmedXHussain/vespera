//! Unified Wallpaper, Desktop Widgets, and Radial Hub state & controls
//! embedded directly inside Vespera Shell Settings.
use serde_json::Value;
use smooth_platform::util;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub type EngineBridge = fn(&str, Option<&str>) -> std::result::Result<String, String>;

static ENGINE_BRIDGE: OnceLock<EngineBridge> = OnceLock::new();

pub fn set_engine_bridge(f: EngineBridge) {
    let _ = ENGINE_BRIDGE.set(f);
}

pub const RADIAL_SIZE_MIN_PCT: u16 = 60;
pub const RADIAL_SIZE_MAX_PCT: u16 = 160;

pub const RADIAL_HUB_STYLES: &[(&str, &str)] = &[
    ("chrono_bezel", "Chrono Bezel"),
    ("liquid_crest", "Liquid Crest"),
    ("axis_crossbar", "Axis Crossbar"),
    ("origami_fan", "Origami Fan"),
    ("constellation", "Constellation"),
    ("vernier_scale", "Vernier Scale"),
    ("iris_shutter", "Iris Shutter"),
    ("monolith_slab", "Monolith Slab"),
    ("orbital_halo", "Orbital Halo"),
    ("ribbon_fader", "Ribbon Fader"),
];

pub fn radial_style_label(key: &str) -> &'static str {
    RADIAL_HUB_STYLES
        .iter()
        .find(|(k, _)| *k == key)
        .map_or("Chrono Bezel", |(_, label)| *label)
}

fn valid_radial_style(key: &str) -> String {
    if RADIAL_HUB_STYLES.iter().any(|(k, _)| *k == key) {
        key.to_string()
    } else {
        "chrono_bezel".into()
    }
}

pub const APP_OPEN_STYLES: &[(&str, &str)] = &[
    ("off", "Off"),
    ("camera_shutter", "Iris Aperture"),
    ("silk_shoji", "Shoji Parting"),
    ("drafting_blueprint", "Drafting Trace"),
    ("horizon_slit", "Horizon Unfold"),
    ("venetian_louvers", "Kinetic Louvers"),
    ("diagonal_katana", "Katana Cleave"),
    ("chrono_sweep", "Chronograph Sweep"),
    ("prism_origami", "Origami Unfold"),
    ("telemetry_scan", "Telemetry Lidar"),
    ("monolith_curtain", "Split-Flap Drop"),
];

pub fn app_open_style_label(key: &str) -> &'static str {
    APP_OPEN_STYLES
        .iter()
        .find(|(k, _)| *k == key)
        .map_or("Iris Aperture", |(_, label)| *label)
}

fn valid_app_open_style(key: &str) -> String {
    if APP_OPEN_STYLES.iter().any(|(k, _)| *k == key) {
        key.to_string()
    } else {
        "camera_shutter".into()
    }
}

fn valid_radial_launch_mode(key: &str) -> String {
    match key {
        "hover-instant" | "hover-dwell" | "click" => key.to_string(),
        _ => "hover-instant".into(),
    }
}

fn valid_radial_edge(key: &str) -> String {
    match key {
        "right" | "left" | "bottom-right" | "top-right" => key.to_string(),
        _ => "right".into(),
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DesktopPanel {
    pub state: String,
    pub active: bool,
    pub paused: bool,
    pub path: String,
    pub fit: String,
    pub fps_cap: u32,
    pub sharpness: i32,
    pub decode_mode: String,
    pub muted: bool,
    pub has_30fps_cache: bool,
    pub widgets_enabled: bool,
    pub widgets_locked: bool,
    pub widgets_count: usize,
    pub radial_enabled: bool,
    pub radial_hide_fs: bool,
    pub radial_hide_overlap: bool,
    pub radial_launch_mode: String,
    pub radial_edge: String,
    pub radial_style: String,
    pub radial_size_pct: u16,
    pub app_open_style: String,
    pub note: String,
}

const GATE_PAUSED: u64 = 1;

impl DesktopPanel {
    pub fn load() -> Self {
        Self::load_from(&util::data_dir())
    }

    pub fn load_from(dir: &Path) -> Self {
        let mut out = Self {
            fit: "fill".into(),
            fps_cap: 30,
            decode_mode: "auto".into(),
            muted: true,
            radial_hide_fs: true,
            radial_hide_overlap: true,
            radial_launch_mode: "hover-instant".into(),
            radial_edge: "right".into(),
            radial_style: "chrono_bezel".into(),
            radial_size_pct: 100,
            app_open_style: "camera_shutter".into(),
            ..Default::default()
        };
        if let Some(cfg) = read_json(&dir.join("config.json")) {
            out.active = cfg.get("active").and_then(Value::as_bool).unwrap_or(false);
            if let Some(p) = cfg.get("path").and_then(Value::as_str) {
                out.path = p.to_string();
            }
            if let Some(f) = cfg.get("fit").and_then(Value::as_str) {
                out.fit = f.to_string();
            }
            if let Some(fps) = cfg.pointer("/settings/fps_cap").and_then(Value::as_u64) {
                out.fps_cap = fps as u32;
            }
            if let Some(sharp) = cfg.pointer("/settings/visual/sharpness").and_then(Value::as_i64) {
                out.sharpness = sharp as i32;
            }
            if let Some(dm) = cfg.pointer("/settings/behavior/decode_mode").and_then(Value::as_str) {
                if dm == "cpu" || dm == "auto" {
                    out.decode_mode = dm.to_string();
                }
            }
            if let Some(ao) = cfg.pointer("/settings/behavior/app_open_style").and_then(Value::as_str) {
                out.app_open_style = valid_app_open_style(ao);
            }
            if let Some(m) = cfg.pointer("/settings/audio/muted").and_then(Value::as_bool) {
                out.muted = m;
            }
            if !out.active {
                out.state = "stopped".into();
            }
        }
        if let Some(st) = read_json(&dir.join("last-status.json")) {
            out.apply_status_value(&st, dir);
        }
        if !out.path.is_empty() {
            out.has_30fps_cache = cached_30fps_path(dir, &out.path)
                .is_some_and(|p| p.is_file() && std::fs::metadata(&p).is_ok_and(|m| m.len() > 1024));
        }
        if let Some(w) = read_json(&dir.join("widgets.json")) {
            out.widgets_enabled = w.get("enabled").and_then(Value::as_bool).unwrap_or(false);
            out.widgets_locked = w.get("global_locked").and_then(Value::as_bool).unwrap_or(false);
            out.widgets_count = w
                .get("widgets")
                .and_then(Value::as_array)
                .map_or(0, |a| a.iter().filter(|item| item.get("enabled").and_then(Value::as_bool).unwrap_or(true)).count());
        }
        if let Some(r) = read_json(&dir.join("radial-wheel.json")) {
            out.radial_enabled = r.get("enabled").and_then(Value::as_bool).unwrap_or(false);
            out.radial_hide_fs = r.get("hide_in_fullscreen").and_then(Value::as_bool).unwrap_or(true);
            out.radial_hide_overlap = r.get("hide_on_overlap").and_then(Value::as_bool).unwrap_or(true);
            out.radial_launch_mode = r
                .get("launch_mode")
                .and_then(Value::as_str)
                .map_or_else(|| "hover-instant".into(), valid_radial_launch_mode);
            out.radial_edge = r
                .get("floating_edge")
                .and_then(Value::as_str)
                .map_or_else(|| "right".into(), valid_radial_edge);
            out.radial_style = r
                .get("hub_style")
                .and_then(Value::as_str)
                .map_or_else(|| "chrono_bezel".into(), valid_radial_style);
            out.radial_size_pct = r
                .get("hub_size_pct")
                .and_then(Value::as_u64)
                .map_or(100, |n| (n as u16).clamp(RADIAL_SIZE_MIN_PCT, RADIAL_SIZE_MAX_PCT));
        }
        out
    }

    pub fn apply_live_status(&mut self, raw_json: &str) {
        if let Ok(v) = serde_json::from_str::<Value>(raw_json) {
            self.apply_status_value(&v, &util::data_dir());
        }
    }

    fn apply_status_value(&mut self, st: &Value, dir: &Path) {
        if let Some(s) = st.get("state").and_then(Value::as_str) {
            self.state = s.to_string();
        }
        if let Some(gates) = st.get("gates").and_then(Value::as_u64) {
            self.paused = (gates & GATE_PAUSED) != 0;
        }
        if let Some(cfg) = st.get("configuration") {
            if let Some(a) = cfg.get("active").and_then(Value::as_bool) {
                self.active = a;
            }
            if let Some(p) = cfg.get("path").and_then(Value::as_str) {
                if !p.is_empty() {
                    self.path = p.to_string();
                }
            }
            if let Some(f) = cfg.get("fit").and_then(Value::as_str) {
                if !f.is_empty() {
                    self.fit = f.to_string();
                }
            }
        }
        if let Some(fps) = st.get("fps_cap").and_then(Value::as_u64) {
            self.fps_cap = fps as u32;
        }
        if let Some(m) = st.get("audio_muted").and_then(Value::as_bool) {
            self.muted = m;
        }
        if let Some(hs) = st.pointer("/radial/hub_style").and_then(Value::as_str) {
            self.radial_style = valid_radial_style(hs);
        }
        if let Some(sz) = st.pointer("/radial/hub_size_pct").and_then(Value::as_u64) {
            self.radial_size_pct = (sz as u16).clamp(RADIAL_SIZE_MIN_PCT, RADIAL_SIZE_MAX_PCT);
        }
        if let Some(lm) = st.pointer("/radial/launch_mode").and_then(Value::as_str) {
            self.radial_launch_mode = valid_radial_launch_mode(lm);
        }
        if let Some(fe) = st.pointer("/radial/floating_edge").and_then(Value::as_str) {
            self.radial_edge = valid_radial_edge(fe);
        }
        if let Some(ho) = st.pointer("/radial/hide_on_overlap").and_then(Value::as_bool) {
            self.radial_hide_overlap = ho;
        }
        if let Some(ao) = st.get("app_open_style").and_then(Value::as_str) {
            self.app_open_style = valid_app_open_style(ao);
        }
        if !self.path.is_empty() {
            self.has_30fps_cache = cached_30fps_path(dir, &self.path)
                .is_some_and(|p| p.is_file() && std::fs::metadata(&p).is_ok_and(|m| m.len() > 1024));
        }
    }

    pub fn file_name(&self) -> &str {
        if self.path.is_empty() {
            "None"
        } else {
            Path::new(&self.path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&self.path)
        }
    }

    pub fn is_paused(&self) -> bool {
        self.paused
            || !self.active
            || matches!(
                self.state.as_str(),
                "paused" | "stopped" | "not-running" | "desktop-tools"
            )
    }

    pub fn is_video(&self) -> bool {
        let low = self.path.to_ascii_lowercase();
        low.ends_with(".mp4") || low.ends_with(".mkv") || low.ends_with(".webm") || low.ends_with(".mov")
    }
}

fn cached_30fps_path(dir: &Path, video_path: &str) -> Option<PathBuf> {
    let meta = std::fs::metadata(video_path).ok()?;
    let size = meta.len();
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0u64, |d| d.as_secs());
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for b in video_path.to_lowercase().bytes() {
        hash = (hash ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
    }
    for b in size.to_le_bytes().into_iter().chain(mtime.to_le_bytes()) {
        hash = (hash ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
    }
    Some(dir.join("cache").join(format!("{hash:016x}_30fps.mp4")))
}

fn read_json(path: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

static DESKTOP_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn write_json_atomic(path: &Path, value: &Value) -> std::result::Result<(), String> {
    let _guard = DESKTOP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let bytes = serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?;
    let seq = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let tmp = path.with_file_name(format!(
        "{}.{}.{}.tmp",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("cfg"),
        std::process::id(),
        seq
    ));
    std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })
}

pub fn send_engine(verb: &str, payload: Option<&str>) -> std::result::Result<String, String> {
    if let Some(bridge) = ENGINE_BRIDGE.get() {
        return bridge(verb, payload);
    }
    Err("Engine bridge unavailable".into())
}

pub fn refresh_live() -> DesktopPanel {
    let mut panel = DesktopPanel::load();
    if let Ok(resp) = send_engine("status", None) {
        panel.apply_live_status(&resp);
    }
    panel
}

fn finish_panel(res: std::result::Result<String, String>, ok_note: impl FnOnce(&str) -> String) -> DesktopPanel {
    let mut panel = DesktopPanel::load();
    match res {
        Ok(resp) => {
            panel.apply_live_status(&resp);
            panel.note = ok_note(&resp);
        }
        Err(e) => {
            panel.note = e;
        }
    }
    panel
}

fn read_or_default_object(path: &Path) -> Value {
    read_json(path).filter(Value::is_object).unwrap_or_else(|| serde_json::json!({ "schema": 1 }))
}

fn ensure_settings_obj(v: &mut Value) -> &mut serde_json::Map<String, Value> {
    if !v.is_object() {
        *v = serde_json::json!({});
    }
    let root = v.as_object_mut().expect("object");
    let entry = root
        .entry("settings".to_string())
        .or_insert_with(|| serde_json::json!({}));
    if !entry.is_object() {
        *entry = serde_json::json!({});
    }
    entry.as_object_mut().expect("settings object")
}

pub fn toggle_pause(paused: bool, active: bool, path: &str) -> DesktopPanel {
    if !active {
        if path.is_empty() {
            let mut panel = DesktopPanel::load();
            panel.note = "Choose a wallpaper first".into();
            return panel;
        }
        let file = util::data_dir().join("config.json");
        if let Some(mut v) = read_json(&file) {
            if let Some(obj) = v.as_object_mut() {
                obj.insert("active".into(), Value::Bool(true));
            }
            let _ = write_json_atomic(&file, &v);
        }
        return finish_panel(send_engine("start", None), |_| "Wallpaper started".into());
    }
    let verb = if paused { "resume" } else { "pause" };
    finish_panel(send_engine(verb, None), |_| {
        if paused {
            "Wallpaper resumed".into()
        } else {
            "Wallpaper paused".into()
        }
    })
}

pub fn restore_wallpaper() -> DesktopPanel {
    finish_panel(send_engine("restore", None), |_| {
        "Static Windows wallpaper restored".into()
    })
}

pub fn set_wallpaper(path: &str) -> DesktopPanel {
    finish_panel(send_engine("set-wallpaper", Some(path)), |_| {
        "Wallpaper updated".into()
    })
}

pub fn set_fit(fit: &str) -> DesktopPanel {
    let dir = util::data_dir();
    let file = dir.join("config.json");
    let mut v = read_or_default_object(&file);
    if let Some(obj) = v.as_object_mut() {
        obj.insert("fit".into(), Value::String(fit.into()));
    }
    let _ = write_json_atomic(&file, &v);
    let label = fit.to_string();
    finish_panel(send_engine("fit", Some(fit)), move |_| format!("Fit set to {label}"))
}

pub fn set_fps_cap(fps: u32) -> DesktopPanel {
    let dir = util::data_dir();
    let file = dir.join("config.json");
    let mut v = read_or_default_object(&file);
    let payload = {
        let settings = ensure_settings_obj(&mut v);
        settings.insert("fps_cap".into(), Value::from(fps));
        serde_json::to_string(settings).ok()
    };
    let _ = write_json_atomic(&file, &v);
    finish_panel(send_engine("settings", payload.as_deref()), move |_| {
        if fps == 0 {
            "FPS cap removed".into()
        } else {
            format!("FPS cap set to {fps} FPS")
        }
    })
}

pub fn set_sharpness(sharpness: i32) -> DesktopPanel {
    let s = sharpness.clamp(-100, 100);
    let dir = util::data_dir();
    let file = dir.join("config.json");
    let mut v = read_or_default_object(&file);
    let payload = {
        let settings = ensure_settings_obj(&mut v);
        let visual = settings
            .entry("visual".to_string())
            .or_insert_with(|| serde_json::json!({}));
        if !visual.is_object() {
            *visual = serde_json::json!({});
        }
        if let Some(vis_obj) = visual.as_object_mut() {
            vis_obj.insert("sharpness".into(), Value::from(s));
        }
        serde_json::to_string(settings).ok()
    };
    let _ = write_json_atomic(&file, &v);
    finish_panel(send_engine("settings", payload.as_deref()), move |_| {
        if s <= 0 {
            "CAS sharpening off".into()
        } else {
            format!("CAS sharpening set to {s}%")
        }
    })
}

pub fn set_decode_mode(mode: &str) -> DesktopPanel {
    let m = if mode == "cpu" { "cpu" } else { "auto" };
    let dir = util::data_dir();
    let file = dir.join("config.json");
    let mut v = read_or_default_object(&file);
    let payload = {
        let settings = ensure_settings_obj(&mut v);
        let behavior = settings
            .entry("behavior".to_string())
            .or_insert_with(|| serde_json::json!({}));
        if !behavior.is_object() {
            *behavior = serde_json::json!({});
        }
        if let Some(beh_obj) = behavior.as_object_mut() {
            beh_obj.insert("decode_mode".into(), Value::String(m.into()));
        }
        serde_json::to_string(settings).ok()
    };
    let _ = write_json_atomic(&file, &v);
    let label = if m == "cpu" {
        "Decode mode set to CPU (GPU-Free)"
    } else {
        "Decode mode set to GPU (NVDEC)"
    };
    finish_panel(send_engine("settings", payload.as_deref()), move |_| label.into())
}

pub fn toggle_mute() -> DesktopPanel {
    let dir = util::data_dir();
    let file = dir.join("config.json");
    let mut v = read_or_default_object(&file);
    let mut next_muted = true;
    let payload = {
        let settings = ensure_settings_obj(&mut v);
        let audio = settings
            .entry("audio".to_string())
            .or_insert_with(|| serde_json::json!({ "muted": true }));
        if !audio.is_object() {
            *audio = serde_json::json!({ "muted": true });
        }
        if let Some(audio_obj) = audio.as_object_mut() {
            let cur = audio_obj.get("muted").and_then(Value::as_bool).unwrap_or(true);
            next_muted = !cur;
            audio_obj.insert("muted".into(), Value::Bool(next_muted));
        }
        serde_json::to_string(settings).ok()
    };
    let _ = write_json_atomic(&file, &v);
    finish_panel(send_engine("settings", payload.as_deref()), move |_| {
        if next_muted {
            "Wallpaper audio muted".into()
        } else {
            "Wallpaper audio unmuted".into()
        }
    })
}

pub fn toggle_widgets() -> DesktopPanel {
    let dir = util::data_dir();
    let file = dir.join("widgets.json");
    let mut v = read_or_default_object(&file);
    if let Some(obj) = v.as_object_mut() {
        let cur = obj.get("enabled").and_then(Value::as_bool).unwrap_or(false);
        obj.insert("enabled".into(), Value::Bool(!cur));
    }
    let payload = serde_json::to_string(&v).ok();
    let _ = write_json_atomic(&file, &v);
    finish_panel(send_engine("widgets-config", payload.as_deref()), |_| {
        "Desktop widgets updated".into()
    })
}

pub fn toggle_widgets_lock() -> DesktopPanel {
    let dir = util::data_dir();
    let file = dir.join("widgets.json");
    let mut v = read_or_default_object(&file);
    if let Some(obj) = v.as_object_mut() {
        let cur = obj.get("global_locked").and_then(Value::as_bool).unwrap_or(false);
        obj.insert("global_locked".into(), Value::Bool(!cur));
    }
    let payload = serde_json::to_string(&v).ok();
    let _ = write_json_atomic(&file, &v);
    finish_panel(send_engine("widgets-config", payload.as_deref()), |_| {
        "Widget lock updated".into()
    })
}

pub fn toggle_radial() -> DesktopPanel {
    let dir = util::data_dir();
    let file = dir.join("radial-wheel.json");
    let mut v = read_or_default_object(&file);
    if let Some(obj) = v.as_object_mut() {
        let cur = obj.get("enabled").and_then(Value::as_bool).unwrap_or(false);
        obj.insert("enabled".into(), Value::Bool(!cur));
    }
    let payload = serde_json::to_string(&v).ok();
    let _ = write_json_atomic(&file, &v);
    finish_panel(send_engine("radial-config", payload.as_deref()), |_| {
        "Radial hub updated".into()
    })
}

pub fn toggle_radial_hide_fs() -> DesktopPanel {
    let dir = util::data_dir();
    let file = dir.join("radial-wheel.json");
    let mut v = read_or_default_object(&file);
    if let Some(obj) = v.as_object_mut() {
        let cur = obj.get("hide_in_fullscreen").and_then(Value::as_bool).unwrap_or(true);
        obj.insert("hide_in_fullscreen".into(), Value::Bool(!cur));
    }
    let payload = serde_json::to_string(&v).ok();
    let _ = write_json_atomic(&file, &v);
    finish_panel(send_engine("radial-config", payload.as_deref()), |_| {
        "Radial fullscreen auto-hide updated".into()
    })
}

pub fn set_radial_style(style: &str) -> DesktopPanel {
    let chosen = valid_radial_style(style);
    let label = radial_style_label(&chosen);
    let dir = util::data_dir();
    let file = dir.join("radial-wheel.json");
    let mut v = read_or_default_object(&file);
    if let Some(obj) = v.as_object_mut() {
        obj.insert("hub_style".into(), Value::String(chosen));
    }
    let payload = serde_json::to_string(&v).ok();
    let _ = write_json_atomic(&file, &v);
    finish_panel(send_engine("radial-config", payload.as_deref()), move |_| {
        format!("Hub style set to {label}")
    })
}

pub fn set_radial_size_pct(pct: u16) -> DesktopPanel {
    let chosen = pct.clamp(RADIAL_SIZE_MIN_PCT, RADIAL_SIZE_MAX_PCT);
    let dir = util::data_dir();
    let file = dir.join("radial-wheel.json");
    let mut v = read_or_default_object(&file);
    if let Some(obj) = v.as_object_mut() {
        obj.insert("hub_size_pct".into(), Value::from(u64::from(chosen)));
    }
    let payload = serde_json::to_string(&v).ok();
    let _ = write_json_atomic(&file, &v);
    finish_panel(send_engine("radial-config", payload.as_deref()), move |_| {
        format!("Hub size set to {chosen}%")
    })
}

pub fn set_radial_launch_mode(mode: &str) -> DesktopPanel {
    let chosen = valid_radial_launch_mode(mode);
    let dir = util::data_dir();
    let file = dir.join("radial-wheel.json");
    let mut v = read_or_default_object(&file);
    if let Some(obj) = v.as_object_mut() {
        obj.insert("launch_mode".into(), Value::String(chosen.clone()));
    }
    let payload = serde_json::to_string(&v).ok();
    let _ = write_json_atomic(&file, &v);
    finish_panel(send_engine("radial-config", payload.as_deref()), move |_| {
        format!("Hub launch mode set to {chosen}")
    })
}

pub fn set_radial_edge(edge: &str) -> DesktopPanel {
    let chosen = valid_radial_edge(edge);
    let dir = util::data_dir();
    let file = dir.join("radial-wheel.json");
    let mut v = read_or_default_object(&file);
    if let Some(obj) = v.as_object_mut() {
        obj.insert("floating_edge".into(), Value::String(chosen.clone()));
    }
    let payload = serde_json::to_string(&v).ok();
    let _ = write_json_atomic(&file, &v);
    finish_panel(send_engine("radial-config", payload.as_deref()), move |_| {
        format!("Hub edge set to {chosen}")
    })
}

pub fn toggle_radial_hide_overlap() -> DesktopPanel {
    let dir = util::data_dir();
    let file = dir.join("radial-wheel.json");
    let mut v = read_or_default_object(&file);
    if let Some(obj) = v.as_object_mut() {
        let cur = obj.get("hide_on_overlap").and_then(Value::as_bool).unwrap_or(true);
        obj.insert("hide_on_overlap".into(), Value::Bool(!cur));
    }
    let payload = serde_json::to_string(&v).ok();
    let _ = write_json_atomic(&file, &v);
    finish_panel(send_engine("radial-config", payload.as_deref()), |_| {
        "Hub overlap auto-hide updated".into()
    })
}

pub fn set_app_open_style(style: &str) -> DesktopPanel {
    let chosen = valid_app_open_style(style);
    let label = app_open_style_label(&chosen);
    let dir = util::data_dir();
    let file = dir.join("config.json");
    let mut v = read_or_default_object(&file);
    let payload = {
        let settings = ensure_settings_obj(&mut v);
        let behavior = settings
            .entry("behavior".to_string())
            .or_insert_with(|| serde_json::json!({}));
        if !behavior.is_object() {
            *behavior = serde_json::json!({});
        }
        if let Some(beh_obj) = behavior.as_object_mut() {
            beh_obj.insert("app_open_style".into(), Value::String(chosen));
        }
        serde_json::to_string(settings).ok()
    };
    let _ = write_json_atomic(&file, &v);
    finish_panel(send_engine("settings", payload.as_deref()), move |_| {
        format!("App opening style set to {label}")
    })
}

pub fn preview_app_open() -> DesktopPanel {
    let mut panel = DesktopPanel::load();
    match send_engine("preview-app-open", None) {
        Ok(resp) => {
            panel.apply_live_status(&resp);
            panel.note = "Previewing app opening style".into();
        }
        Err(e) => {
            panel.note = e;
        }
    }
    panel
}

pub fn select_and_preview_app_open(style: &str) -> DesktopPanel {
    let mut panel = set_app_open_style(style);
    if panel.app_open_style != "off" {
        match send_engine("preview-app-open", None) {
            Ok(resp) => {
                panel.apply_live_status(&resp);
                panel.note = format!("Previewing {}", app_open_style_label(&panel.app_open_style));
            }
            Err(e) => {
                panel.note = e;
            }
        }
    }
    panel
}

pub fn sync_accent_override(rgb: u32) {
    let payload = serde_json::json!({ "rgb": rgb & 0x00FF_FFFF }).to_string();
    for attempt in 0..4 {
        if send_engine("accent-override", Some(&payload)).is_ok() {
            return;
        }
        if attempt < 3 {
            std::thread::sleep(std::time::Duration::from_millis(800));
        }
    }
}

pub fn cache_30fps(path: &str) -> DesktopPanel {
    let note = match send_engine("cache-30fps", Some(path)) {
        Ok(msg) => msg,
        Err(e) => e,
    };
    let mut panel = refresh_live();
    panel.note = note;
    panel
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_panel_loads_config_widgets_and_radial_cleanly() {
        let dir = std::env::temp_dir().join(format!("vespera_desk_panel_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.json"),
            r#"{"active":true,"fit":"fit","path":"D:\\Walls\\demo_60fps.mp4","settings":{"fps_cap":30,"audio":{"muted":false}}}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("widgets.json"),
            r#"{"enabled":true,"global_locked":true,"widgets":[{"enabled":true},{"enabled":false},{"enabled":true}]}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("radial-wheel.json"),
            r#"{"enabled":true,"hide_in_fullscreen":false}"#,
        )
        .unwrap();
        std::fs::write(dir.join("last-status.json"), r#"{"state":"video"}"#).unwrap();

        let mut p = DesktopPanel::load_from(&dir);
        assert_eq!(p.state, "video");
        assert_eq!(p.file_name(), "demo_60fps.mp4");
        assert_eq!(p.fit, "fit");
        assert_eq!(p.fps_cap, 30);
        assert!(!p.muted);
        assert!(p.is_video());
        assert!(p.widgets_enabled);
        assert!(p.widgets_locked);
        assert_eq!(p.widgets_count, 2);
        assert!(p.radial_enabled);
        assert!(!p.radial_hide_fs);
        assert!(p.radial_hide_overlap);
        assert_eq!(p.radial_launch_mode, "hover-instant");
        assert_eq!(p.radial_edge, "right");
        assert_eq!(p.radial_style, "chrono_bezel");
        assert_eq!(p.radial_size_pct, 100);
        assert_eq!(p.app_open_style, "camera_shutter");
        assert!(p.active);
        assert!(!p.is_paused());

        std::fs::write(
            dir.join("radial-wheel.json"),
            r#"{"enabled":true,"hide_in_fullscreen":true,"hide_on_overlap":false,"launch_mode":"click","floating_edge":"left","hub_style":"origami_fan","hub_size_pct":130}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("config.json"),
            r#"{"active":true,"fit":"fit","path":"D:\\Walls\\demo_60fps.mp4","settings":{"behavior":{"app_open_style":"diagonal_katana"}}}"#,
        )
        .unwrap();
        let p_fan = DesktopPanel::load_from(&dir);
        assert_eq!(p_fan.radial_style, "origami_fan");
        assert_eq!(p_fan.radial_size_pct, 130);
        assert_eq!(p_fan.radial_launch_mode, "click");
        assert_eq!(p_fan.radial_edge, "left");
        assert!(!p_fan.radial_hide_overlap);
        assert_eq!(p_fan.app_open_style, "diagonal_katana");

        std::fs::write(
            dir.join("radial-wheel.json"),
            r#"{"enabled":true,"hub_style":"bogus_style","launch_mode":"bogus","floating_edge":"bogus"}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("config.json"),
            r#"{"active":true,"settings":{"behavior":{"app_open_style":"bogus_open"}}}"#,
        )
        .unwrap();
        let p_bad = DesktopPanel::load_from(&dir);
        assert_eq!(p_bad.radial_style, "chrono_bezel");
        assert_eq!(p_bad.radial_launch_mode, "hover-instant");
        assert_eq!(p_bad.radial_edge, "right");
        assert!(p_bad.radial_hide_overlap);
        assert_eq!(p_bad.app_open_style, "camera_shutter");

        // Pause returns state="quiescent-retained" with gates=1 (PAUSED bit).
        p.apply_live_status(r#"{"state":"quiescent-retained","gates":1,"configuration":{"active":true}}"#);
        assert!(p.paused);
        assert!(p.is_paused());

        // Resume clears gates=0 and returns state="video".
        p.apply_live_status(r#"{"state":"video","gates":0,"configuration":{"active":true}}"#);
        assert!(!p.paused);
        assert!(!p.is_paused());

        // Restore sets active=false and state="stopped".
        p.apply_live_status(r#"{"state":"stopped","gates":0,"configuration":{"active":false}}"#);
        assert!(!p.active);
        assert!(p.is_paused());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_config_seeds_settings_object_cleanly() {
        let mut v = serde_json::json!({ "schema": 1 });
        let settings = ensure_settings_obj(&mut v);
        settings.insert("fps_cap".into(), Value::from(60));
        assert_eq!(v.pointer("/settings/fps_cap").and_then(Value::as_u64), Some(60));
    }

    #[test]
    fn style_tables_contain_all_ten_entries() {
        assert_eq!(RADIAL_HUB_STYLES.len(), 10);
        assert_eq!(APP_OPEN_STYLES.len(), 11);
        assert_eq!(APP_OPEN_STYLES.iter().filter(|(k, _)| *k != "off").count(), 10);
    }
}
