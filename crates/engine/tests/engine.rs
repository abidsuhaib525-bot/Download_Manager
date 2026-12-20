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
/// It deliberately omits Accept-Ranges while still honoring Range requests.
struct TestServer {
    addr: SocketAddr,
    requests: Arc<AtomicU64>,
}

async fn start_server(body: Vec<u8>, etag: &str, delay_ms: u64) -> TestServer {
    start_server_with_failures(body, etag, delay_ms, 0, 0, 0).await
}

async fn start_server_with_failures(
    body: Vec<u8>,
    etag: &str,
    delay_ms: u64,
    fail_first_gets: u64,
    short_first_gets: u64,
    fail_first_probes: u64,
) -> TestServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let body = Arc::new(body);
    let etag = etag.to_string();
    let requests = Arc::new(AtomicU64::new(0));
    let failures_left = Arc::new(AtomicU64::new(fail_first_gets));
    let short_left = Arc::new(AtomicU64::new(short_first_gets));
    let probe_failures_left = Arc::new(AtomicU64::new(fail_first_probes));
    let srv = TestServer { addr, requests: requests.clone() };

    let b = body.clone();
    let e = etag.clone();
    let rq = requests.clone();
    let failures = failures_left.clone();
    let shorts = short_left.clone();
    let probe_failures = probe_failures_left.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { break };
            let b = b.clone();
            let e = e.clone();
            let rq = rq.clone();
            let failures = failures.clone();
            let shorts = shorts.clone();
            let probe_failures = probe_failures.clone();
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
                let fail_this_probe = method == "GET"
                    && range == Some((0, 0))
                    && probe_failures
                        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |remaining| {
                            (remaining > 0).then(|| remaining - 1)
                        })
                        .is_ok();
                let fail_this_get = method == "GET"
                    && range != Some((0, 0))
                    && failures
                        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |remaining| {
                            (remaining > 0).then(|| remaining - 1)
                        })
                        .is_ok();
                if fail_this_probe || fail_this_get {
                    let _ = sock
                        .write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                    return;
                }
                let total = b.len() as u64;
                let head = if method == "HEAD" {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nETag: {e}\r\nContent-Disposition: attachment; filename=server.bin\r\nConnection: close\r\n\r\n"
                    )
                } else if let Some((s, ee)) = range {
                    let s = s.min(total.saturating_sub(1));
                    let ee = ee.min(total - 1);
                    let len = ee - s + 1;
                    format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Length: {len}\r\nContent-Range: bytes {s}-{ee}/{total}\r\nETag: {e}\r\nContent-Disposition: attachment; filename=server.bin\r\nConnection: close\r\n\r\n"
                    )
                } else {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nETag: {e}\r\nContent-Disposition: attachment; filename=server.bin\r\nConnection: close\r\n\r\n"
                    )
                };
                if sock.write_all(head.as_bytes()).await.is_err() { return; }
                if method == "HEAD" { let _ = sock.shutdown().await; return; }
                let short_this_get = method == "GET"
                    && range != Some((0, 0))
                    && shorts
                        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |remaining| {
                            (remaining > 0).then(|| remaining - 1)
                        })
                        .is_ok();
                let (s, ee) = match range {
                    Some((s, ee)) => (s.min(total - 1), ee.min(total - 1)),
                    None => (0, total - 1),
                };
                let slice = &b[s as usize..=ee as usize];
                if short_this_get {
                    let partial_len = (slice.len() / 2).max(1);
                    let _ = sock.write_all(&slice[..partial_len]).await;
                    let _ = sock.shutdown().await;
                    return;
                }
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

