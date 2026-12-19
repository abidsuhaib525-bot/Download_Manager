//! Native messaging dispatch: extension JSON message -> engine enqueue or
//! direct YouTube extract+mux download. Testable via the EngineLink trait.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::HostError;

/// Minimal engine interface used by the host dispatch (real impl: EnginePipe;
/// tests substitute a mock).
pub trait EngineLink {
    fn request(&mut self, req: &Value) -> Result<Value, String>;
}

impl EngineLink for crate::pipe::EnginePipe {
    fn request(&mut self, req: &Value) -> Result<Value, String> {
        crate::pipe::EnginePipe::request(self, req).map_err(|e| e.to_string())
    }
}

/// Host configuration. Download dir defaults to the engine's own default.
#[derive(Debug, Clone)]
pub struct NativeHost {
    download_dir: PathBuf,
    guard: mydlm_youtube::download::DownloadGuard,
}

impl NativeHost {
    pub fn new(download_dir: PathBuf) -> Self {
        Self {
            download_dir,
            guard: mydlm_youtube::download::DownloadGuard::default(),
        }
    }

    pub fn with_guard(mut self, guard: mydlm_youtube::download::DownloadGuard) -> Self {
        self.guard = guard;
        self
    }

    pub fn download_dir(&self) -> &Path {
        &self.download_dir
    }

    /// Handle one native message and produce one response value (never panics).
    pub async fn dispatch<E: EngineLink>(&self, msg: &Value, engine: &mut E) -> Value {
        let action = msg.get("action").and_then(|v| v.as_str()).unwrap_or("");
        match action {
            "ping" => json!({ "ok": true, "pong": true }),
            "add_generic" => self.add_generic(msg, engine),
            "add_youtube" => match self.add_youtube(msg).await {
                Ok(v) => v,
                Err(e) => json!({ "ok": false, "error": e }),
            },
            other => json!({ "ok": false, "error": format!("unknown action: {other}") }),
        }
    }

    fn add_generic<E: EngineLink>(&self, msg: &Value, engine: &mut E) -> Value {
        let Some(url) = msg
            .get("url")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
        else {
            return json!({ "ok": false, "error": "missing url" });
        };
        let mut req = json!({ "op": "enqueue", "url": url });
        if let Some(dest) = msg
            .get("destination")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
        {
            req["destination"] = Value::String(dest.to_string());
        }
        if let Some(obj) = msg.get("headers").and_then(|v| v.as_object()) {
            let mut headers = serde_json::Map::new();
            for (k, v) in obj {
                if let Some(s) = v.as_str() {
                    headers.insert(k.clone(), Value::String(s.to_string()));
                }
            }
            req["headers"] = Value::Object(headers);
        }
        match engine.request(&req) {
            Ok(resp) if resp.get("ok").and_then(|v| v.as_bool()) == Some(true) => {
                match resp.get("id").and_then(|v| v.as_str()) {
                    Some(id) => json!({ "ok": true, "jobId": id }),
                    None => json!({ "ok": false, "error": "engine response missing id" }),
                }
            }
            Ok(resp) => json!({
                "ok": false,
                "error": resp.get("error").and_then(|v| v.as_str()).unwrap_or("engine rejected enqueue")
            }),
            Err(e) => json!({ "ok": false, "error": e }),
        }
    }

    async fn add_youtube(&self, msg: &Value) -> Result<Value, String> {
        let page_url = msg
            .get("pageUrl")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| "missing pageUrl".to_string())?;

        // Keep the ANDROID session self-consistent: browser cookies / Chrome UA
        // from the extension are for the WEB origin and make innertube reject
        // the player/download request with HTTP 403. The Android client needs
        // its own UA and no web auth cookies.
        let session = mydlm_youtube::Session::android();

        let mut client =
            mydlm_youtube::YoutubeClient::with_session(session).map_err(|e| e.to_string())?;
        let result = client.extract(page_url).await.map_err(|e| e.to_string())?;

        let itag = msg
            .get("itag")
            .and_then(|v| v.as_u64())
            .and_then(|n| u32::try_from(n).ok());
        let max_height = msg
            .get("maxHeight")
            .or_else(|| msg.get("height"))
            .and_then(|v| v.as_u64())
            .and_then(|n| u32::try_from(n).ok());

