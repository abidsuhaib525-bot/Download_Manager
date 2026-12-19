use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use mydlm_core::{plan_segments, DownloadId, DownloadJob, DownloadStatus, Segment};
use tokio::fs::OpenOptions;
use tokio::io::{AsyncSeekExt, AsyncWriteExt};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::{EngineError, EngineEvent, Inner};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Control {
    Pause,
    Cancel,
    Fail,
}

pub(crate) fn set_control(control: &Mutex<Option<Control>>, c: Control) {
    let mut g = control.lock().unwrap();
    if g.is_none() {
        *g = Some(c);
    }
}

fn get_control(control: &Mutex<Option<Control>>) -> Option<Control> {
    *control.lock().unwrap()
}

struct Probe {
    total: Option<u64>,
    etag: Option<String>,
    last_modified: Option<String>,
}

fn header_str(headers: &reqwest::header::HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string())
}

/// Learn size + validators. HEAD first; fall back to a 1-byte ranged GET.
async fn probe(
    inner: &Inner,
    url: &str,
    headers: &HashMap<String, String>,
) -> Result<Probe, EngineError> {
    let mut hb = inner.client.head(url);
    for (k, v) in headers {
        hb = hb.header(k, v);
    }
    if let Ok(resp) = hb.send().await {
        if resp.status().is_success() {
            let total = resp.content_length().filter(|n| *n > 0);
            let etag = header_str(resp.headers(), "etag");
            let lm = header_str(resp.headers(), "last-modified");
            if total.is_some() {
                return Ok(Probe { total, etag, last_modified: lm });
            }
        }
    }

    let mut rb = inner.client.get(url).header("Range", "bytes=0-0");
    for (k, v) in headers {
        rb = rb.header(k, v);
    }
    let resp = rb.send().await?;
    if !resp.status().is_success() {
        return Err(EngineError::Invalid(format!("probe failed: HTTP {}", resp.status())));
    }
    let etag = header_str(resp.headers(), "etag");
    let lm = header_str(resp.headers(), "last-modified");
    let from_range = resp
        .headers()
        .get("content-range")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.rsplit('/').next())
        .and_then(|n| n.parse::<u64>().ok());
    let total = from_range.or_else(|| {
        if resp.status() == reqwest::StatusCode::OK {
            resp.content_length()
        } else {
            None
        }
    });
    drop(resp);
    Ok(Probe { total, etag, last_modified: lm })
}

fn segments_cover(segments: &[Segment], total: u64) -> bool {
    if segments.is_empty() {
        return false;
    }
    let mut cursor = 0u64;
    for s in segments {
        if s.start != cursor || s.end < s.start {
            return false;
        }
        cursor = s.end + 1;
    }
    cursor == total
}

fn snapshot(job: &mut DownloadJob, atomics: &[Arc<AtomicU64>]) {
    for (seg, a) in job.segments.iter_mut().zip(atomics) {
        let d = a.load(Ordering::Relaxed).min(seg.len());
        seg.done = d;
    }
}

fn set_status(inner: &Inner, job: &mut DownloadJob, st: DownloadStatus, persist: bool) {
    job.status = st;
    if persist {
        let _ = inner.state.save(job);
    }
    let _ = inner.events.send(EngineEvent::State { id: job.id.clone(), status: st });
}

fn cancel_job(inner: &Inner, job: &mut DownloadJob) {
    let _ = inner.state.remove(&job.id);
    let _ = std::fs::remove_file(&job.destination);
    job.status = DownloadStatus::Cancelled;
    let _ = inner.events.send(EngineEvent::State {
        id: job.id.clone(),
        status: DownloadStatus::Cancelled,
    });
}

