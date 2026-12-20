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
    let home = std::env::var_os("USERPROFILE")
        .filter(|value| !value.to_string_lossy().trim().is_empty())
        .or_else(|| {
            std::env::var_os("HOME").filter(|value| !value.to_string_lossy().trim().is_empty())
        });
    if let Some(home) = home {
        let path = PathBuf::from(home).join("Downloads").join("MyDLM");
        if !path.as_os_str().is_empty() {
            return path.to_string_lossy().into_owned();
        }
    }
    "Downloads/MyDLM".to_string()
}

fn config_path_from(
    override_dir: Option<&str>,
    appdata: Option<&str>,
    xdg_config: Option<&str>,
    home: Option<&str>,
    windows: bool,
) -> PathBuf {
    if let Some(dir) = override_dir.filter(|dir| !dir.trim().is_empty()) {
        return PathBuf::from(dir).join("settings.json");
    }
    if let Some(dir) = appdata.filter(|dir| !dir.trim().is_empty()) {
        return PathBuf::from(dir).join("MyDLM").join("settings.json");
    }
    if let Some(dir) = xdg_config.filter(|dir| !dir.trim().is_empty()) {
        return PathBuf::from(dir).join("mydlm").join("settings.json");
    }
    if let Some(home) = home.filter(|home| !home.trim().is_empty()) {
        let base = PathBuf::from(home);
        let dir = if windows {
            base.join("AppData").join("Roaming").join("MyDLM")
        } else {
            base.join(".config").join("mydlm")
        };
        return dir.join("settings.json");
    }
    PathBuf::from("settings.json")
}

/// Resolve the settings file from an explicit override, then platform config dirs.
pub fn config_path() -> PathBuf {
    let override_dir = std::env::var(CONFIG_DIR_ENV).ok();
    let appdata = std::env::var("APPDATA").ok();
    let xdg_config = std::env::var("XDG_CONFIG_HOME").ok();
    let home = std::env::var("USERPROFILE")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| std::env::var("HOME").ok().filter(|value| !value.trim().is_empty()));
    config_path_from(
        override_dir.as_deref(),
        appdata.as_deref(),
        xdg_config.as_deref(),
        home.as_deref(),
        cfg!(windows),
    )
}

pub fn load_from(path: &Path) -> Settings {
    let read_settings = |candidate: &Path| {
        std::fs::read(candidate)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Settings>(&bytes).ok())
            .map(Settings::sanitized)
    };
    read_settings(path)
        .or_else(|| read_settings(&path.with_extension("json.bak")))
        .unwrap_or_default()
}

fn recover_settings_backup(path: &Path, backup: &Path) -> std::io::Result<()> {
    let is_valid = |candidate: &Path| {
        std::fs::read(candidate)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Settings>(&bytes).ok())
            .is_some()
    };
    if backup.exists() && (!path.exists() || !is_valid(path)) && is_valid(backup) {
        if path.exists() {
            std::fs::remove_file(path)?;
        }
        std::fs::rename(backup, path)?;
    }
    Ok(())
}

pub fn save_to(path: &Path, settings: &Settings) -> std::io::Result<()> {
    if path.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "settings destination is a directory",
        ));
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let backup = path.with_extension("json.bak");
    recover_settings_backup(path, &backup)?;
    let clean = settings.clone().sanitized();
    let data = serde_json::to_vec_pretty(&clean)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let tmp = path.with_extension("json.tmp");
    match std::fs::symlink_metadata(&tmp) {
        Ok(metadata) if metadata.file_type().is_file() => std::fs::remove_file(&tmp)?,
        Ok(_) => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "settings temporary path is not a regular file",
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let mut temporary = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    use std::io::Write;
    if let Err(error) = temporary.write_all(&data).and_then(|()| temporary.sync_all()) {
        drop(temporary);
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }
    drop(temporary);
    #[cfg(windows)]
    {
        if path.exists() {
            // std::fs::rename does not replace an existing destination on Windows.
            // Keep a rollback copy so a failed install does not lose the old settings.
            if backup.exists() {
                if let Err(error) = std::fs::remove_file(&backup) {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(error);
                }
            }
            if let Err(error) = std::fs::rename(path, &backup) {
                let _ = std::fs::remove_file(&tmp);
                return Err(error);
            }
            if let Err(install_error) = std::fs::rename(&tmp, path) {
                let restore_error = std::fs::rename(&backup, path).err();
                let _ = std::fs::remove_file(&tmp);
                return match restore_error {
                    Some(restore_error) => Err(std::io::Error::new(
                        install_error.kind(),
                        format!("settings install failed: {install_error}; restore failed: {restore_error}"),
                    )),
                    None => Err(install_error),
                };
            }
            let _ = std::fs::remove_file(backup);
            return Ok(());
        }
    }
    if let Err(error) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }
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

#[cfg(test)]
mod tests {
    use super::{config_path_from, load_from, recover_settings_backup, save_to, Settings};
    use std::path::PathBuf;

    #[test]
    fn settings_load_recovers_backup_and_save_rejects_directory_destinations() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let backup = path.with_extension("json.bak");
        let recovered = Settings {
            concurrency: 7,
            ..Settings::default()
        };
        std::fs::write(&backup, serde_json::to_vec(&recovered).unwrap()).unwrap();
        std::fs::write(&path, b"not valid json").unwrap();
        let expected = recovered.sanitized();
        assert_eq!(load_from(&path), expected);
        recover_settings_backup(&path, &backup).unwrap();
        assert_eq!(load_from(&path), expected);
        assert!(!backup.exists());
        let next = Settings {
            segments: 3,
            ..Settings::default()
        };
        save_to(&path, &next).unwrap();
        assert_eq!(load_from(&path), next.sanitized());

        let bad_path = dir.path().join("directory.json");
        std::fs::create_dir(&bad_path).unwrap();
        assert!(save_to(&bad_path, &Settings::default()).is_err());
        assert!(!bad_path.with_extension("json.tmp").exists());
    }

    #[cfg(unix)]
    #[test]
    fn settings_save_refuses_symlinked_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let outside = dir.path().join("outside.json");
        std::fs::write(&outside, b"untouched").unwrap();
        std::os::unix::fs::symlink(&outside, path.with_extension("json.tmp")).unwrap();
        assert!(save_to(&path, &Settings::default()).is_err());
        assert_eq!(std::fs::read(&outside).unwrap(), b"untouched");
    }

    #[test]
    fn config_path_precedence_and_platform_fallbacks() {
        assert_eq!(
            config_path_from(Some("override"), Some("appdata"), Some("xdg"), Some("home"), false),
            PathBuf::from("override/settings.json")
        );
        assert_eq!(
            config_path_from(None, Some("appdata"), Some("xdg"), Some("home"), false),
            PathBuf::from("appdata/MyDLM/settings.json")
        );
        assert_eq!(
            config_path_from(None, None, Some("xdg"), Some("home"), false),
            PathBuf::from("xdg/mydlm/settings.json")
        );
        assert_eq!(
            config_path_from(Some(" "), Some(""), Some("xdg"), Some("home"), false),
            PathBuf::from("xdg/mydlm/settings.json")
        );
        assert_eq!(
            config_path_from(None, None, None, Some("home"), false),
            PathBuf::from("home/.config/mydlm/settings.json")
        );
        assert_eq!(
            config_path_from(None, None, None, Some("profile"), true),
            PathBuf::from("profile/AppData/Roaming/MyDLM/settings.json")
        );
        assert_eq!(
            config_path_from(None, None, None, None, false),
            PathBuf::from("settings.json")
        );
    }
}
