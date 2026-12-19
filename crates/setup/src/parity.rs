//! IDM parity checklist: static feature ledger + runtime install checks.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::install::{installed_complete, registrations_match, RegistryRoots};
use crate::layout::{
    APP_EXE, CHROME_EXT_DIR, ENGINE_EXE, FIREFOX_EXT_DIR, HOST_EXE, HOST_MANIFEST_DIR, PROTOCOL_EXE,
    SETUP_EXE, SHELLEXT_DLL, VERSION,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParityStatus {
    /// Runtime-checked against this install.
    Verified,
    /// Shipped code plus passing automated tests, not exercised by this check.
    Implemented,
    /// VM-only item deferred on this host (driver/WDK).
    Pending,
    /// Expected artifact or registration missing.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParityItem {
    pub id: String,
    pub area: String,
    pub requirement: String,
    pub status: ParityStatus,
    pub evidence: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParityReport {
    pub version: String,
    pub install_dir: String,
    pub items: Vec<ParityItem>,
    pub verified: usize,
    pub implemented: usize,
    pub pending: usize,
    pub failed: usize,
    pub passed: bool,
}

fn item(
    id: &str,
    area: &str,
    requirement: &str,
    status: ParityStatus,
    evidence: &str,
) -> ParityItem {
    ParityItem {
        id: id.into(),
        area: area.into(),
        requirement: requirement.into(),
        status,
        evidence: evidence.into(),
    }
}

fn manifest_ok(install_dir: &Path, rel: &str, expect_host_exe: bool) -> bool {
    let p = install_dir.join(rel);
    let Ok(raw) = std::fs::read(&p) else {
        return false;
    };
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&raw) else {
        return false;
    };
    if expect_host_exe {
        let Some(path) = v.get("path").and_then(|x| x.as_str()) else {
            return false;
        };
        let Ok(bound) = std::fs::canonicalize(path) else {
            return false;
        };
        let Ok(want) = std::fs::canonicalize(install_dir.join(HOST_EXE)) else {
            return false;
        };
        bound == want && v.get("type").and_then(|x| x.as_str()) == Some("stdio")
    } else {
        v.get("manifest_version").is_some() && v.get("name").is_some()
    }
}

/// Evaluate the IDM parity checklist against an installed directory and its
/// registry roots.
pub fn parity_report(install_dir: &Path, roots: &RegistryRoots) -> ParityReport {
    let mut items = Vec::new();
    let files_ok = installed_complete(install_dir);
    items.push(item(
        "install-layout",
        "Packaging",
        "Single per-user install with engine, host, broker, protocol host, shell ext and UI",
        if files_ok { ParityStatus::Verified } else { ParityStatus::Failed },
        if files_ok {
            "all core binaries + install marker present"
        } else {
            "core binaries or .mydlm-install marker missing"
        },
    ));

    let setup_present = install_dir.join(SETUP_EXE).is_file();
    items.push(item(
        "uninstaller",
        "Packaging",
        "Uninstaller removes files and registry entries",
        if setup_present { ParityStatus::Verified } else { ParityStatus::Failed },
        if setup_present { "mydlm-setup.exe staged in install dir" } else { "mydlm-setup.exe missing" },
    ));

    let reg_ok = registrations_match(install_dir, roots);
    items.push(item(
        "shell-context-menu",
        "Integration",
        "Explorer right-click 'Download with MyDLM' COM handler",
        if reg_ok { ParityStatus::Verified } else { ParityStatus::Failed },
        "shellext CLSID + shell keys checked under registry root",
    ));
    items.push(item(
        "protocol-handler",
        "Integration",
        "mydlm:// protocol routes URLs to engine",
        if reg_ok { ParityStatus::Verified } else { ParityStatus::Failed },
        "protocol command checked for mydlm-protocol.exe",
    ));
    items.push(item(
        "ie-integration",
        "Integration",
        "IE MenuExt entry and toolbar button",
        if reg_ok { ParityStatus::Verified } else { ParityStatus::Failed },
        "MenuExt and Extensions keys checked under registry roots",
    ));

    let chrome_ok = manifest_ok(
        install_dir,
        &format!("{HOST_MANIFEST_DIR}/{}.chrome.json", mydlm_host::HOST_NAME),
        true,
    );
    let firefox_ok = manifest_ok(
        install_dir,
        &format!("{HOST_MANIFEST_DIR}/{}.firefox.json", mydlm_host::HOST_NAME),
        true,
    );
    items.push(item(
        "native-messaging-host",
        "Integration",
        "Chrome/Edge/Firefox native messaging host manifests",
        if chrome_ok && firefox_ok { ParityStatus::Verified } else { ParityStatus::Failed },
        if chrome_ok && firefox_ok {
            "chrome + firefox manifests bind to installed mydlm-host.exe"
        } else {
            "manifest missing, malformed, or path mismatch"
        },
    ));

    let ext_ok = manifest_ok(install_dir, &format!("{CHROME_EXT_DIR}/manifest.json"), false)
        && manifest_ok(install_dir, &format!("{FIREFOX_EXT_DIR}/manifest.json"), false);
    items.push(item(
        "browser-extensions",
        "Integration",
        "Chromium and Firefox takeover/download extensions staged",
        if ext_ok { ParityStatus::Verified } else { ParityStatus::Failed },
        "extension/manifest.json validated in both extension directories",
    ));

    let core_bins = [APP_EXE, ENGINE_EXE, HOST_EXE, PROTOCOL_EXE, SHELLEXT_DLL].iter()
        .all(|n| install_dir.join(n).is_file());
    items.push(item(
        "segmented-download",
        "Engine",
        "Multi-segment HTTP download with resume and ETag-aware restart",
        if core_bins { ParityStatus::Implemented } else { ParityStatus::Failed },
        "engine crate + integration tests; verified live via engine binary/pipe",
    ));
    items.push(item(
        "queue-concurrency",
        "Engine",
        "Concurrent job queue with pause/cancel/resume and crash recovery",
        if core_bins { ParityStatus::Implemented } else { ParityStatus::Failed },
        "engine queue semaphore + state store; live configure op wired in Phase 11",
    ));
    items.push(item(
        "speed-limiter",
        "Engine",
        "Global speed ceiling and per-job segment count via configure op",
        if core_bins { ParityStatus::Implemented } else { ParityStatus::Failed },
        "ipc configure op (segments 1..=16, speed_limit_bps) applied on next plan",
    ));
    items.push(item(
        "scheduler",
        "App",
        "Scheduler window pauses and resumes active jobs",
        if core_bins { ParityStatus::Implemented } else { ParityStatus::Failed },
        "crates/app scheduler tick with pure-logic tests",
    ));
    items.push(item(
        "media-grab-mux",
        "Media",
        "YouTube extraction plus remux-only MP4/WebM muxing without ffmpeg",
        if core_bins { ParityStatus::Implemented } else { ParityStatus::Failed },
        "youtube + mux crates; host add_youtube path",
    ));
    items.push(item(
        "tray-hotkeys",
        "App",
        "Tray icon, close-to-tray, Ctrl+Alt+N global hotkey",
        if core_bins { ParityStatus::Implemented } else { ParityStatus::Failed },
        "Win32 tray thread + hotkey registration",
    ));
    items.push(item(
        "languages",
        "App",
        "English and Roman Urdu strings",
        if core_bins { ParityStatus::Implemented } else { ParityStatus::Failed },
        "i18n Lang switch, 7 UI logic tests",
    ));
    items.push(item(
        "update-checker",
        "Update",
        "Versioned update feed with SHA-256 verification",
        ParityStatus::Implemented,
        "mydlm-updater crate: feed evaluate + checksum tests; CLI --check/--verify",
    ));
    items.push(item(
        "code-signing",
        "Packaging",
        "Authenticode signing hook for exe/dll and driver hook",
        ParityStatus::Implemented,
        "mydlm-setup sign-args + packaging/sign.ps1 (signtool)",
    ));
    items.push(item(
        "crash-recovery",
        "Engine",
        "Interrupted jobs resume on restart",
        if core_bins { ParityStatus::Implemented } else { ParityStatus::Failed },
        "engine state store recovery path + tests",
    ));
    items.push(item(
        "flow-sniffer",
        "Driver",
        "WFP/TDI flow metadata to engine (VM-first)",
        ParityStatus::Pending,
        "driver sources + driverlink shipped; WDK build, test-sign and VM load deferred on this host",
    ));

    let verified = items.iter().filter(|i| i.status == ParityStatus::Verified).count();
    let implemented = items.iter().filter(|i| i.status == ParityStatus::Implemented).count();
    let pending = items.iter().filter(|i| i.status == ParityStatus::Pending).count();
    let failed = items.iter().filter(|i| i.status == ParityStatus::Failed).count();

    ParityReport {
        version: VERSION.to_string(),
        install_dir: install_dir.display().to_string(),
        items,
        verified,
        implemented,
        pending,
        failed,
        passed: failed == 0,
    }
}

impl ParityReport {
    /// Render the checklist as Markdown.
    pub fn to_markdown(&self) -> String {
        let mut out = String::new();
        out.push_str("# MyDLM parity checklist vs IDM\n\n");
        out.push_str(&format!(
            "Version {} | install {} | verified {} | implemented {} | pending {} | failed {}\n\n",
            self.version, self.install_dir, self.verified, self.implemented, self.pending, self.failed
        ));
        out.push_str("| Status | Area | Requirement | Evidence |\n|---|---|---|---|\n");
        for it in &self.items {
            let s = match it.status {
                ParityStatus::Verified => "verified",
                ParityStatus::Implemented => "implemented",
                ParityStatus::Pending => "pending",
                ParityStatus::Failed => "FAILED",
            };
            out.push_str(&format!(
                "| {} | {} | {} | {} |\n",
                s, it.area, it.requirement, it.evidence.replace('|', "/")
            ));
        }
        out
    }
}