fn finish_cancelled(
    inner: &Inner,
    job: &mut DownloadJob,
    control: &Mutex<Option<Control>>,
    atomics: Option<&[Arc<AtomicU64>]>,
) {
    if let Some(a) = atomics {
        snapshot(job, a);
    }
    match get_control(control).unwrap_or(Control::Pause) {
        Control::Pause => set_status(inner, job, DownloadStatus::Paused, true),
        Control::Cancel => cancel_job(inner, job),
        Control::Fail => set_status(inner, job, DownloadStatus::Failed, true),
    }
}

pub(crate) async fn run(
    inner: Arc<Inner>,
    id: DownloadId,
    cancel: CancellationToken,
    control: Arc<Mutex<Option<Control>>>,
) {
    let permit = match inner.sem.clone().acquire_owned().await {
        Ok(p) => p,
        Err(_) => return,
    };
    if let Err(e) = run_inner(&inner, &id, &cancel, &control).await {
        if let Ok(mut job) = inner.state.load(&id) {
            job.error = Some(e.to_string());
            set_status(&inner, &mut job, DownloadStatus::Failed, true);
        }
    }
    drop(permit);
}

async fn run_inner(
    inner: &Arc<Inner>,
    id: &str,
    cancel: &CancellationToken,
    control: &Mutex<Option<Control>>,
) -> Result<(), EngineError> {
    let mut job = inner.state.load(id)?;

    if cancel.is_cancelled() {
        finish_cancelled(inner, &mut job, control, None);
        return Ok(());
    }

    set_status(inner, &mut job, DownloadStatus::Connecting, true);

    let probe = match probe(inner, &job.url, &job.headers).await {
        Ok(p) => p,
        Err(e) => {
            if cancel.is_cancelled() {
                finish_cancelled(inner, &mut job, control, None);
                return Ok(());
            }
            job.error = Some(e.to_string());
            set_status(inner, &mut job, DownloadStatus::Failed, true);
            return Ok(());
        }
    };

    if let Some(parent) = std::path::Path::new(&job.destination).parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }

    match probe.total {
        Some(total) => run_known(inner, &mut job, probe, total, cancel, control).await,
        None => run_unknown(inner, &mut job, cancel, control).await,
    }
}