        // Determine container extension from the selection we're about to make.
        // A page-derived itag may not exist in the Android format list; fall
        // back to the best Android stream at or below max_height instead of
        // failing the whole download.
        let effective_itag = itag.filter(|tag| result.formats.iter().any(|f| f.itag == *tag));
        let selection = match effective_itag {
            Some(tag) => match result.select_itag(tag) {
                Ok(sel) => sel,
                Err(_) => result.select(max_height).map_err(|e| e.to_string())?,
            },
            None => result.select(max_height).map_err(|e| e.to_string())?,
        };
        let container = selection
            .muxed
            .as_ref()
            .map(|f| f.container.as_str())
            .or_else(|| selection.video.as_ref().map(|f| f.container.as_str()))
            .unwrap_or("mp4");
        let ext = if container.eq_ignore_ascii_case("webm") {
            "webm"
        } else {
            "mp4"
        };

        let out_dir = msg
            .get("destination")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| self.download_dir.clone());
        std::fs::create_dir_all(&out_dir).map_err(|e| format!("create dir: {e}"))?;
        let title = if result.title.trim().is_empty() {
            result.video_id.clone()
        } else {
            result.title.clone()
        };
        let out_path =
            mydlm_fs::resolve_destination(&out_dir, &format!("{title}.{ext}"), false);

        let http = client.http().clone();
        let ua = client.session.user_agent.clone();
        let bytes = match download_selection(
            &http,
            &ua,
            &result,
            effective_itag,
            max_height,
            &out_path,
            &self.guard,
        )
        .await
        {
            Ok(n) => n,
            Err(mydlm_youtube::ExtractorError::Status { status, .. })
                if status == 403 || status == 410 =>
            {
                // URL expired mid-download: refresh once and retry.
                let fresh = client.refresh(&result).await.map_err(|e| e.to_string())?;
                let ua = client.session.user_agent.clone();
                download_selection(&http, &ua, &fresh, effective_itag, max_height, &out_path, &self.guard)
                    .await
                    .map_err(|e| e.to_string())?
            }
            Err(e) => return Err(e.to_string()),
        };

        Ok(json!({
            "ok": true,
            "jobId": format!("yt-{}", result.video_id),
            "file": out_path.to_string_lossy(),
            "bytes": bytes,
        }))
    }
}

async fn download_selection(
    http: &reqwest::Client,
    ua: &str,
    result: &mydlm_youtube::ExtractResult,
    itag: Option<u32>,
    max_height: Option<u32>,
    out_path: &Path,
    guard: &mydlm_youtube::download::DownloadGuard,
) -> Result<u64, mydlm_youtube::ExtractorError> {
    match itag {
        Some(tag) => {
            mydlm_youtube::download::save_itag(http, ua, result, tag, out_path, guard).await
        }
        None => mydlm_youtube::save_selection(http, ua, result, max_height, out_path, guard).await,
    }
}

/// Serve the stdio native-messaging loop against the engine pipe at pipe_name.
pub async fn run_stdio(host: NativeHost, pipe_name: &str) -> Result<(), HostError> {
    let mut engine = crate::pipe::EnginePipe::connect_with_retry(
        pipe_name,
        20,
        std::time::Duration::from_millis(250),
    )?;
    run_stdio_with(host, &mut engine).await
}

/// Serve the stdio native-messaging loop against any engine link (tests use
/// a mock; production uses EnginePipe).
pub async fn run_stdio_with<E: EngineLink>(
    host: NativeHost,
    engine: &mut E,
) -> Result<(), HostError> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut input = stdin.lock();
    let mut output = stdout.lock();
    loop {
        let msg = match crate::framing::read_message(&mut input) {
            Ok(Some(v)) => v,
            Ok(None) => break,
            Err(e) => {
                let _ = crate::framing::write_message(
                    &mut output,
                    &json!({ "ok": false, "error": e.to_string() }),
                );
                break;
            }
        };
        let resp = host.dispatch(&msg, engine).await;
        crate::framing::write_message(&mut output, &resp)?;
    }
    Ok(())
}

/// Convenience header map builder used by callers constructing engine requests.
pub fn header_map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}
