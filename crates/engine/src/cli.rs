//! Command-line parsing for the mydlm-engine binary.

use std::path::PathBuf;

use crate::EngineConfig;

pub const VERSION: &str = "1.0.0";

fn settings_path_from(
    override_dir: Option<&str>,
    appdata: Option<&str>,
    xdg_config: Option<&str>,
    home: Option<&str>,
    windows: bool,
) -> PathBuf {
    if let Some(dir) = override_dir.filter(|value| !value.trim().is_empty()) {
        return PathBuf::from(dir).join("settings.json");
    }
    if let Some(dir) = appdata.filter(|value| !value.trim().is_empty()) {
        return PathBuf::from(dir).join("MyDLM").join("settings.json");
    }
    if let Some(dir) = xdg_config.filter(|value| !value.trim().is_empty()) {
        return PathBuf::from(dir).join("mydlm").join("settings.json");
    }
    if let Some(home) = home.filter(|value| !value.trim().is_empty()) {
        let base = PathBuf::from(home);
        let path = if windows {
            base.join("AppData").join("Roaming").join("MyDLM").join("settings.json")
        } else {
            base.join(".config").join("mydlm").join("settings.json")
        };
        return path;
    }
    PathBuf::from("settings.json")
}

pub fn settings_path() -> PathBuf {
    let override_dir = std::env::var("MYDLM_APP_CONFIG_DIR").ok();
    let appdata = std::env::var("APPDATA").ok();
    let xdg_config = std::env::var("XDG_CONFIG_HOME").ok();
    let home = std::env::var("USERPROFILE")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| std::env::var("HOME").ok().filter(|value| !value.trim().is_empty()));
    settings_path_from(
        override_dir.as_deref(),
        appdata.as_deref(),
        xdg_config.as_deref(),
        home.as_deref(),
        cfg!(windows),
    )
}

/// Parsed engine binary arguments plus the config file defaults applied.
#[derive(Debug, Clone)]
pub struct Cli {
    pub config: EngineConfig,
    pub pipe: String,
    pub help: bool,
    pub version: bool,
}

pub fn usage() -> &'static str {
    "mydlm-engine [--pipe <name>] [--download-dir <dir>] [--state-dir <dir>]\n\
     \x20             [--concurrency <1-16>] [--segments <1-16>] [--speed-limit-kbps <n>]\n\
     \x20             [--proxy <url>] [--version] [--help]"
}

/// Read optional UI settings defaults from the settings JSON file, ignoring
/// missing or malformed fields (CLI flags still win).
fn valid_settings_value(value: &serde_json::Value) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    let valid_field = |name: &str, check: fn(&serde_json::Value) -> bool| {
        object.get(name).map_or(true, check)
    };
    valid_field("download_dir", serde_json::Value::is_string)
        && valid_field("concurrency", |value| {
            value.as_u64().is_some_and(|number| number <= u32::MAX as u64)
        })
        && valid_field("segments", |value| {
            value.as_u64().is_some_and(|number| number <= u32::MAX as u64)
        })
        && valid_field("speed_limit_kbps", |value| value.is_null() || value.as_u64().is_some())
        && valid_field("scheduler_enabled", serde_json::Value::is_boolean)
        && valid_field("scheduler_start_min", |value| {
            value.as_u64().is_some_and(|number| number <= u16::MAX as u64)
        })
        && valid_field("scheduler_end_min", |value| {
            value.as_u64().is_some_and(|number| number <= u16::MAX as u64)
        })
        && valid_field("language", serde_json::Value::is_string)
        && valid_field("minimize_to_tray", serde_json::Value::is_boolean)
        && valid_field("tray_enabled", serde_json::Value::is_boolean)
}