async fn run_known(
    inner: &Arc<Inner>,
    job: &mut DownloadJob,
    probe: Probe,
    total: u64,
    cancel: &CancellationToken,
    control: &Mutex<Option<Control>>,
) -> Result<(), EngineError> {
    // Resume is only valid against the same resource version.
    let mut restart = job.total_bytes.map(|t| t != total).unwrap_or(false);
    if let (Some(old), Some(new)) = (&job.etag, &probe.etag) {
        if old != new {
            restart = true;
        }
    }
    job.total_bytes = Some(total);
    job.etag = probe.etag.clone();
    job.last_modified = probe.last_modified.clone();

    if restart || job.segments.is_empty() || !segments_cover(&job.segments, total) {
        let live_segments = inner.live.lock().unwrap().segments;
        job.segments = plan_segments(total, live_segments);
        job.error = None;
        let f = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&job.destination)
            .await?;
        f.set_len(total).await?;
    } else {
        let f = OpenOptions::new()
            .create(true)
            .write(true)
            .open(&job.destination)
            .await?;
        f.set_len(total).await?;
    }

    set_status(inner, job, DownloadStatus::Downloading, true);

    let atomics: Vec<Arc<AtomicU64>> = job
        .segments
        .iter()
        .map(|s| Arc::new(AtomicU64::new(s.done.min(s.len()))))
        .collect();

    let mut set: JoinSet<Result<(), String>> = JoinSet::new();
    let seg_limit = inner
        .live
        .lock()
        .unwrap()
        .speed_limit_bps
        .map(|b| (b / (job.segments.len().max(1) as u64)).max(1));

    for (seg, atom) in job.segments.iter().zip(&atomics) {
        if seg.is_complete() {
            continue;
        }
        let client = inner.client.clone();
        let url = job.url.clone();
        let headers = job.headers.clone();
        let path = job.destination.clone();
        let start = seg.start + seg.done;
        let end = seg.end;
        let token = cancel.clone();
        let atom = atom.clone();
        set.spawn(async move {
            download_segment(&client, &url, &path, &headers, start, end, &atom, &token, seg_limit)
                .await
        });
    }

    let mut tick = tokio::time::interval(Duration::from_millis(250));
    let mut last_done = job.bytes_done();
    let mut last_time = Instant::now();
    let mut first_error: Option<String> = None;

    loop {
        tokio::select! {
            _ = tick.tick() => {
                snapshot(job, &atomics);
                let done: u64 = job.segments.iter().map(|s| s.done).sum();
                let now = Instant::now();
                let dt = now.duration_since(last_time).as_secs_f64().max(0.001);
                let bps = (done.saturating_sub(last_done) as f64 / dt) as u64;
                last_done = done;
                last_time = now;
                let _ = inner.events.send(EngineEvent::Progress {
                    id: job.id.clone(),
                    bytes_done: done,
                    total_bytes: Some(total),
                    bytes_per_sec: bps,
                });
                let _ = inner.state.save(job);
            }
            res = set.join_next() => {
                match res {
                    None => break,
                    Some(Ok(Ok(()))) => {}
                    Some(Ok(Err(msg))) => {
                        if first_error.is_none() { first_error = Some(msg); }
                        set_control(control, Control::Fail);
                        cancel.cancel();
                    }
                    Some(Err(join)) => {
                        if first_error.is_none() { first_error = Some(format!("task join: {join}")); }
                        set_control(control, Control::Fail);
                        cancel.cancel();
                    }
                }
            }
        }
    }

    snapshot(job, &atomics);
    match get_control(control) {
        Some(Control::Pause) | Some(Control::Cancel) | Some(Control::Fail) => {
            if get_control(control) == Some(Control::Fail) {
                job.error = first_error.or_else(|| job.error.take());
            }
            finish_cancelled(inner, job, control, None);
        }
        None => {
            if job.segments.iter().all(|s| s.is_complete()) {
                let len = tokio::fs::metadata(&job.destination).await.map(|m| m.len()).unwrap_or(0);
                if len == total {
                    set_status(inner, job, DownloadStatus::Completed, true);
                } else {
                    job.error = Some(format!("size mismatch: file {len}, expected {total}"));
                    set_status(inner, job, DownloadStatus::Failed, true);
                }
            } else {
                job.error = Some("download ended with incomplete segments".into());
                set_status(inner, job, DownloadStatus::Failed, true);
            }
        }
    }
    Ok(())
}

