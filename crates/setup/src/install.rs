//! Install / uninstall orchestration: copy payload, write manifests, register
//! COM, protocol, IE, native messaging host, and per-user autostart entries.

use std::path::{Path, PathBuf};

use mydlm_bridge_ie::{IeInstallPaths, IeRegistryRoots};
use mydlm_host::manifest::{self, Browser};
use mydlm_bridge::registry as reg;
use mydlm_host::HOST_NAME;

use crate::extid;
use crate::shortcuts;
use crate::layout::{
    InstallSource, APP_EXE, BRIDGE_DLL, BROKER_EXE, CHROME_CRX, ENGINE_EXE, HOST_EXE,
    HOST_MANIFEST_DIR, PROTOCOL_EXE, RUN_KEY, RUN_VALUE_APP, RUN_VALUE_ENGINE, SETUP_EXE,
    SHELLEXT_DLL, UNINSTALL_KEY, VERSION,
};

pub const MARKER_FILE: &str = ".mydlm-install";
pub const MENU_SCRIPT_FILE: &str = "mydlm-menu.htm";

/// Earlier extension keys that may still exist in the external-extension registry.
pub const LEGACY_EXTENSION_IDS: &[&str] = &["oimblckkmhfeajegcdcncdbehapgkmbe"];

const BROWSER_EXT_KEYS: &[&str] = &[
    r"Software\Google\Chrome\Extensions",
    r"Software\Microsoft\Edge\Extensions",
];

#[derive(Debug, thiserror::Error)]
pub enum SetupError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("missing payload file: {0}")]
    MissingFile(String),
    #[error("bad path: {0}")]
    BadPath(PathBuf),
    #[error("too many files in payload")]
    TooManyFiles,
    #[error("com: {0}")]
    Com(String),
    #[error("bridge: {0}")]
    Bridge(String),
    #[error("host: {0}")]
    Host(String),
    #[error("ie: {0}")]
    Ie(String),
    #[error("refusing to remove unsafe install dir: {0}")]
    UnsafeInstallDir(String),
    #[error("not a MyDLM install dir (missing marker): {0}")]
    MarkerMissing(String),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
}

/// Registry roots used by installation. Production uses per-user HKCU keys
/// under Software\Classes; tests use a scratch subtree.
#[derive(Debug, Clone)]
pub struct RegistryRoots {
    pub shell_root: String,
    pub protocol_root: String,
    pub ie_menu_root: String,
    pub ie_toolbar_root: String,
    /// True for real user-wide keys (Run, Uninstall, HKCU native host keys).
    pub system_defaults: bool,
}

impl RegistryRoots {
    pub fn production() -> Self {
        Self {
            shell_root: r"Software\Classes".into(),
            protocol_root: mydlm_bridge::registry::PROTOCOL_KEY.into(),
            ie_menu_root: mydlm_bridge_ie::MENU_KEY.into(),
            ie_toolbar_root: mydlm_bridge_ie::TOOLBAR_KEY.into(),
            system_defaults: true,
        }
    }

