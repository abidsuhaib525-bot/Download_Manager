//! Background engine client: one blocking pipe worker, snapshots into the UI.

use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use mydlm_core::DownloadJob;
use mydlm_host::EnginePipe;
use serde_json::{json, Value};

pub const DEFAULT_PIPE: &str = mydlm_host::DEFAULT_ENGINE_PIPE;
const POLL_INTERVAL: Duration = Duration::from_millis(600);
const RECONNECT_INTERVAL: Duration = Duration::from_millis(2500);

#[derive(Debug)]
pub enum Command {
    Enqueue {
        url: String,
        destination: Option<String>,
        referer: Option<String>,
        cookie: Option<String>,
    },
    Pause(String),
    Resume(String),
    Cancel(String),
    Configure {
        concurrency: u32,
        segments: u32,
        speed_limit_bps: Option<u64>,
        download_dir: String,
    },
    Refresh,
}

#[derive(Debug, Clone)]
pub struct Snapshot {
    pub jobs: Vec<DownloadJob>,
    pub connected: bool,
    pub message: Option<String>,
}

#[derive(Debug)]
pub enum Event {
    Snapshot(Snapshot),
    Toast(String),
}

pub struct EngineClient {
    tx: Sender<Command>,
    events: Receiver<Event>,
}

impl EngineClient {
    pub fn spawn(pipe: Option<String>) -> Self {
        let (cmd_tx, cmd_rx) = channel::<Command>();
        let (evt_tx, evt_rx) = channel::<Event>();
        let pipe_name = pipe
            .or_else(|| std::env::var("MYDLM_ENGINE_PIPE").ok())
            .filter(|p| !p.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_PIPE.to_string());
        let startup_events = evt_tx.clone();
        if let Err(error) = std::thread::Builder::new()
            .name("mydlm-engine-client".into())
            .spawn(move || worker(pipe_name, cmd_rx, evt_tx))
        {
            let _ = startup_events.send(Event::Snapshot(Snapshot {
                jobs: Vec::new(),
                connected: false,
                message: Some(format!("could not start engine client: {error}")),
            }));
        }
        Self { tx: cmd_tx, events: evt_rx }
    }

    pub fn send(&self, cmd: Command) {
        let _ = self.tx.send(cmd);
    }

    /// Drain pending snapshots/toasts without blocking.
    pub fn poll(&self) -> Vec<Event> {
        let mut out = Vec::new();
        loop {
            match self.events.try_recv() {
                Ok(ev) => out.push(ev),
                Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => break,
            }
        }
        out
    }
}

fn request(pipe: &mut EnginePipe, value: &Value) -> Result<Value, String> {
    pipe.request(value).map_err(|e| e.to_string())
}

fn build_enqueue(url: &str, destination: Option<String>, referer: Option<String>, cookie: Option<String>) -> Result<Value, String> {
    let url = url.trim();
    if url.is_empty() {
        return Err("download URL is empty".to_string());
    }
    let supported_scheme = url
        .split_once("://")
        .map(|(scheme, _)| {
            scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
        })
        .unwrap_or(false);
    if !supported_scheme {
        return Err("only http:// and https:// links are supported".to_string());
    }
    let mut headers: HashMap<String, String> = HashMap::new();
    if let Some(referer) = referer.map(|r| r.trim().to_string()).filter(|r| !r.is_empty()) {
        headers.insert("Referer".to_string(), referer);
    }
    if let Some(cookie) = cookie.map(|c| c.trim().to_string()).filter(|c| !c.is_empty()) {
        headers.insert("Cookie".to_string(), cookie);
    }
    let mut req = json!({ "op": "enqueue", "url": url });
    if let Some(dest) = destination.map(|d| d.trim().to_string()).filter(|d| !d.is_empty()) {
        req["destination"] = Value::String(dest);
    }
    if !headers.is_empty() {
        req["headers"] = serde_json::to_value(headers).map_err(|e| e.to_string())?;
    }
    Ok(req)
}

fn decode_snapshot(reply: &Value) -> Result<Vec<DownloadJob>, String> {
    if reply.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(reply
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("engine rejected list")
            .to_string());
    }
    reply
        .get("jobs")
        .and_then(Value::as_array)
        .ok_or_else(|| "engine returned a malformed job list".to_string())?
        .iter()
        .map(|job| serde_json::from_value(job.clone()).map_err(|error| error.to_string()))
        .collect()
}

fn snapshot(pipe: &mut EnginePipe) -> Result<Vec<DownloadJob>, String> {
    let reply = request(pipe, &json!({ "op": "list" }))?;
    decode_snapshot(&reply)
}