/// Server did not expose a size: stream sequentially, no resume, no ranges.
async fn run_unknown(
    inner: &Arc<Inner>,
    job: &mut DownloadJob,
    cancel: &CancellationToken,
    control: &Mutex<Option<Control>>,
) -> Result<(), EngineError> {
    job.total_bytes = None;
    job.segments.clear();

    let f = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&job.destination)
        .await?;
    drop(f);
    set_status(inner, job, DownloadStatus::Downloading, true);

    let mut rb = inner.client.get(&job.url);
    for (k, v) in &job.headers {
        rb = rb.header(k, v);
    }
    let resp = match rb.send().await {
        Ok(r) => r,
        Err(e) => {
            job.error = Some(e.to_string());
            set_status(inner, job, DownloadStatus::Failed, true);
            return Ok(());
        }
    };
    if !resp.status().is_success() {
        job.error = Some(format!("HTTP {}", resp.status()));
        set_status(inner, job, DownloadStatus::Failed, true);
        return Ok(());
    }

    let mut stream = resp.bytes_stream();
    let mut file = OpenOptions::new().write(true).open(&job.destination).await?;
    let done = Arc::new(AtomicU64::new(0));
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    let mut last_done = 0u64;
    let mut last_time = Instant::now();

    loop {
        tokio::select! {
            _ = tick.tick() => {
                let d = done.load(Ordering::Relaxed);
                let now = Instant::now();
                let dt = now.duration_since(last_time).as_secs_f64().max(0.001);
                let bps = (d.saturating_sub(last_done) as f64 / dt) as u64;
                last_done = d;
                last_time = now;
                let _ = inner.events.send(EngineEvent::Progress {
                    id: job.id.clone(),
                    bytes_done: d,
                    total_bytes: None,
                    bytes_per_sec: bps,
                });
            }
            _ = cancel.cancelled() => {
                let _ = file.flush().await;
                finish_cancelled(inner, job, control, None);
                return Ok(());
            }
            chunk = stream.next() => {
                match chunk {
                    None => break,
                    Some(Err(e)) => {
                        job.error = Some(e.to_string());
                        set_status(inner, job, DownloadStatus::Failed, true);
                        return Ok(());
                    }
                    Some(Ok(bytes)) => {
                        if !bytes.is_empty() {
                            file.write_all(&bytes).await?;
                            done.fetch_add(bytes.len() as u64, Ordering::Relaxed);
                        }
                    }
                }
            }
        }
    }

    file.flush().await?;
    job.total_bytes = Some(done.load(Ordering::Relaxed));
    set_status(inner, job, DownloadStatus::Completed, true);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn download_segment(
    client: &reqwest::Client,
    url: &str,
    path: &str,
    headers: &HashMap<String, String>,
    start: u64,
    end: u64,
    atom: &AtomicU64,
    cancel: &CancellationToken,
    limit_bps: Option<u64>,
) -> Result<(), String> {
    let mut req = client.get(url).header("Range", format!("bytes={start}-{end}"));
    for (k, v) in headers {
        req = req.header(k, v);
    }
    let resp = req.send().await.map_err(|e| format!("request: {e}"))?;
    if resp.status() != reqwest::StatusCode::PARTIAL_CONTENT && !resp.status().is_success() {
        return Err(format!("range {start}-{end}: HTTP {}", resp.status()));
    }
    let mut file = OpenOptions::new()
        .write(true)
        .open(path)
        .await
        .map_err(|e| format!("open: {e}"))?;
    file.seek(std::io::SeekFrom::Start(start))
        .await
        .map_err(|e| format!("seek: {e}"))?;

    let mut stream = resp.bytes_stream();
    let mut written: u64 = 0;
    let mut started = Instant::now();
    let range_len = end - start + 1;

    loop {
        if cancel.is_cancelled() {
            let _ = file.flush().await;
            return Ok(());
        }
        let next = tokio::select! {
            _ = cancel.cancelled() => {
                let _ = file.flush().await;
                return Ok(());
            }
            n = stream.next() => n,
        };
        let Some(chunk) = next else { break };
        let chunk = chunk.map_err(|e| format!("stream: {e}"))?;
        if chunk.is_empty() {
            continue;
        }
        let remaining = range_len.saturating_sub(written);
        if remaining == 0 {
            break;
        }
        let take = (chunk.len() as u64).min(remaining) as usize;
        file.write_all(&chunk[..take])
            .await
            .map_err(|e| format!("write: {e}"))?;
        written += take as u64;
        atom.fetch_add(take as u64, Ordering::Relaxed);

        if let Some(limit) = limit_bps {
            if limit > 0 {
                if started.elapsed() > Duration::from_secs(5) {
                    started = Instant::now();
                    // keep pacing relative to bytes written in this window
                }
                let expected = Duration::from_secs_f64(written as f64 / limit as f64);
                let elapsed = started.elapsed();
                if expected > elapsed {
                    let sleep_for = expected - elapsed;
                    tokio::select! {
                        _ = cancel.cancelled() => {
                            let _ = file.flush().await;
                            return Ok(());
                        }
                        _ = tokio::time::sleep(sleep_for) => {}
                    }
                }
            }
        }
    }
    file.flush().await.map_err(|e| format!("flush: {e}"))?;
    Ok(())
}
