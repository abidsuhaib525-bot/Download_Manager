//! Host integration tests: native-messaging framing, dispatch against a mock
//! engine, and the real extension -> host -> engine named-pipe download chain.

use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use mydlm_host::framing::{read_message, read_payload, write_message};
use mydlm_host::handler::EngineLink;
use mydlm_host::{HostError, NativeHost};

struct MockEngine {
    seen: Arc<Mutex<Vec<Value>>>,
}

impl MockEngine {
    fn new() -> Self {
        Self { seen: Arc::new(Mutex::new(Vec::new())) }
    }
}

impl EngineLink for MockEngine {
    fn request(&mut self, req: &Value) -> Result<Value, String> {
        self.seen.lock().unwrap().push(req.clone());
        Ok(json!({ "ok": true, "id": "job-mock-1" }))
    }
}

#[test]
fn framing_roundtrips_multiple_messages() {
    let dump = json!({ "action": "add_generic", "url": "https://x.test/a.bin", "note": "ünïcode" });
    let ping = json!({ "action": "ping" });
    let mut buf: Vec<u8> = Vec::new();
    write_message(&mut buf, &dump).unwrap();
    write_message(&mut buf, &ping).unwrap();
    let mut cur = Cursor::new(buf);
    assert_eq!(read_message(&mut cur).unwrap().unwrap(), dump);
    assert_eq!(read_message(&mut cur).unwrap().unwrap(), ping);
    assert!(read_message(&mut cur).unwrap().is_none());
}

#[test]
fn framing_rejects_bad_frames() {
    // Zero-length payload.
    let mut zero = Cursor::new(0u32.to_le_bytes().to_vec());
    assert!(matches!(read_payload(&mut zero), Err(HostError::Framing(_))));
    // Oversized length prefix (declared 2 MiB, no body).
    let mut huge = Cursor::new((2u32 * 1024 * 1024).to_le_bytes().to_vec());
    assert!(matches!(read_payload(&mut huge), Err(HostError::Framing(_))));
    // Truncated payload.
    let mut trunc = Cursor::new({
        let mut v = 16u32.to_le_bytes().to_vec();
        v.extend_from_slice(b"short");
        v
    });
    let err = read_payload(&mut trunc).unwrap_err();
    assert!(matches!(err, HostError::Io(_)), "got {err:?}");
    // Empty message on write.
    let mut out = Vec::new();
    assert!(mydlm_host::framing::write_payload(&mut out, &[]).is_err());
}

#[tokio::test]
async fn dispatch_ping_and_add_generic_forwards_enqueue() {
    let host = NativeHost::new(std::env::temp_dir());
    let mut engine = MockEngine::new();

    let pong = host.dispatch(&json!({ "action": "ping" }), &mut engine).await;
    assert_eq!(pong, json!({ "ok": true, "pong": true }));

    let msg = json!({
        "action": "add_generic",
        "url": "https://cdn.test/file.mp4?x=1",
        "destination": r"C:\Users\me\Downloads\MyDLM\file.mp4",
        "headers": { "Referer": "https://site.test/", "Cookie": "a=b", "Skip": 12 }
    });
    let resp = host.dispatch(&msg, &mut engine).await;
    assert_eq!(resp, json!({ "ok": true, "jobId": "job-mock-1" }));

    let seen = engine.seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0]["op"], "enqueue");
    assert_eq!(seen[0]["url"], "https://cdn.test/file.mp4?x=1");
    assert_eq!(seen[0]["destination"], r"C:\Users\me\Downloads\MyDLM\file.mp4");
    assert_eq!(seen[0]["headers"]["Referer"], "https://site.test/");
    assert_eq!(seen[0]["headers"]["Cookie"], "a=b");
    assert!(seen[0]["headers"].get("Skip").is_none(), "non-string header leaked");
}

#[tokio::test]
async fn dispatch_rejects_missing_url_and_unknown_actions() {
    let host = NativeHost::new(std::env::temp_dir());
    let mut engine = MockEngine::new();
    let missing = host.dispatch(&json!({ "action": "add_generic" }), &mut engine).await;
    assert_eq!(missing["ok"], false);
    assert_eq!(missing["error"], "missing url");
    let unknown = host.dispatch(&json!({ "action": "nope" }), &mut engine).await;
    assert_eq!(unknown["ok"], false);
    assert!(unknown["error"].as_str().unwrap().contains("unknown action"));
    let no_page = host.dispatch(&json!({ "action": "add_youtube" }), &mut engine).await;
    assert_eq!(no_page["ok"], false);
    assert_eq!(no_page["error"], "missing pageUrl");
}

// ---------------- real chain: host -> engine pipe -> HTTP download ----------------

struct TestFile {
    body: Vec<u8>,
    url: String,
    _stop: Arc<AtomicBool>,
}

