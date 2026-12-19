//! mydlm-broker: privileged broker + medium-integrity launcher.
//!
//! Runs elevated and exposes a small, whitelisted operation set over a local
//! named pipe. The engine and UI run at medium integrity and ask the broker for
//! privileged actions (machine-wide native host registration, launching helper
//! processes at medium IL from an elevated parent).

pub mod framing;
pub mod medium;
pub mod pipe;

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

#[derive(Debug, thiserror::Error)]
pub enum BrokerError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("framing: {0}")]
    Framing(String),
    #[error("pipe: {0}")]
    Pipe(String),
    #[error("win32 error {code}: {op}")]
    Win32 { code: u32, op: &'static str },
    #[error("refused: {0}")]
    Refused(String),
    #[error("unsupported: {0}")]
    Unsupported(&'static str),
}

/// Broker operation whitelist + policy.
#[derive(Debug, Clone, Default)]
pub struct Broker {
    /// When set, spawn_medium only launches executables under this directory.
    allowed_dir: Option<PathBuf>,
}

impl Broker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Lock process launching to executables under dir (canonicalised).
    pub fn with_allowed_dir(mut self, dir: impl AsRef<Path>) -> Self {
        self.allowed_dir = Some(dir.as_ref().to_path_buf());
        self
    }

    pub fn dispatch(&self, req: &Value) -> Value {
        let op = req.get("op").and_then(|v| v.as_str()).unwrap_or("");
        match op {
            "ping" => json!({
                "ok": true,
                "pong": true,
                "integrity": medium::current_integrity().map(|i| i.as_str()).unwrap_or("unknown"),
            }),
            "integrity" => json!({
                "ok": true,
                "integrity": medium::current_integrity().map(|i| i.as_str()).unwrap_or("unknown"),
            }),
            "spawn_medium" => self.spawn_medium(req),
            "register_host" => self.register_host(req),
            other => json!({ "ok": false, "error": format!("unknown op: {other}") }),
        }
    }

    fn spawn_medium(&self, req: &Value) -> Value {
        let Some(exe) = req
            .get("exe")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
        else {
            return json!({ "ok": false, "error": "missing exe" });
        };
        let args: Vec<String> = req
            .get("args")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        if let Some(allowed) = &self.allowed_dir {
            if !self.path_allowed(allowed, Path::new(exe)) {
                return json!({ "ok": false, "error": "exe outside allowed directory" });
            }
        }
        match medium::spawn_medium(exe, &args) {
            Ok(pid) => json!({ "ok": true, "pid": pid }),
            Err(e) => json!({ "ok": false, "error": e.to_string() }),
        }
    }

    fn path_allowed(&self, allowed: &Path, exe: &Path) -> bool {
        let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let a = canon(allowed);
        let e = canon(exe);
        e.starts_with(&a)
    }

    fn register_host(&self, req: &Value) -> Value {
        let Some(manifest) = req
            .get("manifest")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
        else {
            return json!({ "ok": false, "error": "missing manifest" });
        };
        let host_name = req
            .get("host")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(mydlm_host::HOST_NAME);
        let path = Path::new(manifest);
        if !path.is_file() {
            return json!({ "ok": false, "error": "manifest file not found" });
        }
        match register_host_machine(path, host_name) {
            Ok(()) => json!({ "ok": true }),
            Err(e) => json!({ "ok": false, "error": e.to_string() }),
        }
    }
}

fn browser_subkey(host_name: &str) -> [String; 3] {
    [
        format!(r"Software\Google\Chrome\NativeMessagingHosts\{host_name}"),
        format!(r"Software\Microsoft\Edge\NativeMessagingHosts\{host_name}"),
        format!(r"Software\Mozilla\NativeMessagingHosts\{host_name}"),
    ]
}