async fn start_non_range_server(
    body: Vec<u8>,
    fail_first_gets: u64,
    short_first_gets: u64,
) -> TestServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let body = Arc::new(body);
    let requests = Arc::new(AtomicU64::new(0));
    let failures_left = Arc::new(AtomicU64::new(fail_first_gets));
    let short_left = Arc::new(AtomicU64::new(short_first_gets));
    let server = TestServer { addr, requests: requests.clone() };
    let request_counter = requests.clone();
    let failures = failures_left.clone();
    let shorts = short_left.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else { break };
            let body = body.clone();
            let request_counter = request_counter.clone();
            let failures = failures.clone();
            let shorts = shorts.clone();
            tokio::spawn(async move {
                let mut request = Vec::new();
                let mut chunk = [0u8; 1024];
                loop {
                    let count = match socket.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(count) => count,
                    };
                    request.extend_from_slice(&chunk[..count]);
                    if request.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                }
                let request_text = String::from_utf8_lossy(&request);
                let method = request_text
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_string();
                let is_range_request = request_text
                    .lines()
                    .any(|line| line.to_ascii_lowercase().starts_with("range:"));
                request_counter.fetch_add(1, Ordering::Relaxed);
                let fail_this_get = method == "GET"
                    && !is_range_request
                    && failures
                        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |remaining| {
                            (remaining > 0).then(|| remaining - 1)
                        })
                        .is_ok();
                if fail_this_get {
                    let _ = socket.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                    return;
                }
                let disposition = if method == "HEAD" {
                    ""
                } else {
                    "Content-Disposition: attachment; filename=single.bin\r\n"
                };
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: \"v1\"\r\n{disposition}Connection: close\r\n\r\n",
                    body.len()
                );
                if socket.write_all(header.as_bytes()).await.is_err() { return; }
                if method != "HEAD" {
                    let short_this_get = !is_range_request
                        && shorts
                        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |remaining| {
                            (remaining > 0).then(|| remaining - 1)
                        })
                        .is_ok();
                    if short_this_get {
                        let partial_len = (body.len() / 2).max(1);
                        let _ = socket.write_all(&body[..partial_len]).await;
                        let _ = socket.shutdown().await;
                        return;
                    }
                    let _ = socket.write_all(&body).await;
                }
                let _ = socket.shutdown().await;
            });
        }
    });
    server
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
async fn empty_file_completes_without_invalid_range_probe() {
    let tmp = tempfile::tempdir().unwrap();
    let srv = start_server(Vec::new(), "\"empty\"", 0).await;
    let engine = Engine::new(test_config(tmp.path())).unwrap();
    let id = engine
        .enqueue(format!("http://{}/empty.bin", srv.addr), None, HashMap::new())
        .unwrap();
    let job = wait_status(&engine, &id, DownloadStatus::Completed, Duration::from_secs(5)).await;
    assert_eq!(job.total_bytes, Some(0));
    assert!(job.segments.is_empty());
    assert_eq!(std::fs::metadata(job.destination).unwrap().len(), 0);
}

#[tokio::test]
async fn known_length_server_without_ranges_uses_sequential_fallback() {
    let tmp = tempfile::tempdir().unwrap();
    let data = make_data(96_000);
    let server = start_non_range_server(data.clone(), 0, 0).await;
    let addr = server.addr;
    let engine = Engine::new(test_config(tmp.path())).unwrap();
    let id = engine
        .enqueue(format!("http://{addr}/single.bin"), None, HashMap::new())
        .unwrap();
    let job = wait_status(&engine, &id, DownloadStatus::Completed, Duration::from_secs(10)).await;
    assert!(job.segments.is_empty());
    assert_eq!(std::path::Path::new(&job.destination).file_name().unwrap(), "single.bin");
    assert_eq!(job.stream_bytes_done, data.len() as u64);
    assert_eq!(std::fs::read(&job.destination).unwrap(), data);
}

#[tokio::test]
async fn retries_transient_sequential_request_errors() {
    let tmp = tempfile::tempdir().unwrap();
    let data = make_data(48_000);
    let server = start_non_range_server(data.clone(), 1, 0).await;
    let engine = Engine::new(test_config(tmp.path())).unwrap();
    let id = engine
        .enqueue(format!("http://{}/single.bin", server.addr), None, HashMap::new())
        .unwrap();
    let job = wait_status(&engine, &id, DownloadStatus::Completed, Duration::from_secs(10)).await;
    assert_eq!(std::fs::read(&job.destination).unwrap(), data);
    assert!(server.requests.load(Ordering::Relaxed) >= 4);
}

#[tokio::test]
async fn restarts_sequential_download_after_a_truncated_body() {
    let tmp = tempfile::tempdir().unwrap();
    let data = make_data(72_000);
    let server = start_non_range_server(data.clone(), 0, 1).await;
    let engine = Engine::new(test_config(tmp.path())).unwrap();
    let id = engine
        .enqueue(format!("http://{}/truncated.bin", server.addr), None, HashMap::new())
        .unwrap();
    let job = wait_status(&engine, &id, DownloadStatus::Completed, Duration::from_secs(10)).await;
    assert_eq!(std::fs::read(&job.destination).unwrap(), data);
    assert_eq!(job.stream_bytes_done, 72_000);
    // HEAD + range probe + truncated GET + full restart GET.
    assert!(server.requests.load(Ordering::Relaxed) >= 4);
}

#[tokio::test]
async fn retries_transient_range_probe_errors_before_selecting_transfer_mode() {
    let tmp = tempfile::tempdir().unwrap();
    let data = make_data(48_000);
    let server = start_server_with_failures(data.clone(), "\"probe-retry\"", 0, 0, 0, 1).await;
    let engine = Engine::new(test_config(tmp.path())).unwrap();
    let id = engine
        .enqueue(format!("http://{}/probe.bin", server.addr), None, HashMap::new())
        .unwrap();
    let job = wait_status(&engine, &id, DownloadStatus::Completed, Duration::from_secs(10)).await;
    assert_eq!(std::fs::read(job.destination).unwrap(), data);
    assert!(server.requests.load(Ordering::Relaxed) >= 4);
}

