use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use mydlm_core::DownloadStatus;
use mydlm_engine::{Engine, EngineConfig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Minimal HTTP/1.1 server with HEAD, GET, Range, ETag and optional slow chunks.
struct TestServer {
    addr: SocketAddr,
    requests: Arc<AtomicU64>,
}

async fn start_server(body: Vec<u8>, etag: &str, delay_ms: u64) -> TestServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let body = Arc::new(body);
    let etag = etag.to_string();
    let requests = Arc::new(AtomicU64::new(0));
    let srv = TestServer { addr, requests: requests.clone() };

    let b = body.clone();
    let e = etag.clone();
    let rq = requests.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { break };
            let b = b.clone();
            let e = e.clone();
            let rq = rq.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 2048];
                loop {
                    let n = match sock.read(&mut tmp).await { Ok(0) | Err(_) => return, Ok(n) => n };
                    buf.extend_from_slice(&tmp[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") { break; }
                    if buf.len() > 64 * 1024 { return; }
                }
                rq.fetch_add(1, Ordering::Relaxed);
                let text = String::from_utf8_lossy(&buf);
                let mut lines = text.split("\r\n");
                let req_line = lines.next().unwrap_or("");
                let mut parts = req_line.split_whitespace();
                let method = parts.next().unwrap_or("");
                let mut range: Option<(u64, u64)> = None;
                for l in lines {
                    let lower = l.to_ascii_lowercase();
                    if let Some(v) = lower.strip_prefix("range:") {
                        if let Some(spec) = v.trim().strip_prefix("bytes=") {
                            let mut sp = spec.split('-');
                            let ra = sp.next().and_then(|s| s.parse::<u64>().ok());
                            let rb = sp.next().and_then(|s| s.parse::<u64>().ok());
                            match (ra, rb) {
                                (Some(s), Some(ee)) => range = Some((s, ee)),
                                (Some(s), None) => range = Some((s, b.len() as u64 - 1)),
                                _ => {}
                            }
                        }
                    }
                }
                let total = b.len() as u64;
                let head = if method == "HEAD" {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nAccept-Ranges: bytes\r\nETag: {e}\r\nConnection: close\r\n\r\n"
                    )
                } else if let Some((s, ee)) = range {
                    let s = s.min(total.saturating_sub(1));
                    let ee = ee.min(total - 1);
                    let len = ee - s + 1;
                    format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Length: {len}\r\nContent-Range: bytes {s}-{ee}/{total}\r\nAccept-Ranges: bytes\r\nETag: {e}\r\nConnection: close\r\n\r\n"
                    )
                } else {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nAccept-Ranges: bytes\r\nETag: {e}\r\nConnection: close\r\n\r\n"
                    )
                };
                if sock.write_all(head.as_bytes()).await.is_err() { return; }
                if method == "HEAD" { let _ = sock.shutdown().await; return; }
                let (s, ee) = match range {
                    Some((s, ee)) => (s.min(total - 1), ee.min(total - 1)),
                    None => (0, total - 1),
                };
                let slice = &b[s as usize..=ee as usize];
                for chunk in slice.chunks(32 * 1024) {
                    if sock.write_all(chunk).await.is_err() { return; }
                    if delay_ms > 0 {
                        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    }
                }
                let _ = sock.shutdown().await;
            });
        }
    });

    srv
}

fn test_config(tmp: &std::path::Path) -> EngineConfig {
    EngineConfig {
        download_dir: tmp.join("dl"),
        state_dir: tmp.join("state"),
        concurrency: 2,
        segments: 8,
        proxy: None,
        speed_limit_bps: None,
    }
}

fn make_data(n: usize) -> Vec<u8> {
    (0..n).map(|i| ((i * 31 + 7) % 251) as u8).collect()
}