pub fn apply_settings_defaults(config: &mut EngineConfig, settings_path: &std::path::Path) {
    let read_settings = |path: &std::path::Path| {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
            .filter(valid_settings_value)
    };
    let backup = settings_path.with_extension("json.bak");
    let Some(v) = read_settings(settings_path).or_else(|| read_settings(&backup)) else {
        return;
    };
    if let Some(path) = v.get("download_dir").and_then(|x| x.as_str()).filter(|path| !path.trim().is_empty()) {
        config.download_dir = PathBuf::from(path);
    }
    if let Some(c) = v.get("concurrency").and_then(|x| x.as_u64()) {
        config.concurrency = c.clamp(1, 16) as usize;
    }
    if let Some(s) = v.get("segments").and_then(|x| x.as_u64()) {
        config.segments = s.clamp(1, 16) as u32;
    }
    if let Some(kbps) = v.get("speed_limit_kbps").and_then(|x| x.as_u64()) {
        config.speed_limit_bps = if kbps == 0 { None } else { Some(kbps.saturating_mul(1024)) };
    }
}

/// Parse engine arguments. Unknown flags and bad numbers are hard errors.
pub fn parse_args(args: &[String], mut config: EngineConfig, default_pipe: &str) -> Result<Cli, String> {
    let mut pipe = default_pipe.to_string();
    let mut help = false;
    let mut version = false;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        let next = |i: &mut usize| -> Result<String, String> {
            *i += 1;
            args.get(*i)
                .cloned()
                .ok_or_else(|| format!("missing value for {arg}"))
        };
        match arg {
            "--help" | "-h" => help = true,
            "--version" | "-V" => version = true,
            "--pipe" => pipe = next(&mut i)?,
            "--download-dir" => config.download_dir = PathBuf::from(next(&mut i)?),
            "--state-dir" => config.state_dir = PathBuf::from(next(&mut i)?),
            "--proxy" => {
                let p = next(&mut i)?;
                config.proxy = if p.is_empty() { None } else { Some(p) };
            }
            "--concurrency" => {
                let v: usize = next(&mut i)?.parse().map_err(|_| "concurrency must be a number".to_string())?;
                if !(1..=16).contains(&v) {
                    return Err("concurrency must be 1..=16".into());
                }
                config.concurrency = v;
            }
            "--segments" => {
                let v: u32 = next(&mut i)?.parse().map_err(|_| "segments must be a number".to_string())?;
                if !(1..=16).contains(&v) {
                    return Err("segments must be 1..=16".into());
                }
                config.segments = v;
            }
            "--speed-limit-kbps" => {
                let v: u64 = next(&mut i)?.parse().map_err(|_| "speed limit must be a number".to_string())?;
                config.speed_limit_bps = if v == 0 { None } else { Some(v.saturating_mul(1024)) };
            }
            other => return Err(format!("unknown argument: {other}")),
        }
        i += 1;
    }
    Ok(Cli { config, pipe, help, version })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> EngineConfig {
        EngineConfig {
            download_dir: PathBuf::from("dl"),
            state_dir: PathBuf::from("st"),
            concurrency: 4,
            segments: 8,
            proxy: None,
            speed_limit_bps: None,
        }
    }

    fn sv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn settings_path_matches_platform_configuration_precedence() {
        assert_eq!(
            settings_path_from(Some("override"), Some("appdata"), Some("xdg"), Some("home"), false),
            PathBuf::from("override/settings.json")
        );
        assert_eq!(
            settings_path_from(None, Some("appdata"), Some("xdg"), Some("home"), false),
            PathBuf::from("appdata/MyDLM/settings.json")
        );
        assert_eq!(
            settings_path_from(None, None, Some("xdg"), Some("home"), false),
            PathBuf::from("xdg/mydlm/settings.json")
        );
        assert_eq!(
            settings_path_from(Some(" "), Some(""), Some("xdg"), Some("home"), false),
            PathBuf::from("xdg/mydlm/settings.json")
        );
        assert_eq!(
            settings_path_from(None, None, None, Some("home"), false),
            PathBuf::from("home/.config/mydlm/settings.json")
        );
        assert_eq!(
            settings_path_from(None, None, None, Some("profile"), true),
            PathBuf::from("profile/AppData/Roaming/MyDLM/settings.json")
        );
        assert_eq!(
            settings_path_from(None, None, None, None, false),
            PathBuf::from("settings.json")
        );
    }

    #[test]
    fn defaults_and_overrides() {
        let cli = parse_args(&[], cfg(), r"\\.\pipe\mydlm-engine").unwrap();
        assert_eq!(cli.pipe, r"\\.\pipe\mydlm-engine");
        assert_eq!(cli.config.segments, 8);
        assert!(!cli.help);

        let cli = parse_args(
            &sv(&[
                "--pipe", r"\\.\pipe\t",
                "--download-dir", "D:\\dl",
                "--state-dir", "D:\\st",
                "--concurrency", "2",
                "--segments", "6",
                "--speed-limit-kbps", "512",
                "--proxy", "http://127.0.0.1:8080",
            ]),
            cfg(),
            "unused",
        )
        .unwrap();
        assert_eq!(cli.pipe, r"\\.\pipe\t");
        assert_eq!(cli.config.download_dir, PathBuf::from("D:\\dl"));
        assert_eq!(cli.config.state_dir, PathBuf::from("D:\\st"));
        assert_eq!(cli.config.concurrency, 2);
        assert_eq!(cli.config.segments, 6);
        assert_eq!(cli.config.speed_limit_bps, Some(512 * 1024));
        assert_eq!(cli.config.proxy.as_deref(), Some("http://127.0.0.1:8080"));
    }

    #[test]
    fn rejects_bad_values() {
        assert!(parse_args(&sv(&["--segments", "0"]), cfg(), "p").is_err());
        assert!(parse_args(&sv(&["--segments", "17"]), cfg(), "p").is_err());
        assert!(parse_args(&sv(&["--segments", "x"]), cfg(), "p").is_err());
        assert!(parse_args(&sv(&["--concurrency", "0"]), cfg(), "p").is_err());
        assert!(parse_args(&sv(&["--pipe"]), cfg(), "p").is_err());
        assert!(parse_args(&sv(&["--bogus"]), cfg(), "p").is_err());
    }

    #[test]
    fn settings_defaults_merge_and_cli_wins() {
        let dir = std::env::temp_dir().join(format!("mydlm-cli-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(
            &path,
            r#"{"download_dir":"saved-dir","concurrency":12,"segments":3,"speed_limit_kbps":256,"unknown":true}"#,
        )
        .unwrap();
        let mut c = cfg();
        apply_settings_defaults(&mut c, &path);
        assert_eq!(c.download_dir, PathBuf::from("saved-dir"));
        assert_eq!(c.concurrency, 12);
        assert_eq!(c.segments, 3);
        assert_eq!(c.speed_limit_bps, Some(256 * 1024));
        let cli = parse_args(&sv(&["--segments", "5"]), c, "p").unwrap();
        assert_eq!(cli.config.segments, 5);
        std::fs::write(&path, r#"{"concurrency":18446744073709551615,"segments":18446744073709551615}"#).unwrap();
        let mut c3 = cfg();
        apply_settings_defaults(&mut c3, &path);
        assert_eq!(c3.concurrency, 4);
        assert_eq!(c3.segments, 8);
        std::fs::write(&path, r#"{"concurrency":4294967295,"segments":4294967295}"#).unwrap();
        let mut c4 = cfg();
        apply_settings_defaults(&mut c4, &path);
        assert_eq!(c4.concurrency, 16);
        assert_eq!(c4.segments, 16);
        let backup = path.with_extension("json.bak");
        std::fs::write(&backup, r#"{"segments":6}"#).unwrap();
        for malformed_primary in ["corrupt primary", r#"{"segments":"bad"}"#] {
            std::fs::write(&path, malformed_primary).unwrap();
            let mut recovered = cfg();
            apply_settings_defaults(&mut recovered, &path);
            assert_eq!(recovered.segments, 6);
        }
        std::fs::remove_file(&backup).unwrap();
        std::fs::write(&path, "not json").unwrap();
        let mut c2 = cfg();
        apply_settings_defaults(&mut c2, &path);
        assert_eq!(c2.segments, 8);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