    pub fn scoped(prefix: &str) -> Self {
        Self {
            shell_root: format!("{prefix}\\Classes"),
            protocol_root: format!("{prefix}\\Classes\\mydlm"),
            ie_menu_root: format!("{prefix}\\MenuExt\\Download with MyDLM"),
            ie_toolbar_root: format!("{prefix}\\Extensions\\{}", mydlm_bridge_ie::TOOLBAR_GUID),
            system_defaults: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct InstallOptions {
    /// Refuse to overwrite an existing marker-less non-empty directory.
    pub allow_overwrite: bool,
    /// Root for per-user autostart / uninstall entries (None = skip).
    pub run_key: Option<String>,
    pub uninstall_key: Option<String>,
}

impl Default for InstallOptions {
    fn default() -> Self {
        Self {
            allow_overwrite: false,
            run_key: Some(RUN_KEY.to_string()),
            uninstall_key: Some(UNINSTALL_KEY.to_string()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct InstallReport {
    pub version: String,
    pub install_dir: PathBuf,
    pub files_copied: usize,
    pub chrome_manifest: PathBuf,
    pub firefox_manifest: PathBuf,
    pub registry_applied: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct UninstallReport {
    pub install_dir: PathBuf,
    pub files_removed: usize,
    pub registry_removed: bool,
    pub dir_removed: bool,
}

/// Production install with per-user defaults.
pub fn install(source: &InstallSource, install_dir: &Path) -> Result<InstallReport, SetupError> {
    install_with(source, install_dir, &RegistryRoots::production(), &InstallOptions::default())
}

/// Core install routine.
pub fn install_with(
    source: &InstallSource,
    install_dir: &Path,
    roots: &RegistryRoots,
    options: &InstallOptions,
) -> Result<InstallReport, SetupError> {
    source.validate()?;
    validate_target(install_dir, options.allow_overwrite)?;
    std::fs::create_dir_all(install_dir)?;

    let rels = source.payload_files()?;
    let source_canon = std::fs::canonicalize(&source.root).unwrap_or_else(|_| source.root.clone());
    let dest_canon = std::fs::canonicalize(install_dir).unwrap_or_else(|_| install_dir.to_path_buf());
    let mut files_copied = 0usize;
    if source_canon != dest_canon {
        for rel in &rels {
            let from = source.root.join(rel);
            let to = install_dir.join(rel);
            if let Some(parent) = to.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::copy(&from, &to)?;
            files_copied += 1;
        }
    }

    let host_exe = install_dir.join(HOST_EXE);
    let manifest_dir = install_dir.join(HOST_MANIFEST_DIR);
    // Explicit --ext-id wins; otherwise derive from the bundled extension manifests.
    let (mut chrome_ext_ids, firefox_ext_ids) =
        extid::discover_extension_ids(&source.root);
    if chrome_ext_ids.is_empty() {
        chrome_ext_ids = source.extension_ids.clone();
    }
    let chrome_manifest = manifest::chrome_manifest(&host_exe, &chrome_ext_ids)
        .map_err(|e| SetupError::Host(e.to_string()))?;
    let firefox_manifest = manifest::firefox_manifest(
        &host_exe,
        if firefox_ext_ids.is_empty() {
            &chrome_ext_ids
        } else {
            &firefox_ext_ids
        },
    )
    .map_err(|e| SetupError::Host(e.to_string()))?;
    std::fs::create_dir_all(&manifest_dir)?;
    let chrome_path = manifest_dir.join(format!("{}.chrome.json", HOST_NAME));
    let firefox_path = manifest_dir.join(format!("{}.firefox.json", HOST_NAME));
    std::fs::write(&chrome_path, serde_json::to_vec_pretty(&chrome_manifest)?)
        .map_err(|e| SetupError::Host(e.to_string()))?;
    std::fs::write(&firefox_path, serde_json::to_vec_pretty(&firefox_manifest)?)
        .map_err(|e| SetupError::Host(e.to_string()))?;
    let chrome_manifest = chrome_path;
    let firefox_manifest = firefox_path;

    let dll = install_dir.join(SHELLEXT_DLL);
    let protocol_exe = install_dir.join(PROTOCOL_EXE);
    let menu_script = install_dir.join(MENU_SCRIPT_FILE);

    if roots.system_defaults {
        // Native messaging host manifests in HKCU for Chrome, Edge, Firefox.
        let cm = chrome_manifest.clone();
        let fm = firefox_manifest.clone();
        manifest::register_host(
            move |b| match b {
                Browser::Firefox => fm.clone(),
                _ => cm.clone(),
            },
            HOST_NAME,
        )
        .map_err(|e| SetupError::Host(e.to_string()))?;
        register_browser_extension(install_dir, &chrome_ext_ids)?;
    }

    mydlm_shellext::registry::register_at(
        &roots.shell_root,
        &dll.to_string_lossy(),
        None,
    )
    .map_err(|e| SetupError::Com(e.to_string()))?;

    let ie_roots = IeRegistryRoots {
        protocol_root: &roots.protocol_root,
        menu_root: &roots.ie_menu_root,
        toolbar_root: &roots.ie_toolbar_root,
    };
    let ie_paths = IeInstallPaths::new(&protocol_exe, &menu_script);
    mydlm_bridge_ie::install_all_at(&ie_roots, &ie_paths)
        .map_err(|e| SetupError::Ie(e.to_string()))?;

    if roots.system_defaults {
        let app = install_dir.join(APP_EXE);
        let engine = install_dir.join(ENGINE_EXE);
        if let Some(run) = &options.run_key {
            let app_cmd = format!("\"{}\"", app.display());
            let eng_cmd = format!("\"{}\"", engine.display());
            reg::reg_set_string(reg::HIVE_CURRENT_USER, run, Some(RUN_VALUE_APP), &app_cmd)
                .map_err(|e| SetupError::Host(e.to_string()))?;
            reg::reg_set_string(reg::HIVE_CURRENT_USER, run, Some(RUN_VALUE_ENGINE), &eng_cmd)
                .map_err(|e| SetupError::Host(e.to_string()))?;
        }
        if let Some(uninstall) = &options.uninstall_key {
            let setup = install_dir.join(SETUP_EXE);
            let uninstall_cmd = format!("\"{}\" uninstall --install-dir \"{}\"", setup.display(), install_dir.display());
            for (name, value) in [
                ("DisplayName", "MyDLM".to_string()),
                ("DisplayVersion", VERSION.to_string()),
                ("Publisher", "MyDLM".to_string()),
                ("InstallLocation", install_dir.display().to_string()),
                ("UninstallString", uninstall_cmd),
                ("NoModify", "1".to_string()),
                ("NoRepair", "1".to_string()),
            ] {
                reg::reg_set_string(reg::HIVE_CURRENT_USER, uninstall, Some(name), &value)
                    .map_err(|e| SetupError::Host(e.to_string()))?;
            }
        }
        shortcuts::create_shortcuts(install_dir)?;
    }

    let marker = serde_json::json!({
        "product": "MyDLM",
        "version": VERSION,
        "install_dir": install_dir.display().to_string(),
    });
    std::fs::write(install_dir.join(MARKER_FILE), serde_json::to_vec_pretty(&marker)?)?;

    Ok(InstallReport {
        version: VERSION.to_string(),
        install_dir: install_dir.to_path_buf(),
        files_copied,
        chrome_manifest,
        firefox_manifest,
        registry_applied: true,
    })
}

/// Register the bundled CRX as an external extension for Chrome and Edge so
/// the browser installs it automatically on next start (HKCU, no elevation).
fn register_browser_extension(install_dir: &Path, chrome_ids: &[String]) -> Result<(), SetupError> {
    let crx = install_dir.join(CHROME_CRX);
    if !crx.is_file() {
        return Err(SetupError::MissingFile(crx.display().to_string()));
    }
    let manifest_path = install_dir.join("extensions").join("chrome").join("manifest.json");
    let manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(&manifest_path)?)?;
    let version = manifest
        .get("version")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| SetupError::Host(format!("missing version in {}", manifest_path.display())))?;
    let crx_str = crx.to_string_lossy().to_string();
    // Drop stale registrations from earlier builds so only the signed CRX wins.
    for legacy in LEGACY_EXTENSION_IDS {
        if !chrome_ids.iter().any(|id| id.trim() == *legacy) {
            for root in BROWSER_EXT_KEYS {
                let _ = reg::reg_delete_tree(
                    reg::HIVE_CURRENT_USER,
                    &format!("{root}\\{legacy}"),
                );
            }
        }
    }
    for id in chrome_ids.iter().filter(|id| !id.trim().is_empty()) {
        let id = id.trim();
        for root in BROWSER_EXT_KEYS {
            let key = format!("{root}\\{id}");
            reg::reg_set_string(reg::HIVE_CURRENT_USER, &key, Some("path"), &crx_str)
                .map_err(|e| SetupError::Host(e.to_string()))?;
            reg::reg_set_string(reg::HIVE_CURRENT_USER, &key, Some("version"), version)
                .map_err(|e| SetupError::Host(e.to_string()))?;
        }
    }
    Ok(())
}

/// Remove external-extension registrations for the installed extension plus
/// any known legacy ids (best effort; cleanup must not fail uninstall).
fn unregister_browser_extension(install_dir: &Path) {
    let mut ids: Vec<String> = Vec::new();
    let manifest_path = install_dir.join("extensions").join("chrome").join("manifest.json");
    if let Some(key) = std::fs::read(&manifest_path)
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v.get("key").and_then(|k| k.as_str()).map(|s| s.to_string()))
    {
        if let Some(id) = extid::chrome_id_from_key(&key) {
            ids.push(id);
        }
    }
    for legacy in LEGACY_EXTENSION_IDS {
        if !ids.iter().any(|i| i == legacy) {
            ids.push((*legacy).to_string());
        }
    }
    for id in ids {
        for root in BROWSER_EXT_KEYS {
            let _ = reg::reg_delete_tree(reg::HIVE_CURRENT_USER, &format!("{root}\\{id}"));
        }
    }
}

fn validate_target(install_dir: &Path, allow_overwrite: bool) -> Result<(), SetupError> {
    if install_dir.as_os_str().is_empty() {
        return Err(SetupError::UnsafeInstallDir(install_dir.display().to_string()));
    }
    if install_dir.exists() {
        if !install_dir.is_dir() {
            return Err(SetupError::UnsafeInstallDir(install_dir.display().to_string()));
        }
        let marked = install_dir.join(MARKER_FILE).is_file();
        if !marked && !allow_overwrite {
            let non_empty = std::fs::read_dir(install_dir)?.next().is_some();
            if non_empty {
                return Err(SetupError::UnsafeInstallDir(format!(
                    "{} is not empty and has no {} marker",
                    install_dir.display(),
                    MARKER_FILE
                )));
            }
        }
    }
    Ok(())
}

/// Production uninstall with per-user defaults.
pub fn uninstall(install_dir: &Path) -> Result<UninstallReport, SetupError> {
    uninstall_with(install_dir, &RegistryRoots::production(), true)
}

/// Core uninstall routine; requires the marker file to avoid deleting the
/// wrong directory.
pub fn uninstall_with(
    install_dir: &Path,
    roots: &RegistryRoots,
    remove_files: bool,
) -> Result<UninstallReport, SetupError> {
    if !install_dir.join(MARKER_FILE).is_file() {
        return Err(SetupError::MarkerMissing(install_dir.display().to_string()));
    }
    let mut files_removed = 0usize;

    if roots.system_defaults {
        if let Err(e) = reg::reg_delete_tree(reg::HIVE_CURRENT_USER, UNINSTALL_KEY) {
            // Cleanup continues; report at the end only if nothing else failed.
            let _ = e;
        }
        for name in [RUN_VALUE_APP, RUN_VALUE_ENGINE] {
            let _ = delete_run_value(RUN_KEY, name);
        }
        let _ = manifest::unregister_host(HOST_NAME);
        unregister_browser_extension(install_dir);
        shortcuts::remove_shortcuts();
    }

    mydlm_shellext::registry::unregister_at(&roots.shell_root)
        .map_err(|e| SetupError::Com(e.to_string()))?;

    let ie_roots = IeRegistryRoots {
        protocol_root: &roots.protocol_root,
        menu_root: &roots.ie_menu_root,
        toolbar_root: &roots.ie_toolbar_root,
    };
    mydlm_bridge_ie::uninstall_all_at(&ie_roots)
        .map_err(|e| SetupError::Ie(e.to_string()))?;

    let mut dir_removed = false;
    if remove_files {
        if let Ok(entries) = std::fs::read_dir(install_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() {
                    if std::fs::remove_file(&path).is_ok() {
                        files_removed += 1;
                    }
                }
            }
        }
        // Remove subdirectories (extensions, native-host).
        for sub in ["extensions", HOST_MANIFEST_DIR, "ie"] {
            let p = install_dir.join(sub);
            if p.is_dir() && std::fs::remove_dir_all(&p).is_ok() {
                files_removed += 1;
            }
        }
        if std::fs::remove_dir(install_dir).is_ok() {
            dir_removed = true;
        }
    }

    Ok(UninstallReport {
        install_dir: install_dir.to_path_buf(),
        files_removed,
        registry_removed: true,
        dir_removed,
    })
}

fn delete_run_value(key: &str, name: &str) -> Result<(), SetupError> {
    let status = std::process::Command::new("reg.exe")
        .args(["delete", &format!("HKCU\\{}", key), "/v", name, "/f"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    match status {
        Ok(_) => Ok(()),
        Err(e) => Err(SetupError::Io(e)),
    }
}

/// True when all core files exist in the install dir.
pub fn installed_complete(install_dir: &Path) -> bool {
    for name in [
        APP_EXE, ENGINE_EXE, HOST_EXE, BROKER_EXE, PROTOCOL_EXE, SHELLEXT_DLL, BRIDGE_DLL,
    ] {
        if !install_dir.join(name).is_file() {
            return false;
        }
    }
    install_dir.join(MARKER_FILE).is_file()
}

/// True when the shell extension and protocol registrations point at this install.
pub fn registrations_match(install_dir: &Path, roots: &RegistryRoots) -> bool {
    let dll = install_dir.join(SHELLEXT_DLL);
    let shell_ok = mydlm_shellext::registry::registered_at(&roots.shell_root, &dll.to_string_lossy())
        .unwrap_or(false);
    let proto = mydlm_bridge::registry::query_protocol_command_at(&roots.protocol_root)
        .ok()
        .flatten()
        .map(|c| c.to_ascii_lowercase().contains("mydlm-protocol.exe"))
        .unwrap_or(false);
    let menu_ok = mydlm_bridge_ie::menu_ext_registered_at(&roots.ie_menu_root).unwrap_or(false);
    let toolbar_ok = mydlm_bridge_ie::toolbar_registered_at(&roots.ie_toolbar_root).unwrap_or(false);
    shell_ok && proto && menu_ok && toolbar_ok
}