#[tokio::test]
async fn retries_transient_range_server_errors() {
    let tmp = tempfile::tempdir().unwrap();
    let data = make_data(64_000);
    let srv = start_server_with_failures(data.clone(), "\"retry-v1\"", 0, 1, 0, 0).await;
    let mut config = test_config(tmp.path());
    config.segments = 1;
    let engine = Engine::new(config).unwrap();
    let id = engine
        .enqueue(format!("http://{}/retry.bin", srv.addr), None, HashMap::new())
        .unwrap();
    let job = wait_status(&engine, &id, DownloadStatus::Completed, Duration::from_secs(10)).await;
    assert_eq!(std::fs::read(job.destination).unwrap(), data);
    assert!(srv.requests.load(Ordering::Relaxed) >= 3);
}

#[tokio::test]
async fn retries_short_range_body_from_first_missing_byte() {
    let tmp = tempfile::tempdir().unwrap();
    let data = make_data(64_000);
    let srv = start_server_with_failures(data.clone(), "\"short-v1\"", 0, 0, 1, 0).await;
    let mut config = test_config(tmp.path());
    config.segments = 1;
    let engine = Engine::new(config).unwrap();
    let id = engine
        .enqueue(format!("http://{}/short.bin", srv.addr), None, HashMap::new())
        .unwrap();
    let job = wait_status(&engine, &id, DownloadStatus::Completed, Duration::from_secs(10)).await;
    assert_eq!(std::fs::read(job.destination).unwrap(), data);
    assert!(srv.requests.load(Ordering::Relaxed) >= 4);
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
    assert_eq!(std::path::Path::new(&job.destination).file_name().unwrap(), "server.bin");
    assert_eq!(job.segments.len(), 8);
    assert!(job.segments.iter().all(|s| s.is_complete()));
    assert_eq!(job.etag.as_deref(), Some("\"v1\""));
    let on_disk = std::fs::read(&job.destination).unwrap();
    assert_eq!(on_disk, data);
    // range requests fired in parallel: at least segments + probe requests
    assert!(srv.requests.load(Ordering::Relaxed) >= 9);
}

#[tokio::test]
async fn pausing_a_queued_job_releases_its_waiter_and_resumes_cleanly() {
    let tmp = tempfile::tempdir().unwrap();
    let data = make_data(4_000_000);
    let server = start_server(data.clone(), "\"queued-pause\"", 30).await;
    let mut config = test_config(tmp.path());
    config.concurrency = 1;
    let engine = Engine::new(config).unwrap();
    let first = engine
        .enqueue(format!("http://{}/first.bin", server.addr), None, HashMap::new())
        .unwrap();
    let second = engine
        .enqueue(format!("http://{}/second.bin", server.addr), None, HashMap::new())
        .unwrap();
    wait_status(&engine, &first, DownloadStatus::Downloading, Duration::from_secs(5)).await;
    assert_eq!(engine.get(&second).unwrap().status, DownloadStatus::Queued);
    engine.pause(&second).await.unwrap();
    assert_eq!(engine.get(&second).unwrap().status, DownloadStatus::Paused);
    engine.resume(&second).unwrap();
    let (first_job, second_job) = tokio::join!(
        wait_status(&engine, &first, DownloadStatus::Completed, Duration::from_secs(15)),
        wait_status(&engine, &second, DownloadStatus::Completed, Duration::from_secs(15)),
    );
    assert_eq!(std::fs::read(first_job.destination).unwrap(), data);
    assert_eq!(std::fs::read(second_job.destination).unwrap(), data);
}

#[tokio::test]
async fn cancelling_queued_download_preserves_an_existing_explicit_destination() {
    let tmp = tempfile::tempdir().unwrap();
    let data = make_data(4_000_000);
    let server = start_server(data, "\"queued-cancel\"", 80).await;
    let mut config = test_config(tmp.path());
    config.concurrency = 1;
    let engine = Engine::new(config).unwrap();
    let first = engine
        .enqueue(format!("http://{}/first.bin", server.addr), None, HashMap::new())
        .unwrap();
    let destination = tmp.path().join("pre-existing.bin");
    std::fs::write(&destination, b"keep this file").unwrap();
    let second = engine
        .enqueue(
            format!("http://{}/second.bin", server.addr),
            Some(destination.clone()),
            HashMap::new(),
        )
        .unwrap();
    wait_status(&engine, &first, DownloadStatus::Downloading, Duration::from_secs(5)).await;
    assert_eq!(engine.get(&second).unwrap().status, DownloadStatus::Queued);

    engine.cancel(&second).await.unwrap();
    assert_eq!(std::fs::read(&destination).unwrap(), b"keep this file");
    assert!(engine.get(&second).is_err());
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
        auto_destination: false,
        status: DownloadStatus::Paused,
        total_bytes: Some(1000),
        stream_bytes_done: 0,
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
    assert_eq!(job.stream_bytes_done, 50_000);
    assert_eq!(job.bytes_done(), 50_000);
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
            auto_destination: false,
            status: DownloadStatus::Downloading,
            total_bytes: Some(100),
            stream_bytes_done: 0,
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