/// Machine-wide (HKLM) native messaging host registration. Requires the
/// elevated broker; HKCU registration lives in mydlm-host.
pub fn register_host_machine(manifest: &Path, host_name: &str) -> Result<(), BrokerError> {
    let value = manifest
        .to_str()
        .ok_or_else(|| BrokerError::Refused("manifest path is not valid UTF-8".into()))?;
    for key in browser_subkey(host_name) {
        mydlm_host::set_default_value(mydlm_host::HIVE_LOCAL_MACHINE, &key, value).map_err(
            |e| BrokerError::Refused(format!("HKLM {key}: {e}")),
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn dispatch_ping_and_unknown_ops() {
        let broker = Broker::new();
        let pong = broker.dispatch(&json!({ "op": "ping" }));
        assert_eq!(pong["ok"], true);
        assert_eq!(pong["pong"], true);
        assert!(pong["integrity"].as_str().unwrap().len() > 3);
        let unknown = broker.dispatch(&json!({ "op": "elevate_everything" }));
        assert_eq!(unknown["ok"], false);
        assert!(unknown["error"].as_str().unwrap().contains("unknown op"));
        let bad = broker.dispatch(&json!({ "op": "spawn_medium" }));
        assert_eq!(bad["ok"], false);
        assert_eq!(bad["error"], "missing exe");
        let missing = broker.dispatch(&json!({ "op": "register_host", "manifest": r"C:\nope\host.json" }));
        assert_eq!(missing["ok"], false);
        assert_eq!(missing["error"], "manifest file not found");
    }

    #[test]
    fn framing_roundtrips_and_rejects_oversize() {
        let msg = json!({ "op": "ping" });
        let mut buf = Vec::new();
        framing::write_value(&mut buf, &msg).unwrap();
        let mut cur = Cursor::new(buf);
        let payload = framing::read_frame(&mut cur).unwrap().unwrap();
        let decoded: Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(decoded, msg);
        assert!(framing::read_frame(&mut cur).unwrap().is_none());

        let mut big = Cursor::new(((framing::MAX_FRAME_BYTES + 1) as u32).to_le_bytes().to_vec());
        assert!(framing::read_frame(&mut big).is_err());
        let mut zero = Cursor::new(0u32.to_le_bytes().to_vec());
        assert!(framing::read_frame(&mut zero).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn integrity_level_is_reported() {
        let level = medium::current_integrity();
        assert!(level.is_some(), "GetTokenInformation(TokenIntegrityLevel) failed");
        let broker = Broker::new();
        let v = broker.dispatch(&json!({ "op": "integrity" }));
        assert_eq!(v["integrity"], level.unwrap().as_str());
    }

    #[cfg(windows)]
    #[test]
    fn spawn_medium_launches_child() {
        let broker = Broker::new();
        // cmd.exe is present on every supported Windows install.
        let exe = std::env::var("COMSPEC").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".into());
        let v = broker.dispatch(&json!({
            "op": "spawn_medium",
            "exe": exe,
            "args": ["/C", "exit", "0"],
        }));
        assert_eq!(v["ok"], true, "spawn reply: {v}");
        assert!(v["pid"].as_u64().unwrap_or(0) > 0);
    }

    #[cfg(windows)]
    #[test]
    fn spawn_medium_honours_allowed_dir() {
        let dir = std::env::temp_dir().join("mydlm-broker-allow");
        std::fs::create_dir_all(&dir).unwrap();
        let broker = Broker::new().with_allowed_dir(&dir);
        let v = broker.dispatch(&json!({
            "op": "spawn_medium",
            "exe": r"C:\Windows\System32\cmd.exe",
        }));
        assert_eq!(v["ok"], false);
        assert_eq!(v["error"], "exe outside allowed directory");
    }

    #[cfg(windows)]
    #[test]
    fn broker_pipe_ping_roundtrip() {
        let pipe_name = format!(
            r"\\.\pipe\mydlm-broker-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let server_pipe = pipe_name.clone();
        let handle = std::thread::spawn(move || {
            rt.block_on(async move {
                let _ = pipe::serve(&server_pipe, std::sync::Arc::new(Broker::new()), Some(1)).await;
            });
        });
        let mut client = pipe::BrokerClient::connect_with_retry(
            &pipe_name,
            80,
            std::time::Duration::from_millis(25),
        )
        .expect("connect broker pipe");
        let reply = client.request(&json!({ "op": "ping" })).unwrap();
        assert_eq!(reply["ok"], true);
        assert_eq!(reply["pong"], true);
        drop(client);
        handle.join().unwrap();
    }
}
