//! Shared Eco Governor, ISLC Auto-RAM, and CPU Core Parking settings.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TuneState {
    pub eco_enabled: bool,
    pub eco_apps: Vec<String>,
    pub islc_enabled: bool,
    pub islc_threshold_gb: f32,
    pub islc_poll_secs: u32,
    pub prior_core_parking: Option<(String, u32)>,
}

impl TuneState {
    pub const THRESHOLD_MIN_GB: f32 = 0.5;
    pub const THRESHOLD_MAX_GB: f32 = 16.0;
    pub const POLL_MIN_SECS: u32 = 10;
    pub const POLL_MAX_SECS: u32 = 300;

    pub fn parse(text: &str) -> Self {
        let trimmed = text.trim_start_matches('\u{feff}');
        let mut state: Self = serde_json::from_str(trimmed).unwrap_or_default();
        state.repair();
        state
    }

    pub fn to_json(&self) -> std::io::Result<String> {
        let mut clean = self.clone();
        clean.repair();
        serde_json::to_string_pretty(&clean).map_err(std::io::Error::other)
    }

    pub fn repair(&mut self) {
        self.islc_threshold_gb = if self.islc_threshold_gb.is_finite() {
            (self.islc_threshold_gb.clamp(Self::THRESHOLD_MIN_GB, Self::THRESHOLD_MAX_GB) * 2.0).round() / 2.0
        } else {
            2.0
        };
        self.islc_poll_secs = self.islc_poll_secs.clamp(Self::POLL_MIN_SECS, Self::POLL_MAX_SECS);
        let mut seen = std::collections::HashSet::new();
        self.eco_apps = self
            .eco_apps
            .iter()
            .map(|a| a.trim().to_ascii_lowercase())
            .filter(|a| !a.is_empty() && seen.insert(a.clone()))
            .collect();
        if let Some((guid, pct)) = &mut self.prior_core_parking {
            *guid = guid.trim().to_ascii_lowercase();
            *pct = (*pct).min(100);
            if guid.is_empty() {
                self.prior_core_parking = None;
            }
        }
    }
}

impl Default for TuneState {
    fn default() -> Self {
        Self {
            eco_enabled: false,
            eco_apps: Vec::new(),
            islc_enabled: false,
            islc_threshold_gb: 2.0,
            islc_poll_secs: 30,
            prior_core_parking: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_round_trip() {
        let d = TuneState::default();
        assert!(!d.eco_enabled && d.eco_apps.is_empty());
        assert!(!d.islc_enabled && (d.islc_threshold_gb - 2.0).abs() < 1e-6 && d.islc_poll_secs == 30);
        assert!(d.prior_core_parking.is_none());

        let mut s = TuneState {
            eco_enabled: true,
            eco_apps: vec![" Discord.exe ".into(), "discord.exe".into(), "".into(), "Brave.exe".into()],
            islc_enabled: true,
            islc_threshold_gb: 3.5,
            islc_poll_secs: 60,
            prior_core_parking: Some(("381B4222-F694-41F0-9685-FF5BB260DF2E".into(), 5)),
        };
        let json = s.to_json().unwrap();
        let parsed = TuneState::parse(&format!("\u{feff}{json}"));
        s.repair();
        assert_eq!(parsed, s);
        assert_eq!(parsed.eco_apps, ["discord.exe", "brave.exe"]);
        assert_eq!(parsed.prior_core_parking, Some(("381b4222-f694-41f0-9685-ff5bb260df2e".into(), 5)));
    }

    #[test]
    fn clamps_invalid_and_extreme_values() {
        let parsed = TuneState::parse(r#"{"islc_threshold_gb": 99.0, "islc_poll_secs": 1, "prior_core_parking": [" ", 150]}"#);
        assert_eq!(parsed.islc_threshold_gb, 16.0);
        assert_eq!(parsed.islc_poll_secs, 10);
        assert_eq!(parsed.prior_core_parking, None);

        let low = TuneState::parse(r#"{"islc_threshold_gb": -2.0, "islc_poll_secs": 9999}"#);
        assert_eq!(low.islc_threshold_gb, 0.5);
        assert_eq!(low.islc_poll_secs, 300);

        let broken = TuneState::parse("not json");
        assert_eq!(broken, TuneState::default());
    }
}