fn worker(pipe_name: String, cmd_rx: Receiver<Command>, evt_tx: Sender<Event>) {
    let mut pipe: Option<EnginePipe> = None;
    let mut last_attempt = Instant::now() - RECONNECT_INTERVAL;
    let mut last_poll: Option<Instant> = None;
    let mut last_message: Option<String> = None;
    loop {
        // Commands first, so a UI action is never stuck behind a poll.
        while let Ok(cmd) = cmd_rx.try_recv() {
            // Validate enqueue requests before touching the pipe so bad input
            // reports immediately even while the engine is offline.
            if let Command::Enqueue { url, destination, referer, cookie } = &cmd {
                if let Err(e) = build_enqueue(url, destination.clone(), referer.clone(), cookie.clone()) {
                    let _ = evt_tx.send(Event::Toast(e));
                    continue;
                }
            }
            if pipe.is_none() {
                match EnginePipe::connect_with_retry(&pipe_name, 1, Duration::from_millis(0)) {
                    Ok(p) => pipe = Some(p),
                    Err(e) => {
                        let _ = evt_tx.send(Event::Toast(format!("Engine not reachable: {e}")));
                        continue;
                    }
                }
            }
            let Some(active) = pipe.as_mut() else { continue };
            let result = match cmd {
                Command::Enqueue { url, destination, referer, cookie } => build_enqueue(&url, destination, referer, cookie)
                    .and_then(|req| request(active, &req))
                    .and_then(|reply| {
                        if reply.get("ok").and_then(Value::as_bool) == Some(true) {
                            Ok(())
                        } else {
                            Err(reply
                                .get("error")
                                .and_then(Value::as_str)
                                .unwrap_or("engine rejected download")
                                .to_string())
                        }
                    }),
                Command::Pause(id) => request(active, &json!({ "op": "pause", "id": id })).and_then(ok_only),
                Command::Resume(id) => request(active, &json!({ "op": "resume", "id": id })).and_then(ok_only),
                Command::Cancel(id) => request(active, &json!({ "op": "cancel", "id": id })).and_then(ok_only),
                Command::Configure { concurrency, segments, speed_limit_bps, download_dir } => request(
                    active,
                    &json!({ "op": "configure", "concurrency": concurrency, "segments": segments, "speed_limit_bps": speed_limit_bps, "download_dir": download_dir }),
                )
                .and_then(ok_only),
                Command::Refresh => Ok(()),
            };
            match result {
                Ok(()) => {
                    last_poll = None;
                    last_message = None;
                }
                Err(e) => {
                    let _ = evt_tx.send(Event::Toast(e.clone()));
                    last_message = Some(e);
                    if !ping(active) {
                        pipe = None;
                        last_attempt = Instant::now();
                    }
                }
            }
        }

        if pipe.is_none() && last_attempt.elapsed() >= RECONNECT_INTERVAL {
            last_attempt = Instant::now();
            if let Ok(p) = EnginePipe::connect_with_retry(&pipe_name, 1, Duration::from_millis(0)) {
                pipe = Some(p);
                last_poll = None;
                last_message = None;
            }
        }

        let due = last_poll.map(|t| t.elapsed() >= POLL_INTERVAL).unwrap_or(true);
        if due {
            last_poll = Some(Instant::now());
            if let Some(active) = pipe.as_mut() {
                match snapshot(active) {
                    Ok(jobs) => {
                        let _ = evt_tx.send(Event::Snapshot(Snapshot {
                            jobs,
                            connected: true,
                            message: last_message.clone(),
                        }));
                        last_message = None;
                    }
                    Err(e) => {
                        let _ = evt_tx.send(Event::Snapshot(Snapshot {
                            jobs: Vec::new(),
                            connected: false,
                            message: Some(e),
                        }));
                        pipe = None;
                        last_attempt = Instant::now();
                    }
                }
            } else {
                let _ = evt_tx.send(Event::Snapshot(Snapshot {
                    jobs: Vec::new(),
                    connected: false,
                    message: None,
                }));
            }
        }

        std::thread::sleep(Duration::from_millis(60));
    }
}

fn ok_only(reply: Value) -> Result<(), String> {
    if reply.get("ok").and_then(Value::as_bool) == Some(true) {
        Ok(())
    } else {
        Err(reply
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("engine rejected request")
            .to_string())
    }
}

fn ping(pipe: &mut EnginePipe) -> bool {
    match request(pipe, &json!({ "op": "ping" })) {
        Ok(v) => v.get("ok").and_then(Value::as_bool) == Some(true),
        Err(_) => false,
    }
}

/// Open a downloaded file's folder in Explorer (best-effort).
#[cfg(test)]
mod tests {
    use super::{build_enqueue, decode_snapshot};
    use serde_json::json;

    #[test]
    fn enqueue_url_scheme_is_case_insensitive_but_rejects_other_protocols() {
        let request = build_enqueue(" HTTPS://example.test/file.bin ", None, None, None).unwrap();
        assert_eq!(request["url"], "HTTPS://example.test/file.bin");
        assert!(build_enqueue("ftp://example.test/file.bin", None, None, None).is_err());
        assert!(build_enqueue("https:/example.test/file.bin", None, None, None).is_err());
    }

    #[test]
    fn snapshot_decode_rejects_missing_or_malformed_job_arrays() {
        assert!(decode_snapshot(&json!({ "ok": true })).is_err());
        assert!(decode_snapshot(&json!({ "ok": true, "jobs": [null] })).is_err());
        assert!(decode_snapshot(&json!({ "ok": false, "error": "unavailable" })).is_err());
        assert!(decode_snapshot(&json!({ "ok": true, "jobs": [] })).unwrap().is_empty());
    }
}

pub fn open_folder(path: &str) {
    #[cfg(windows)]
    {
        let parent = std::path::Path::new(path)
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string());
        let _ = std::process::Command::new("explorer.exe").arg(parent).spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = path;
    }
}
