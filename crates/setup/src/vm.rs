//! VM verification harness plan for a fresh-machine install.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmStep {
    pub id: String,
    pub title: String,
    pub action: String,
    pub expect: String,
}

/// Ordered acceptance steps matching the Phase 11 done criteria.
pub fn harness_steps() -> Vec<VmStep> {
    let mk = |id: &str, title: &str, action: &str, expect: &str| VmStep {
        id: id.into(),
        title: title.into(),
        action: action.into(),
        expect: expect.into(),
    };
    vec![
        mk(
            "fresh-snapshot",
            "Fresh Windows VM snapshot",
            "Restore clean Windows 10/11 VM snapshot with no prior MyDLM files or registry keys",
            "No %LOCALAPPDATA%\\Programs\\MyDLM and no HKCU\\Software\\Classes\\CLSID\\{6D2B7C41-...}",
        ),
        mk(
            "bundle",
            "Single installer bundle",
            "Copy MyDLM-Setup.exe (iexpress bundle of dist payload + mydlm-setup.exe) into the VM",
            "One executable, no separate runtime dependencies",
        ),
        mk(
            "install",
            "Per-user install",
            "Run MyDLM-Setup.exe install (or mydlm-setup.exe install --source dist)",
            "Files under %LOCALAPPDATA%\\Programs\\MyDLM; install marker present",
        ),
        mk(
            "parity",
            "Parity checklist",
            "Run mydlm-setup.exe parity --install-dir <dir> --json",
            "failed == 0; shell menu, protocol, IE keys, native host manifests verified",
        ),
        mk(
            "engine-button",
            "Start engine + UI",
            "Launch mydlm-engine.exe then mydlm-app.exe",
            "Engine pipe listens, tray icon appears, window renders queue",
        ),
        mk(
            "sniff",
            "Sniff / takeover",
            "Start mydlm-engine.exe, serve a file on localhost, click the browser extension or copy a download URL",
            "Engine queue receives the job (mydlm-host / extension message ok:true)",
        ),
        mk(
            "download",
            "Segmented download",
            "Enqueue http://127.0.0.1:<port>/probe.bin via mydlm-protocol.exe",
            "Completed file SHA-256 equals source bytes",
        ),
        mk(
            "mux",
            "Own mux remux check",
            "Download a test MP4/WebM pair or run the mux crate verification vector via the native host add_youtube path",
            "Output container plays; no ffmpeg/yt-dlp present on the VM",
        ),
        mk(
            "explorer-menu",
            "Explorer context menu",
            "Right-click a file in Explorer -> Download with MyDLM",
            "Context menu entry launches protocol handler and queues the job",
        ),
        mk(
            "uninstall",
            "Uninstall",
            "Run mydlm-setup.exe uninstall --install-dir <dir>",
            "Install dir removed; shell/protocol/IE keys and Run entries removed",
        ),
        mk(
            "driver-optional",
            "Kernel flow sniffer (VM-only)",
            "Build WFP/TDI drivers with WDK, test-sign, install, load, observe flow metadata, unload",
            "Driver loads/unloads clean; flows observed; no URL claims beyond TLS limits",
        ),
    ]
}

/// Emit the harness plan as JSON for tooling/CI consumption.
pub fn steps_json() -> Result<String, serde_json::Error> {
    serde_json::to_string_pretty(&harness_steps())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn harness_covers_done_criteria() {
        let steps = harness_steps();
        let ids: Vec<&str> = steps.iter().map(|s| s.id.as_str()).collect();
        for need in ["install", "sniff", "download", "mux", "explorer-menu", "uninstall"] {
            assert!(ids.contains(&need), "missing step {need}");
        }
        let json = steps_json().unwrap();
        assert!(json.contains("\"id\": \"download\""));
    }
}
