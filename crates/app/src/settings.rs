//! Persistent app settings and scheduler window math.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const CONFIG_DIR_ENV: &str = "MYDLM_APP_CONFIG_DIR";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub download_dir: String,
    pub concurrency: u32,
    pub segments: u32,
    /// None or 0 = unlimited.
    pub speed_limit_kbps: Option<u64>,
    pub scheduler_enabled: bool,
    /// Minutes after midnight.
    pub scheduler_start_min: u16,
    pub scheduler_end_min: u16,
    pub language: String,
    pub minimize_to_tray: bool,
    pub tray_enabled: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            download_dir: default_download_dir(),
            concurrency: 4,
            segments: 8,
            speed_limit_kbps: None,
            scheduler_enabled: false,
            scheduler_start_min: 22 * 60,
            scheduler_end_min: 6 * 60,
            language: "English".to_string(),
            minimize_to_tray: true,
            tray_enabled: true,
        }
    }
}

impl Settings {
    /// Clamp values into ranges the engine accepts.
    pub fn sanitized(mut self) -> Self {
        self.concurrency = self.concurrency.clamp(1, 16);
        self.segments = self.segments.clamp(1, 16);
        self.speed_limit_kbps = self.speed_limit_kbps.filter(|v| *v > 0);
        self.scheduler_start_min = self.scheduler_start_min.min(1439);
        self.scheduler_end_min = self.scheduler_end_min.min(1439);
        if self.download_dir.trim().is_empty() {
            self.download_dir = default_download_dir();
        }
        if self.language.trim().is_empty() {
            self.language = "English".to_string();
        }
        self
    }

    /// True when now_min falls inside the configured window.
    /// A window where start == end is treated as disabled.
    pub fn scheduler_active(&self, now_min: u16) -> bool {
        if !self.scheduler_enabled || self.scheduler_start_min == self.scheduler_end_min {
            return false;
        }
        let now = now_min % 1440;
        let start = self.scheduler_start_min % 1440;
        let end = self.scheduler_end_min % 1440;
        if start < end {
            now >= start && now < end
        } else {
            now >= start || now < end
        }
    }
}

pub fn default_download_dir() -> String {
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let p = Path::new(&profile).join("Downloads");
        if !p.as_os_str().is_empty() {
            return p.to_string_lossy().into_owned();
        }
    }
    "Downloads".to_string()
}

/// Resolve the settings file: MYDLM_APP_CONFIG_DIR, then APPDATA\\MyDLM.
pub fn config_path() -> PathBuf {
    if let Ok(dir) = std::env::var(CONFIG_DIR_ENV) {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir).join("settings.json");
        }
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        if !appdata.trim().is_empty() {
            return PathBuf::from(appdata).join("MyDLM").join("settings.json");
        }
    }
    PathBuf::from("settings.json")
}

pub fn load_from(path: &Path) -> Settings {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice::<Settings>(&bytes)
            .map(Settings::sanitized)
            .unwrap_or_default(),
        Err(_) => Settings::default(),
    }
}

pub fn save_to(path: &Path, settings: &Settings) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let clean = settings.clone().sanitized();
    let data = serde_json::to_vec_pretty(&clean)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

pub fn load_default() -> Settings {
    load_from(&config_path())
}

pub fn save_default(settings: &Settings) -> std::io::Result<()> {
    save_to(&config_path(), settings)
}

pub fn format_minute(min: u16) -> String {
    let m = min % 1440;
    format!("{:02}:{:02}", m / 60, m % 60)
}

/// Parse "HH:MM" into minutes after midnight.
pub fn parse_minute(text: &str) -> Option<u16> {
    let (h, m) = text.trim().split_once(':')?;
    let h: u16 = h.trim().parse().ok()?;
    let m: u16 = m.trim().parse().ok()?;
    if h > 23 || m > 59 {
        return None;
    }
    Some(h * 60 + m)
}