async fn wait_status(engine: &Engine, id: &str, want: DownloadStatus, timeout: Duration) -> mydlm_core::DownloadJob {
    let start = Instant::now();
    loop {
        if let Ok(job) = engine.get(id) {
            if job.status == want {
                return job;
            }
            if matches!(job.status, DownloadStatus::Failed | DownloadStatus::Cancelled) && want != job.status {
                panic!("job {} failed: {:?}", id, job.error);
            }
        }
        if start.elapsed() > timeout {
            let j = engine.get(id).ok();
            panic!("timeout waiting for {:?}, job = {:?}", want, j);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn segmented_download_completes_and_matches_bytes() {
    let tmp = tempfile::tempdir().unwrap();
    let data = make_data(1_000_000);
    let srv = start_server(data.clone(), "\"v1\"", 0).await;
    let engine = Engine::new(test_config(tmp.path())).unwrap();
    let url = format!("http://{}/file.bin", srv.addr);
    let id = engine.enqueue(url, None, HashMap::new()).unwrap();

    let job = wait_status(&engine, &id, DownloadStatus::Completed, Duration::from_secs(15)).await;
    assert_eq!(job.total_bytes, Some(1_000_000));
    assert_eq!(job.segments.len(), 8);
    assert!(job.segments.iter().all(|s| s.is_complete()));
    assert_eq!(job.etag.as_deref(), Some("\"v1\""));
    let on_disk = std::fs::read(&job.destination).unwrap();
    assert_eq!(on_disk, data);
    // range requests fired in parallel: at least segments + probe requests
    assert!(srv.requests.load(Ordering::Relaxed) >= 9);
}

#[tokio::test]
async fn pause_then_resume_completes_without_corruption() {
    let tmp = tempfile::tempdir().unwrap();
    let data = make_data(2_000_000);
    let srv = start_server(data.clone(), "\"v2\"", 25).await;
    let mut cfg = test_config(tmp.path());
    cfg.segments = 2;
    let engine = Engine::new(cfg).unwrap();
    let url = format!("http://{}/big.bin", srv.addr);
    let id = engine.enqueue(url, None, HashMap::new()).unwrap();

    // Wait until some progress is persisted, then pause.
    let start = Instant::now();
    loop {
        if let Ok(j) = engine.get(&id) {
            if j.bytes_done() > 100_000 || start.elapsed() > Duration::from_secs(10) {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let paused_at_progress = engine.get(&id).unwrap().bytes_done();
    engine.pause(&id).await.unwrap();
    let paused = wait_status(&engine, &id, DownloadStatus::Paused, Duration::from_secs(5)).await;
    assert!(paused.bytes_done() >= paused_at_progress);
    assert!(paused.bytes_done() < 2_000_000);

    engine.resume(&id).unwrap();
    let job = wait_status(&engine, &id, DownloadStatus::Completed, Duration::from_secs(30)).await;
    assert!(job.segments.iter().all(|s| s.is_complete()));
    let on_disk = std::fs::read(&job.destination).unwrap();
    assert_eq!(on_disk, data);
}

#[tokio::test]
async fn etag_change_restarts_from_zero_and_succeeds() {
    let tmp = tempfile::tempdir().unwrap();
    let old_data = make_data(1000);
    let new_data: Vec<u8> = make_data(1500).into_iter().map(|b| b.wrapping_add(1)).collect();
    let srv = start_server(new_data.clone(), "\"new-etag\"", 0).await;
    let engine = Engine::new(test_config(tmp.path())).unwrap();

    // Seed a paused job that claims a different resource version.
    let dest = tmp.path().join("dl").join("stale.bin");
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::write(&dest, &old_data).unwrap();
    let mut job = mydlm_core::DownloadJob {
        id: "job-manual".into(),
        url: format!("http://{}/f.bin", srv.addr),
        destination: dest.to_string_lossy().into_owned(),
        status: DownloadStatus::Paused,
        total_bytes: Some(1000),
        segments: mydlm_core::plan_segments(1000, 4),
        etag: Some("\"old-etag\"".into()),
        last_modified: None,
        headers: HashMap::new(),
        error: None,
    };
    job.segments[0].done = 500;
    engine.state().save(&job).unwrap();

    engine.resume("job-manual").unwrap();
    let done = wait_status(&engine, "job-manual", DownloadStatus::Completed, Duration::from_secs(15)).await;
    assert_eq!(done.etag.as_deref(), Some("\"new-etag\""));
    assert_eq!(done.total_bytes, Some(1500));
    let on_disk = std::fs::read(&done.destination).unwrap();
    assert_eq!(on_disk, new_data);
}

#[tokio::test]
async fn cancel_removes_state_and_partial_file() {
    let tmp = tempfile::tempdir().unwrap();
    let data = make_data(2_000_000);
    let srv = start_server(data, "\"v3\"", 25).await;
    let mut cfg = test_config(tmp.path());
    cfg.segments = 2;
    let engine = Engine::new(cfg).unwrap();
    let url = format!("http://{}/c.bin", srv.addr);
    let id = engine.enqueue(url, None, HashMap::new()).unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let dest: PathBuf = engine.get(&id).unwrap().destination.into();
    engine.cancel(&id).await.unwrap();
    assert!(engine.get(&id).is_err());
    assert!(!dest.exists());

    // resume on a cancelled/missing job is an error
    assert!(engine.resume(&id).is_err());
}

#[tokio::test]
async fn unknown_size_streams_sequentially() {
    let tmp = tempfile::tempdir().unwrap();
    let data = make_data(50_000);
    // server without Content-Length on HEAD and without ranges? Our test server always sends size,
    // so emulate unknown by pointing at a tiny local raw responder.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let body = data.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { break };
            let body = body.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                let _ = sock.read(&mut buf).await;
                // HEAD returns 200 with no length; GET returns 200 with no length (chunked-like close).
                let text = String::from_utf8_lossy(&buf);
                if text.starts_with("HEAD") {
                    let _ = sock.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n").await;
                    let _ = sock.shutdown().await;
                    return;
                }
                // For ranged probe, also respond 200 with no size.
                let _ = sock.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n").await;
                let _ = sock.write_all(&body).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    let engine = Engine::new(test_config(tmp.path())).unwrap();
    let id = engine.enqueue(format!("http://{addr}/stream"), None, HashMap::new()).unwrap();
    let job = wait_status(&engine, &id, DownloadStatus::Completed, Duration::from_secs(15)).await;
    assert_eq!(job.total_bytes, Some(50_000));
    assert_eq!(std::fs::read(&job.destination).unwrap(), data);
}

#[tokio::test]
async fn crash_recovery_marks_inflight_paused_on_restart() {
    let tmp = tempfile::tempdir().unwrap();
    {
        let engine = Engine::new(test_config(tmp.path())).unwrap();
        let mut job = mydlm_core::DownloadJob {
            id: "job-inflight".into(),
            url: "http://127.0.0.1:1/never".into(),
            destination: tmp.path().join("dl").join("x.bin").to_string_lossy().into_owned(),
            status: DownloadStatus::Downloading,
            total_bytes: Some(100),
            segments: mydlm_core::plan_segments(100, 2),
            etag: None,
            last_modified: None,
            headers: HashMap::new(),
            error: None,
        };
        job.segments[0].done = 40;
        engine.state().save(&job).unwrap();
    }
    // Fresh engine over same state dir simulates process restart.
    let engine2 = Engine::new(test_config(tmp.path())).unwrap();
    let job = engine2.get("job-inflight").unwrap();
    assert_eq!(job.status, DownloadStatus::Paused);
    assert_eq!(job.bytes_done(), 40);
}