fn serve_file(body: Vec<u8>) -> TestFile {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = stop.clone();
    let total = body.len() as u64;
    let body_for_thread = body.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            if stop_thread.load(Ordering::Relaxed) {
                break;
            }
            let Ok(mut s) = stream else { continue };
            let mut req = Vec::new();
            let mut tmp = [0u8; 1024];
            // Read headers only.
            loop {
                match s.read(&mut tmp) {
                    Ok(0) => break,
                    Ok(n) => {
                        req.extend_from_slice(&tmp[..n]);
                        if req.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                        if req.len() > 64 * 1024 {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let head = String::from_utf8_lossy(&req).to_string();
            let mut lines = head.split("\r\n");
            let request_line = lines.next().unwrap_or("");
            let method = request_line.split_whitespace().next().unwrap_or("");
            let mut range: Option<(u64, u64)> = None;
            for line in lines {
                if let Some((k, v)) = line.split_once(':') {
                    if k.eq_ignore_ascii_case("range") {
                        let v = v.trim().trim_start_matches("bytes=");
                        if let Some((a, b)) = v.split_once('-') {
                            let start: u64 = a.parse().unwrap_or(0);
                            let end: u64 = if b.is_empty() {
                                total.saturating_sub(1)
                            } else {
                                b.parse().unwrap_or(total.saturating_sub(1))
                            };
                            range = Some((start, end.min(total.saturating_sub(1))));
                        }
                    }
                }
            }
            let head_only = method.eq_ignore_ascii_case("HEAD");
            let resp = match range {
                Some((start, end)) if !head_only && start < total => {
                    let slice = &body_for_thread[start as usize..=(end as usize).min(body_for_thread.len() - 1)];
                    format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{end}/{total}\r\nAccept-Ranges: bytes\r\nETag: \"phase5\"\r\nConnection: close\r\n\r\n",
                        slice.len()
                    )
                    .into_bytes()
                    .into_iter()
                    .chain(slice.iter().copied())
                    .collect::<Vec<u8>>()
                }
                _ => format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nAccept-Ranges: bytes\r\nETag: \"phase5\"\r\nConnection: close\r\n\r\n"
                )
                .into_bytes()
                .into_iter()
                .chain(if head_only { Vec::new() } else { body_for_thread.clone() })
                .collect::<Vec<u8>>(),
            };
            let _ = s.write_all(&resp);
            let _ = s.flush();
        }
    });
    TestFile { body, url: format!("http://127.0.0.1:{port}/chain.bin"), _stop: stop }
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn host_to_engine_pipe_download_chain() {
    use mydlm_engine::{Engine, EngineConfig};

    let file = serve_file(b"mydlm phase5 host -> engine chain\n".to_vec());
    let total = file.body.len() as u64;

    let tmp = tempfile::tempdir().unwrap();
    let download_dir = tmp.path().join("downloads");
    let state_dir = tmp.path().join("state");
    std::fs::create_dir_all(&download_dir).unwrap();
    let engine = Engine::new(EngineConfig {
        download_dir: download_dir.clone(),
        state_dir,
        concurrency: 2,
        segments: 4,
        proxy: None,
        speed_limit_bps: None,
    })
    .unwrap();

    let pipe_name = format!(
        r"\\.\pipe\mydlm-host-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let pipe_for_server = pipe_name.clone();
    let server = tokio::spawn(async move {
        mydlm_engine::ipc::serve(engine, &pipe_for_server).await
    });

    let dest = download_dir.join("chain.bin");
    let mut pipe = mydlm_host::EnginePipe::connect_with_retry(
        &pipe_name,
        80,
        std::time::Duration::from_millis(50),
    )
    .expect("connect engine pipe");

    let host = NativeHost::new(download_dir.clone());
    let reply = host
        .dispatch(
            &json!({
                "action": "add_generic",
                "url": file.url,
                "destination": dest.to_string_lossy(),
            }),
            &mut pipe,
        )
        .await;
    assert_eq!(reply["ok"], true, "dispatch reply: {reply}");
    let job_id = reply["jobId"].as_str().unwrap().to_string();
    assert!(job_id.starts_with("job-"), "job id: {job_id}");

    // The destination is preallocated to `total` before segments are written,
    // so poll the persisted job status rather than the file length.
    let mut completed = false;
    for _ in 0..200 {
        let list = pipe.request(&json!({ "op": "list" })).unwrap();
        let done = list["ok"] == true
            && list["jobs"].as_array().is_some_and(|jobs| {
                jobs.iter()
                    .any(|j| j["id"] == job_id && j["status"] == "completed")
            });
        if done {
            completed = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(completed, "download did not complete; file exists: {}", dest.exists());
    assert_eq!(std::fs::metadata(&dest).unwrap().len(), total);
    assert_eq!(std::fs::read(&dest).unwrap(), file.body);

    // list over the same pipe should show the job.
    let list = pipe.request(&json!({ "op": "list" })).unwrap();
    assert_eq!(list["ok"], true);
    assert!(list["jobs"].as_array().unwrap().iter().any(|j| j["id"] == job_id));

    server.abort();
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "live network: downloads a real YouTube video through add_youtube"]
async fn live_add_youtube_download() {
    let tmp = tempfile::tempdir().unwrap();
    let host = NativeHost::new(tmp.path().to_path_buf());
    let mut engine = MockEngine::new();
    let reply = host
        .dispatch(
            &json!({
                "action": "add_youtube",
                "pageUrl": "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
                "itag": 18,
                "destination": tmp.path().to_string_lossy(),
            }),
            &mut engine,
        )
        .await;
    assert_eq!(reply["ok"], true, "live add_youtube: {reply}");
    let file = reply["file"].as_str().unwrap();
    let size = std::fs::metadata(file).unwrap().len();
    assert!(size > 1_000_000, "unexpected size {size}");
    assert!(engine.seen.lock().unwrap().is_empty());
}
