//! Installed file layout and component inventory.

use std::path::{Path, PathBuf};

use crate::install::SetupError;

pub const VERSION: &str = "1.0.0";

pub const APP_EXE: &str = "mydlm-app.exe";
pub const ENGINE_EXE: &str = "mydlm-engine.exe";
pub const HOST_EXE: &str = "mydlm-host.exe";
pub const BROKER_EXE: &str = "mydlm-broker.exe";
pub const PROTOCOL_EXE: &str = "mydlm-protocol.exe";
pub const SHELLEXT_DLL: &str = "mydlm_shellext.dll";
pub const BRIDGE_DLL: &str = "mydlm_bridge.dll";
pub const SETUP_EXE: &str = "mydlm-setup.exe";
pub const UPDATER_EXE: &str = "mydlm-updater.exe";

/// Required payload files shipped next to the installer.
pub fn expected_files() -> &'static [&'static str] {
    &[
        APP_EXE,
        ENGINE_EXE,
        HOST_EXE,
        BROKER_EXE,
        PROTOCOL_EXE,
        SHELLEXT_DLL,
        BRIDGE_DLL,
        UPDATER_EXE,
        CHROME_CRX,
    ]
}

pub const CHROME_EXT_DIR: &str = "extensions/chrome";
pub const CHROME_CRX: &str = "mydlm-chrome.crx";
pub const FIREFOX_EXT_DIR: &str = "extensions/firefox";
pub const HOST_MANIFEST_DIR: &str = "native-host";
pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const RUN_VALUE_ENGINE: &str = "MyDLM Engine";
pub const RUN_VALUE_APP: &str = "MyDLM";
pub const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\MyDLM";

/// Source staging directory (dist/ or the installer's own directory).
#[derive(Debug, Clone)]
pub struct InstallSource {
    pub root: PathBuf,
    pub extension_ids: Vec<String>,
}

impl InstallSource {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into(), extension_ids: Vec::new() }
    }

    pub fn with_extension_ids(mut self, ids: Vec<String>) -> Self {
        self.extension_ids = ids;
        self
    }

    /// Validate required payload binaries exist before touching the target.
    pub fn validate(&self) -> Result<(), SetupError> {
        for name in expected_files() {
            let p = self.root.join(name);
            if !p.is_file() {
                return Err(SetupError::MissingFile(p.display().to_string()));
            }
        }
        for dir in [CHROME_EXT_DIR, FIREFOX_EXT_DIR] {
            let p = self.root.join(dir).join("manifest.json");
            if !p.is_file() {
                return Err(SetupError::MissingFile(p.display().to_string()));
            }
        }
        Ok(())
    }

    /// Collect every payload file (relative path) to copy.
    pub fn payload_files(&self) -> Result<Vec<PathBuf>, SetupError> {
        let mut out = Vec::new();
        collect_rel(&self.root, &self.root, &mut out)?;
        out.sort();
        if out.is_empty() {
            return Err(SetupError::MissingFile(self.root.display().to_string()));
        }
        Ok(out)
    }
}

fn collect_rel(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), SetupError> {
    const MAX_FILES: usize = 4096;
    if out.len() > MAX_FILES {
        return Err(SetupError::TooManyFiles);
    }
    for entry in std::fs::read_dir(dir)?.flatten() {
        let p = entry.path();
        let ft = entry.file_type()?;
        if ft.is_dir() {
            collect_rel(root, &p, out)?;
        } else if ft.is_file() {
            let rel = p.strip_prefix(root).map_err(|_| SetupError::BadPath(p.clone()))?;
            out.push(rel.to_path_buf());
        }
    }
    Ok(())
}

/// Default per-user install directory: %LOCALAPPDATA%\Programs\MyDLM.
pub fn default_install_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("Programs").join("MyDLM")
}
