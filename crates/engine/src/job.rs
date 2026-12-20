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

const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const REQUEST_HEADER_TIMEOUT: Duration = Duration::from_secs(30);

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
    suggested_filename: Option<String>,
    range_supported: bool,
}

fn header_str(headers: &reqwest::header::HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string())
}

/// Parse the declared Content-Length header.
///
/// `reqwest::Response::content_length()` reports the body size hint, which is
/// `0` for a HEAD response even when the server advertised a Content-Length.
fn declared_content_length(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    headers
        .get(reqwest::header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
}

fn disposition_parameters(value: &str) -> Option<Vec<&str>> {
    let mut parameters = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    let mut escaped = false;
    for (index, character) in value.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match character {
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            ';' if !quoted => {
                parameters.push(&value[start..index]);
                start = index + character.len_utf8();
            }
            _ => {}
        }
    }
    if quoted || escaped {
        return None;
    }
    parameters.push(&value[start..]);
    Some(parameters)
}

fn disposition_parameter_value(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if let Some(quoted) = raw.strip_prefix('"') {
        let quoted = quoted.strip_suffix('"')?;
        let mut value = String::with_capacity(quoted.len());
        let mut escaped = false;
        for character in quoted.chars() {
            if escaped {
                value.push(character);
                escaped = false;
            } else {
                match character {
                    '\\' => escaped = true,
                    '"' => return None,
                    _ => value.push(character),
                }
            }
        }
        if escaped {
            return None;
        }
        Some(value)
    } else if raw.contains('"') {
        None
    } else {
        Some(raw.to_string())
    }
}

/// Decode an RFC 5987 extended parameter value (`charset'language'value`).
fn decode_extended_parameter(raw: &str) -> Option<String> {
    let (charset, rest) = raw.split_once('\'')?;
    let (_language, value) = rest.split_once('\'')?;
    let charset = charset.trim();
    if charset.eq_ignore_ascii_case("utf-8") {
        percent_decode(value)
    } else {
        None
    }
}

fn content_disposition_filename(value: &str) -> Option<String> {
    let mut plain = None;
    let mut encoded = None;
    for parameter in disposition_parameters(value)?.into_iter().skip(1) {
        let Some((key, raw)) = parameter.trim().split_once('=') else {
            continue;
        };
        let raw = disposition_parameter_value(raw)?;
        if key.trim().eq_ignore_ascii_case("filename*") {
            encoded = decode_extended_parameter(&raw);
        } else if key.trim().eq_ignore_ascii_case("filename") {
            plain = Some(raw);
        }
    }
    encoded.or(plain).filter(|name| !name.trim().is_empty())
}

pub(crate) fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn suggested_filename(headers: &reqwest::header::HeaderMap) -> Option<String> {
    header_str(headers, "content-disposition")
        .as_deref()
        .and_then(content_disposition_filename)
}

async fn send_range_probe(
    inner: &Inner,
    url: &str,
    headers: &HashMap<String, String>,
    cancel: &CancellationToken,
) -> Result<reqwest::Response, EngineError> {
    const MAX_ATTEMPTS: u32 = 4;
    for attempt in 0..MAX_ATTEMPTS {
        let mut request = inner.client.get(url).header("Range", "bytes=0-0");
        for (name, value) in headers {
            request = request.header(name, value);
        }
        let result = tokio::select! {
            _ = cancel.cancelled() => return Err(EngineError::Invalid("cancelled".into())),
            result = tokio::time::timeout(REQUEST_HEADER_TIMEOUT, request.send()) => result,
        };
        let wait = match result {
            Ok(Ok(response)) if response.status().is_success() => return Ok(response),
            Ok(Ok(response)) => {
                let status = response.status();
                if attempt + 1 == MAX_ATTEMPTS
                    || !(status == reqwest::StatusCode::REQUEST_TIMEOUT
                        || status == reqwest::StatusCode::TOO_MANY_REQUESTS
                        || status.is_server_error())
                {
                    return Err(EngineError::Invalid(format!("probe failed: HTTP {status}")));
                }
                retry_delay(response.headers(), attempt)
            }
            Ok(Err(error)) if attempt + 1 == MAX_ATTEMPTS => return Err(error.into()),
            Err(_) if attempt + 1 == MAX_ATTEMPTS => {
                return Err(EngineError::Invalid("range probe request timed out".into()));
            }
            Ok(Err(_)) | Err(_) => {
                Duration::from_millis(250u64.saturating_mul(1u64 << attempt))
            }
        };
        tokio::select! {
            _ = cancel.cancelled() => return Err(EngineError::Invalid("cancelled".into())),
            _ = tokio::time::sleep(wait) => {}
        }
    }
    Err(EngineError::Invalid("range probe failed after retries".into()))
}

/// Learn size + validators. HEAD first; fall back to a 1-byte ranged GET.
async fn probe(
    inner: &Inner,
    url: &str,
    headers: &HashMap<String, String>,
    cancel: &CancellationToken,
) -> Result<Probe, EngineError> {
    let mut hb = inner.client.head(url);
    for (k, v) in headers {
        hb = hb.header(k, v);
    }
    let head_result = tokio::select! {
        _ = cancel.cancelled() => return Err(EngineError::Invalid("cancelled".into())),
        result = tokio::time::timeout(REQUEST_HEADER_TIMEOUT, hb.send()) => result,
    };
    let mut head_total = None;
    let mut head_etag = None;
    let mut head_modified = None;
    let mut head_filename = None;
    if let Ok(Ok(resp)) = head_result {
        if resp.status().is_success() {
            head_total = declared_content_length(resp.headers());
            head_etag = header_str(resp.headers(), "etag");
            head_modified = header_str(resp.headers(), "last-modified");
            head_filename = suggested_filename(resp.headers());
            let ranges = header_str(resp.headers(), "accept-ranges")
                .map(|value| value.trim().eq_ignore_ascii_case("bytes"));
            // A missing Accept-Ranges header is not proof that ranges are
            // unsupported. Verify with a real range request before falling back.
            if !should_probe_ranges(head_total, ranges) {
                return Ok(Probe {
                    total: head_total,
                    etag: head_etag,
                    last_modified: head_modified,
                    suggested_filename: head_filename,
                    range_supported: head_total == Some(0),
                });
            }
        }
    }

    let resp = send_range_probe(inner, url, headers, cancel).await?;
    let range_total = if resp.status() == reqwest::StatusCode::PARTIAL_CONTENT {
        resp.headers()
            .get("content-range")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| content_range_total(value, 0, 0))
    } else {
        None
    };
    let range_supported = range_total.is_some();
    let etag = header_str(resp.headers(), "etag").or(head_etag);
    let lm = header_str(resp.headers(), "last-modified").or(head_modified);
    let filename = suggested_filename(resp.headers()).or(head_filename);
    let total = range_total
        .or_else(|| {
            if resp.status() == reqwest::StatusCode::OK {
                declared_content_length(resp.headers()).or_else(|| resp.content_length())
            } else {
                None
            }
        })
        .or(head_total);
    drop(resp);
    Ok(Probe { total, etag, last_modified: lm, suggested_filename: filename, range_supported })
}

fn should_probe_ranges(total: Option<u64>, advertised_ranges: Option<bool>) -> bool {
    total != Some(0) && advertised_ranges != Some(false)
}

fn additional_space_required(total: u64, existing_len: u64, restart: bool) -> u64 {
    if restart {
        total
    } else {
        total.saturating_sub(existing_len)
    }
}

fn validators_changed(
    old_etag: Option<&str>,
    old_modified: Option<&str>,
    new_etag: Option<&str>,
    new_modified: Option<&str>,
    has_partial_data: bool,
) -> bool {
    fn strong(etag: Option<&str>) -> Option<&str> {
        etag.filter(|value| !value.trim_start().starts_with("W/"))
    }
    match (strong(old_etag), strong(new_etag)) {
        (Some(old), Some(new)) => old != new,
        (Some(_), None) | (None, Some(_)) => true,
        (None, None) => match (old_modified, new_modified) {
            (Some(old), Some(new)) => old != new,
            (Some(_), None) | (None, Some(_)) => true,
            (None, None) => has_partial_data,
        },
    }
}

fn segment_bytes_done(segments: &[Segment]) -> u64 {
    segments.iter().fold(0u64, |done, segment| {
        done.saturating_add(segment.done.min(segment.len()))
    })
}

fn segments_cover(segments: &[Segment], total: u64) -> bool {
    if segments.is_empty() {
        return false;
    }
    let mut cursor = 0u64;
    for (index, s) in segments.iter().enumerate() {
        if usize::try_from(s.index).ok() != Some(index)
            || s.start != cursor
            || s.end < s.start
            || s.done > s.len()
        {
            return false;
        }
        let Some(next) = s.end.checked_add(1) else {
            return false;
        };
        cursor = next;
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

pub(crate) fn cancel_persisted(inner: &Inner, job: &mut DownloadJob) -> Result<(), EngineError> {
    // A queued/connecting job has not opened its destination yet. Removing it
    // here could delete a pre-existing file selected as an explicit destination.
    let remove_destination = matches!(job.status, DownloadStatus::Downloading | DownloadStatus::Muxing)
        || !job.segments.is_empty()
        || job.bytes_done() > 0;
    // Remove state first: if file deletion fails, don't leave a stale progress
    // record that could later resume against a missing or partially removed file.
    inner.state.remove(&job.id)?;
    if remove_destination {
        match std::fs::remove_file(&job.destination) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                job.status = DownloadStatus::Failed;
                job.total_bytes = None;
                job.stream_bytes_done = 0;
                job.segments.clear();
                job.etag = None;
                job.last_modified = None;
                job.error = Some(format!("cancel cleanup failed: {error}"));
                if let Err(state_error) = inner.state.save(job) {
                    return Err(EngineError::Invalid(format!(
                        "cancel cleanup failed: {error}; could not restore job state: {state_error}"
                    )));
                }
                return Err(error.into());
            }
        }
    }
    job.status = DownloadStatus::Cancelled;
    let _ = inner.events.send(EngineEvent::State {
        id: job.id.clone(),
        status: DownloadStatus::Cancelled,
    });
    Ok(())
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
        Control::Cancel => {
            if let Err(error) = cancel_persisted(inner, job) {
                job.error = Some(format!("cancel cleanup failed: {error}"));
                set_status(inner, job, DownloadStatus::Failed, true);
            }
        }
        Control::Fail => set_status(inner, job, DownloadStatus::Failed, true),
    }
}

pub(crate) async fn run(
    inner: Arc<Inner>,
    id: DownloadId,
    cancel: CancellationToken,
    control: Arc<Mutex<Option<Control>>>,
) {
    let permit = tokio::select! {
        _ = cancel.cancelled() => {
            if let Ok(mut job) = inner.state.load(&id) {
                finish_cancelled(&inner, &mut job, &control, None);
            }
            return;
        }
        permit = inner.limiter.acquire() => permit,
    };
    if let Err(e) = run_inner(&inner, &id, &cancel, &control).await {
        if let Ok(mut job) = inner.state.load(&id) {
            if cancel.is_cancelled() {
                finish_cancelled(&inner, &mut job, &control, None);
            } else {
                job.error = Some(e.to_string());
                set_status(&inner, &mut job, DownloadStatus::Failed, true);
            }
        }
    }
    drop(permit);
}

pub(crate) fn ensure_regular_destination(path: &std::path::Path) -> Result<(), EngineError> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() => Ok(()),
        Ok(_) => Err(EngineError::Invalid(format!(
            "destination is not a regular file: {}",
            path.display()
        ))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn apply_suggested_filename(
    inner: &Inner,
    job: &mut DownloadJob,
    suggested: &str,
) -> Result<(), EngineError> {
    if !job.auto_destination {
        return Ok(());
    }
    let safe = mydlm_fs::sanitize_filename(suggested);
    if safe.is_empty() {
        return Ok(());
    }
    let old_path = std::path::PathBuf::from(&job.destination);
    ensure_regular_destination(&old_path)?;
    if old_path.file_name().and_then(|name| name.to_str()) == Some(safe.as_str()) {
        return Ok(());
    }

    let _lifecycle_guard = inner.lifecycle_lock.lock().unwrap();
    let reserved: Vec<String> = inner
        .state
        .list()?
        .into_iter()
        .filter(|other| other.id != job.id)
        .map(|other| other.destination)
        .collect();
    let download_dir = old_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| inner.download_dir.lock().unwrap().clone());
    let new_path = crate::unique_default_destination(&download_dir, &safe, &reserved);
    if std::fs::symlink_metadata(&old_path).is_ok() {
        mydlm_fs::atomic_move(&old_path, &new_path)
            .map_err(|e| EngineError::Invalid(format!("could not apply server filename: {e}")))?;
    }
    job.destination = new_path.to_string_lossy().into_owned();
    inner.state.save(job)?;
    Ok(())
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

    let probe = match probe(inner, &job.url, &job.headers, cancel).await {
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

    if let Some(filename) = probe.suggested_filename.as_deref() {
        apply_suggested_filename(inner, &mut job, filename)?;
    }

    if let Some(parent) = std::path::Path::new(&job.destination).parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }

    match (probe.total, probe.range_supported) {
        (Some(total), true) => run_known(inner, &mut job, probe, total, cancel, control).await,
        (Some(total), false) => run_sequential(inner, &mut job, Some(total), cancel, control).await,
        (None, _) => run_sequential(inner, &mut job, None, cancel, control).await,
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
    // Resume is only valid against the same resource version. If a stored
    // validator disappears (or a new one appears), restart rather than risk
    // assembling ranges from different representations.
    let has_partial_data = job.segments.iter().any(|segment| segment.done > 0);
    let restart = job.total_bytes.map(|t| t != total).unwrap_or(false)
        || validators_changed(
            job.etag.as_deref(),
            job.last_modified.as_deref(),
            probe.etag.as_deref(),
            probe.last_modified.as_deref(),
            has_partial_data,
        );
    if let Some(destination) = std::path::Path::new(&job.destination)
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(destination)?;
    }
    ensure_regular_destination(std::path::Path::new(&job.destination))?;
    let existing_len = std::fs::metadata(&job.destination).map(|metadata| metadata.len()).unwrap_or(0);
    let destination_path = std::path::Path::new(&job.destination);
    let space_probe = destination_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    let additional_space = additional_space_required(total, existing_len, restart);
    mydlm_fs::ensure_space(space_probe, additional_space, 0)
    .map_err(|error| EngineError::Invalid(format!("not enough disk space for download: {error}")))?;

    job.total_bytes = Some(total);
    // Known-length transfers track progress exclusively in the segment list.
    // Clear any legacy sequential counter before rendering or checkpointing.
    job.stream_bytes_done = 0;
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

    if total == 0 {
        job.stream_bytes_done = 0;
        set_status(inner, job, DownloadStatus::Completed, true);
        return Ok(());
    }
    set_status(inner, job, DownloadStatus::Downloading, true);

    let atomics: Vec<Arc<AtomicU64>> = job
        .segments
        .iter()
        .map(|s| Arc::new(AtomicU64::new(s.done.min(s.len()))))
        .collect();

    let if_range = probe
        .etag
        .as_deref()
        .filter(|etag| !etag.trim_start().starts_with("W/"))
        .or(probe.last_modified.as_deref())
        .map(str::to_owned);
    let mut set: JoinSet<Result<(), String>> = JoinSet::new();

    for (seg, atom) in job.segments.iter().zip(&atomics) {
        if seg.is_complete() {
            continue;
        }
        let inner = inner.clone();
        let client = inner.client.clone();
        let url = job.url.clone();
        let headers = job.headers.clone();
        let path = job.destination.clone();
        let segment_start = seg.start;
        let end = seg.end;
        let token = cancel.clone();
        let atom = atom.clone();
        let if_range = if_range.clone();
        set.spawn(async move {
            download_segment(
                &inner,
                &client,
                &url,
                &path,
                &headers,
                segment_start,
                end,
                total,
                if_range.as_deref(),
                &atom,
                &token,
            )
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
                let done = segment_bytes_done(&job.segments);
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

fn report_sequential_progress(
    inner: &Inner,
    job: &mut DownloadJob,
    done: u64,
    total: Option<u64>,
    last_done: &mut u64,
    last_time: &mut Instant,
) {
    job.stream_bytes_done = done;
    let now = Instant::now();
    let dt = now.duration_since(*last_time).as_secs_f64().max(0.001);
    let bps = done.saturating_sub(*last_done) as f64 / dt;
    *last_done = done;
    *last_time = now;
    let _ = inner.events.send(EngineEvent::Progress {
        id: job.id.clone(),
        bytes_done: done,
        total_bytes: total,
        bytes_per_sec: bps as u64,
    });
    let _ = inner.state.save(job);
}

fn advertised_retry_delay(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map(|seconds| Duration::from_secs(seconds.min(60)))
}

fn retry_delay(headers: &reqwest::header::HeaderMap, attempt: u32) -> Duration {
    advertised_retry_delay(headers)
        .unwrap_or_else(|| Duration::from_millis(250u64.saturating_mul(1u64 << attempt)))
}

async fn send_sequential_get(
    inner: &Inner,
    job: &DownloadJob,
    cancel: &CancellationToken,
) -> Result<Option<reqwest::Response>, EngineError> {
    const MAX_ATTEMPTS: u32 = 4;
    for attempt in 0..MAX_ATTEMPTS {
        let mut server_delay = None;
        let mut request = inner.client.get(&job.url);
        for (name, value) in &job.headers {
            request = request.header(name, value);
        }
        let response = tokio::select! {
            _ = cancel.cancelled() => return Ok(None),
            result = tokio::time::timeout(REQUEST_HEADER_TIMEOUT, request.send()) => result,
        };
        match response {
            Ok(Ok(response)) if response.status().is_success() => return Ok(Some(response)),
            Ok(Ok(response)) => {
                let status = response.status();
                let retryable = status == reqwest::StatusCode::REQUEST_TIMEOUT
                    || status == reqwest::StatusCode::TOO_MANY_REQUESTS
                    || status.is_server_error();
                if !retryable || attempt + 1 == MAX_ATTEMPTS {
                    return Err(EngineError::Invalid(format!("HTTP {status}")));
                }
                server_delay = Some(retry_delay(response.headers(), attempt));
            }
            Ok(Err(error)) if attempt + 1 == MAX_ATTEMPTS => return Err(error.into()),
            Err(_) if attempt + 1 == MAX_ATTEMPTS => {
                return Err(EngineError::Invalid("download request timed out".into()));
            }
            Ok(Err(_)) | Err(_) => {}
        }
        let delay = server_delay.unwrap_or_else(|| {
            Duration::from_millis(250u64.saturating_mul(1u64 << attempt))
        });
        tokio::select! {
            _ = cancel.cancelled() => return Ok(None),
            _ = tokio::time::sleep(delay) => {}
        }
    }
    Err(EngineError::Invalid("sequential request failed after retries".into()))
}

async fn restart_sequential_body(
    inner: &Inner,
    job: &mut DownloadJob,
    total: Option<u64>,
    cancel: &CancellationToken,
    file: &mut tokio::fs::File,
    done: &AtomicU64,
) -> Result<Option<reqwest::Response>, EngineError> {
    let Some(response) = send_sequential_get(inner, job, cancel).await? else {
        return Ok(None);
    };
    if let (Some(expected), Some(received)) = (total, response.content_length()) {
        if received != expected {
            return Err(EngineError::Invalid(format!(
                "resource size changed during retry: expected {expected}, received {received}"
            )));
        }
    }
    file.set_len(0).await?;
    file.seek(std::io::SeekFrom::Start(0)).await?;
    done.store(0, Ordering::Relaxed);
    job.stream_bytes_done = 0;
    Ok(Some(response))
}

/// Sequential transfer fallback for servers without byte-range support, or
/// where the resource size is unknown. Interrupted bodies restart from byte zero.
async fn run_sequential(
    inner: &Arc<Inner>,
    job: &mut DownloadJob,
    total: Option<u64>,
    cancel: &CancellationToken,
    control: &Mutex<Option<Control>>,
) -> Result<(), EngineError> {
    job.segments.clear();
    job.stream_bytes_done = 0;

    let resp = match send_sequential_get(inner, job, cancel).await {
        Ok(Some(response)) => response,
        Ok(None) => {
            finish_cancelled(inner, job, control, None);
            return Ok(());
        }
        Err(error) => {
            job.error = Some(error.to_string());
            set_status(inner, job, DownloadStatus::Failed, true);
            return Ok(());
        }
    };
    let total = total.or(resp.content_length());
    job.total_bytes = total;
    if let Some(filename) = suggested_filename(resp.headers()) {
        apply_suggested_filename(inner, job, &filename)?;
    }
    ensure_regular_destination(std::path::Path::new(&job.destination))?;
    if let Some(total) = total {
        let destination = std::path::Path::new(&job.destination);
        let space_probe = destination
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(std::path::Path::new("."));
        mydlm_fs::ensure_space(space_probe, total, 0)
            .map_err(|error| EngineError::Invalid(format!("not enough disk space for download: {error}")))?;
    }
    let f = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&job.destination)
        .await?;
    drop(f);
    set_status(inner, job, DownloadStatus::Downloading, true);

    let mut stream = resp.bytes_stream();
    let mut file = OpenOptions::new().write(true).open(&job.destination).await?;
    let done = Arc::new(AtomicU64::new(0));
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    let mut last_done = 0u64;
    let mut last_time = Instant::now();
    let mut body_attempts = 1u32;
    let mut retry_reason: Option<String>;

    loop {
        retry_reason = None;
        tokio::select! {
            _ = tick.tick() => {
                let d = done.load(Ordering::Relaxed);
                report_sequential_progress(inner, job, d, total, &mut last_done, &mut last_time);
            }
            _ = cancel.cancelled() => {
                let _ = file.flush().await;
                finish_cancelled(inner, job, control, None);
                return Ok(());
            }
            chunk = tokio::time::timeout(STREAM_IDLE_TIMEOUT, stream.next()) => {
                match chunk {
                    Err(_) => retry_reason = Some(format!("no response data for {} seconds", STREAM_IDLE_TIMEOUT.as_secs())),
                    Ok(None) => {
                        let received = done.load(Ordering::Relaxed);
                        if total.is_some_and(|expected| received != expected) {
                            retry_reason = Some(format!(
                                "incomplete response body: received {received} bytes"
                            ));
                        } else {
                            break;
                        }
                    }
                    Ok(Some(Err(error))) => retry_reason = Some(error.to_string()),
                    Ok(Some(Ok(bytes))) => {
                        if !bytes.is_empty() {
                            let current = done.load(Ordering::Relaxed);
                            let Some(bytes_done) = current.checked_add(bytes.len() as u64) else {
                                job.error = Some("download byte counter overflow".into());
                                set_status(inner, job, DownloadStatus::Failed, true);
                                return Ok(());
                            };
                            if total.is_some_and(|expected| bytes_done > expected) {
                                job.error = Some("server sent more bytes than the advertised content length".into());
                                set_status(inner, job, DownloadStatus::Failed, true);
                                return Ok(());
                            }
                            file.write_all(&bytes).await?;
                            done.store(bytes_done, Ordering::Relaxed);
                            job.stream_bytes_done = bytes_done;
                            let throttle = inner.throttle(bytes.len(), cancel);
                            tokio::pin!(throttle);
                            loop {
                                tokio::select! {
                                    allowed = &mut throttle => {
                                        if !allowed {
                                            let _ = file.flush().await;
                                            finish_cancelled(inner, job, control, None);
                                            return Ok(());
                                        }
                                        break;
                                    }
                                    _ = tick.tick() => {
                                        let d = done.load(Ordering::Relaxed);
                                        report_sequential_progress(inner, job, d, total, &mut last_done, &mut last_time);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        if let Some(reason) = retry_reason.take() {
            if body_attempts >= 4 {
                job.error = Some(format!("sequential body failed after retries: {reason}"));
                set_status(inner, job, DownloadStatus::Failed, true);
                return Ok(());
            }
            let delay = Duration::from_millis(
                250u64.saturating_mul(1u64 << (body_attempts - 1)),
            );
            tokio::select! {
                _ = cancel.cancelled() => {
                    finish_cancelled(inner, job, control, None);
                    return Ok(());
                }
                _ = tokio::time::sleep(delay) => {}
            }
            body_attempts += 1;
            match restart_sequential_body(inner, job, total, cancel, &mut file, &done).await {
                Ok(Some(response)) => {
                    stream = response.bytes_stream();
                    last_done = 0;
                    last_time = Instant::now();
                    report_sequential_progress(inner, job, 0, total, &mut last_done, &mut last_time);
                }
                Ok(None) => {
                    finish_cancelled(inner, job, control, None);
                    return Ok(());
                }
                Err(error) => {
                    job.error = Some(error.to_string());
                    set_status(inner, job, DownloadStatus::Failed, true);
                    return Ok(());
                }
            }
        }
    }

    file.flush().await?;
    let downloaded = done.load(Ordering::Relaxed);
    job.stream_bytes_done = downloaded;
    if let Some(expected) = total {
        let file_len = tokio::fs::metadata(&job.destination).await?.len();
        if downloaded != expected || file_len != expected {
            job.error = Some(format!(
                "size mismatch: downloaded {downloaded} bytes, expected {expected}"
            ));
            set_status(inner, job, DownloadStatus::Failed, true);
            return Ok(());
        }
    }
    job.total_bytes = Some(downloaded);
    set_status(inner, job, DownloadStatus::Completed, true);
    Ok(())
}

fn content_range_total(value: &str, expected_start: u64, expected_end: u64) -> Option<u64> {
    let (unit, range) = value.split_once(' ')?;
    if unit != "bytes" {
        return None;
    }
    let (bounds, total) = range.split_once('/')?;
    let (start, end) = bounds.split_once('-')?;
    if start.parse::<u64>().ok()? != expected_start || end.parse::<u64>().ok()? != expected_end {
        return None;
    }
    let total = total.parse::<u64>().ok()?;
    (total > expected_end).then_some(total)
}

fn validate_content_range(
    value: Option<&str>,
    expected_start: u64,
    expected_end: u64,
    expected_total: u64,
) -> Result<(), String> {
    let value = value.ok_or_else(|| "range response missing a valid Content-Range header".to_string())?;
    let (unit, range) = value
        .split_once(' ')
        .ok_or_else(|| format!("invalid Content-Range: {value}"))?;
    let (bounds, total) = range
        .split_once('/')
        .ok_or_else(|| format!("invalid Content-Range: {value}"))?;
    let (start, end) = bounds
        .split_once('-')
        .ok_or_else(|| format!("invalid Content-Range: {value}"))?;
    let start = start.parse::<u64>().map_err(|_| format!("invalid Content-Range: {value}"))?;
    let end = end.parse::<u64>().map_err(|_| format!("invalid Content-Range: {value}"))?;
    let total = total.parse::<u64>().map_err(|_| format!("invalid Content-Range: {value}"))?;
    if unit != "bytes"
        || start != expected_start
        || end != expected_end
        || total != expected_total
        || total <= end
    {
        return Err(format!(
            "unexpected Content-Range {value}; requested bytes={expected_start}-{expected_end}"
        ));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn download_segment(
    inner: &Inner,
    client: &reqwest::Client,
    url: &str,
    path: &str,
    headers: &HashMap<String, String>,
    segment_start: u64,
    end: u64,
    total: u64,
    if_range: Option<&str>,
    atom: &AtomicU64,
    cancel: &CancellationToken,
) -> Result<(), String> {
    const MAX_ATTEMPTS: u32 = 4;
    for attempt in 0..MAX_ATTEMPTS {
        if cancel.is_cancelled() {
            return Ok(());
        }
        let start = segment_start.saturating_add(atom.load(Ordering::Relaxed));
        if start > end {
            return Ok(());
        }
        match download_segment_once(
            inner, client, url, path, headers, start, end, total, if_range, atom, cancel,
        )
        .await
        {
            Ok(()) => {
                if atom.load(Ordering::Relaxed) >= end - segment_start + 1 {
                    return Ok(());
                }
                return Err(format!("retryable: range {start}-{end}: incomplete response body"));
            }
            Err(error) if error.starts_with("retryable:") && attempt + 1 < MAX_ATTEMPTS => {
                let retry_after = error
                    .strip_prefix("retryable:after:")
                    .and_then(|value| value.split(':').next())
                    .and_then(|milliseconds| milliseconds.parse::<u64>().ok())
                    .map(|milliseconds| Duration::from_millis(milliseconds.min(60_000)));
                let delay = retry_after.unwrap_or_else(|| {
                    Duration::from_millis(250u64.saturating_mul(1u64 << attempt))
                });
                tokio::select! {
                    _ = cancel.cancelled() => return Ok(()),
                    _ = tokio::time::sleep(delay) => {}
                }
            }
            Err(error) => {
                let message = error
                    .strip_prefix("retryable:after:")
                    .and_then(|value| value.split_once(':').map(|(_, message)| message))
                    .or_else(|| error.strip_prefix("retryable: "))
                    .unwrap_or(&error);
                return Err(message.to_string());
            }
        }
    }
    Err("segment failed after retries".into())
}

#[allow(clippy::too_many_arguments)]
async fn download_segment_once(
    inner: &Inner,
    client: &reqwest::Client,
    url: &str,
    path: &str,
    headers: &HashMap<String, String>,
    start: u64,
    end: u64,
    total: u64,
    if_range: Option<&str>,
    atom: &AtomicU64,
    cancel: &CancellationToken,
) -> Result<(), String> {
    let mut req = client.get(url).header("Range", format!("bytes={start}-{end}"));
    for (k, v) in headers {
        req = req.header(k, v);
    }
    if let Some(validator) = if_range {
        req = req.header("If-Range", validator);
    }
    let response = tokio::select! {
        _ = cancel.cancelled() => return Ok(()),
        result = tokio::time::timeout(REQUEST_HEADER_TIMEOUT, req.send()) => result,
    };
    let resp = match response {
        Ok(Ok(response)) => response,
        Ok(Err(error)) => return Err(format!("retryable: request: {error}")),
        Err(_) => return Err(format!("retryable: response headers timed out after {} seconds", REQUEST_HEADER_TIMEOUT.as_secs())),
    };
    if resp.status() != reqwest::StatusCode::PARTIAL_CONTENT {
        let status = resp.status();
        let message = format!("server did not honor byte range {start}-{end}: HTTP {status}");
        return if status == reqwest::StatusCode::REQUEST_TIMEOUT
            || status == reqwest::StatusCode::TOO_MANY_REQUESTS
            || status.is_server_error()
        {
            if let Some(delay) = advertised_retry_delay(resp.headers()) {
                return Err(format!("retryable:after:{}:{message}", delay.as_millis()));
            }
            Err(format!("retryable: {message}"))
        } else {
            Err(message)
        };
    }
    let content_range = resp
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|value| value.to_str().ok());
    validate_content_range(content_range, start, end, total)?;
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
            n = tokio::time::timeout(STREAM_IDLE_TIMEOUT, stream.next()) => n,
        };
        let next = next.map_err(|_| {
            format!("retryable: no response data for {} seconds", STREAM_IDLE_TIMEOUT.as_secs())
        })?;
        let Some(chunk) = next else { break };
        let chunk = chunk.map_err(|e| format!("retryable: stream: {e}"))?;
        if chunk.is_empty() {
            continue;
        }
        let remaining = range_len.saturating_sub(written);
        if chunk.len() as u64 > remaining {
            return Err(format!("range {start}-{end}: response body exceeds requested range"));
        }
        let take = chunk.len();
        file.write_all(&chunk[..take])
            .await
            .map_err(|e| format!("write: {e}"))?;
        written += take as u64;
        atom.fetch_add(take as u64, Ordering::Relaxed);

        if !inner.throttle(take, cancel).await {
            let _ = file.flush().await;
            return Ok(());
        }
    }
    file.flush().await.map_err(|e| format!("flush: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{additional_space_required, advertised_retry_delay, apply_suggested_filename, cancel_persisted, content_disposition_filename, content_range_total, ensure_regular_destination, retry_delay, segment_bytes_done, segments_cover, should_probe_ranges, validate_content_range, validators_changed};
    use crate::{Engine, EngineConfig};
    use mydlm_core::{DownloadJob, DownloadStatus, Segment};
    use std::collections::HashMap;

    #[tokio::test]
    async fn server_filename_renames_automatic_destination_without_losing_partial_data() {
        let tmp = tempfile::tempdir().unwrap();
        let engine = Engine::new(EngineConfig {
            download_dir: tmp.path().join("downloads"),
            state_dir: tmp.path().join("state"),
            ..EngineConfig::default()
        })
        .unwrap();
        let download_dir = engine.inner.download_dir.lock().unwrap().clone();
        let old_path = download_dir.join("url-name.bin");
        std::fs::write(&old_path, b"partial bytes").unwrap();
        std::fs::write(download_dir.join("server-name.mp4"), b"keep me").unwrap();
        let mut job = DownloadJob {
            id: "job-filename".into(),
            url: "https://example.test/url-name.bin".into(),
            destination: old_path.to_string_lossy().into_owned(),
            auto_destination: true,
            status: DownloadStatus::Paused,
            total_bytes: Some(100),
            stream_bytes_done: 0,
            segments: mydlm_core::plan_segments(100, 1),
            etag: None,
            last_modified: None,
            headers: HashMap::new(),
            error: None,
        };
        engine.state().save(&job).unwrap();
        engine
            .configure(None, None, None, Some(tmp.path().join("new-downloads")))
            .unwrap();
        apply_suggested_filename(&engine.inner, &mut job, "server-name.mp4").unwrap();
        assert_eq!(std::path::Path::new(&job.destination).file_name().unwrap(), "server-name (1).mp4");
        assert_eq!(std::path::Path::new(&job.destination).parent(), Some(download_dir.as_path()));
        assert_eq!(std::fs::read(&job.destination).unwrap(), b"partial bytes");
        assert!(!old_path.exists());
        assert_eq!(std::fs::read(download_dir.join("server-name.mp4")).unwrap(), b"keep me");
        assert_eq!(engine.get(&job.id).unwrap().destination, job.destination);
    }

    #[test]
    fn cancelling_queued_job_preserves_existing_destination_but_removes_partial_download() {
        let tmp = tempfile::tempdir().unwrap();
        let engine = Engine::new(EngineConfig {
            download_dir: tmp.path().join("downloads"),
            state_dir: tmp.path().join("state"),
            ..EngineConfig::default()
        })
        .unwrap();
        let destination = tmp.path().join("existing.bin");
        std::fs::write(&destination, b"original file").unwrap();
        let mut job = DownloadJob {
            id: "queued-cancel".into(),
            url: "https://example.test/file.bin".into(),
            destination: destination.to_string_lossy().into_owned(),
            auto_destination: false,
            status: DownloadStatus::Queued,
            total_bytes: None,
            stream_bytes_done: 0,
            segments: Vec::new(),
            etag: None,
            last_modified: None,
            headers: HashMap::new(),
            error: None,
        };
        engine.state().save(&job).unwrap();
        cancel_persisted(&engine.inner, &mut job).unwrap();
        assert_eq!(std::fs::read(&destination).unwrap(), b"original file");
        assert!(!engine.state().exists(&job.id));

        job.id = "active-cancel".into();
        job.status = DownloadStatus::Downloading;
        std::fs::write(&destination, b"partial bytes").unwrap();
        engine.state().save(&job).unwrap();
        cancel_persisted(&engine.inner, &mut job).unwrap();
        assert!(!destination.exists());
        assert!(!engine.state().exists(&job.id));

        job.id = "paused-zero-progress-cancel".into();
        job.status = DownloadStatus::Paused;
        job.segments = mydlm_core::plan_segments(10, 1);
        std::fs::write(&destination, b"preallocated").unwrap();
        engine.state().save(&job).unwrap();
        cancel_persisted(&engine.inner, &mut job).unwrap();
        assert!(!destination.exists());

        job.id = "active-cancel-fails-cleanly".into();
        job.status = DownloadStatus::Downloading;
        std::fs::create_dir(&destination).unwrap();
        engine.state().save(&job).unwrap();
        assert!(cancel_persisted(&engine.inner, &mut job).is_err());
        assert!(engine.state().exists(&job.id));
    }

    #[test]
    fn destination_validation_rejects_directories_and_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let missing = tmp.path().join("future.bin");
        assert!(ensure_regular_destination(&missing).is_ok());
        let directory = tmp.path().join("directory");
        std::fs::create_dir(&directory).unwrap();
        assert!(ensure_regular_destination(&directory).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&missing, tmp.path().join("linked.bin")).unwrap();
            assert!(ensure_regular_destination(&tmp.path().join("linked.bin")).is_err());
        }
    }

    #[test]
    fn content_disposition_prefers_decoded_filename_star() {
        assert_eq!(
            content_disposition_filename("attachment; filename=plain.txt"),
            Some("plain.txt".into())
        );
        assert_eq!(
            content_disposition_filename("attachment; filename=\"report; final.pdf\""),
            Some("report; final.pdf".into())
        );
        assert_eq!(
            content_disposition_filename(r#"attachment; filename="report; \"final\".pdf""#),
            Some("report; \"final\".pdf".into())
        );
        assert_eq!(
            content_disposition_filename("attachment; filename=plain.txt; filename*=UTF-8'en'caf%C3%A9%20menu.pdf"),
            Some("café menu.pdf".into())
        );
        assert_eq!(
            content_disposition_filename("attachment; filename*=utf-8''empty-lang.txt"),
            Some("empty-lang.txt".into())
        );
        assert_eq!(
            content_disposition_filename(
                "attachment; filename=fallback.txt; filename*=UTF-8'en'caf%C3%A9.txt"
            ),
            Some("café.txt".into())
        );
        assert_eq!(
            content_disposition_filename(
                "attachment; filename=fallback.txt; filename*=ISO-8859-1'en'caf%E9.txt"
            ),
            Some("fallback.txt".into())
        );
        assert_eq!(content_disposition_filename("inline; size=123"), None);
        assert_eq!(content_disposition_filename("attachment; filename=\"unfinished"), None);
        assert_eq!(
            content_disposition_filename("attachment; filename=\"name.pdf\"extra\""),
            None
        );
        assert_eq!(
            content_disposition_filename(r#"attachment; filename="a\\b.txt""#),
            Some("a\\b.txt".into())
        );
    }

    #[test]
    fn retry_after_is_honored_with_a_bounded_delay() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(reqwest::header::RETRY_AFTER, "7".parse().unwrap());
        assert_eq!(advertised_retry_delay(&headers), Some(std::time::Duration::from_secs(7)));
        assert_eq!(retry_delay(&headers, 0), std::time::Duration::from_secs(7));
        headers.insert(reqwest::header::RETRY_AFTER, "999".parse().unwrap());
        assert_eq!(retry_delay(&headers, 0), std::time::Duration::from_secs(60));
        headers.insert(reqwest::header::RETRY_AFTER, "invalid".parse().unwrap());
        assert_eq!(retry_delay(&headers, 2), std::time::Duration::from_secs(1));
    }

    #[test]
    fn segment_progress_saturates_and_clamps_malformed_counts() {
        let segments = [
            Segment { index: 0, start: 0, end: 9, done: u64::MAX },
            Segment { index: 1, start: 10, end: 19, done: 5 },
            Segment { index: 2, start: 30, end: 20, done: 9 },
        ];
        assert_eq!(segment_bytes_done(&segments), 15);
        let huge = [
            Segment { index: 0, start: 0, end: u64::MAX - 1, done: u64::MAX - 1 },
            Segment { index: 1, start: 0, end: 1, done: 2 },
        ];
        assert_eq!(segment_bytes_done(&huge), u64::MAX);
    }

    #[test]
    fn corrupt_segment_bounds_or_progress_invalidate_saved_coverage() {
        let overflow = [Segment { index: 0, start: 0, end: u64::MAX, done: 0 }];
        assert!(!segments_cover(&overflow, u64::MAX));
        let overdone = [Segment { index: 0, start: 0, end: 9, done: 99 }];
        assert!(!segments_cover(&overdone, 10));
        let duplicate_index = [
            Segment { index: 0, start: 0, end: 4, done: 0 },
            Segment { index: 0, start: 5, end: 9, done: 0 },
        ];
        assert!(!segments_cover(&duplicate_index, 10));
    }

    #[test]
    fn range_probe_requires_a_well_formed_single_byte_content_range() {
        assert_eq!(content_range_total("bytes 0-0/20", 0, 0), Some(20));
        assert_eq!(content_range_total("bytes 1-1/20", 0, 0), None);
        assert_eq!(content_range_total("bytes 0-0/*", 0, 0), None);
        assert_eq!(content_range_total("items 0-0/20", 0, 0), None);
    }

    #[test]
    fn missing_accept_ranges_header_is_verified_with_a_range_request() {
        assert!(should_probe_ranges(Some(1024), None));
        assert!(!should_probe_ranges(None, Some(false)));
        assert!(should_probe_ranges(Some(1024), Some(true)));
        assert!(!should_probe_ranges(Some(1024), Some(false)));
        assert!(!should_probe_ranges(Some(0), None));
    }

    #[test]
    fn restart_space_check_does_not_credit_a_file_that_will_be_truncated() {
        assert_eq!(additional_space_required(100, 80, true), 100);
        assert_eq!(additional_space_required(100, 80, false), 20);
        assert_eq!(additional_space_required(100, 120, false), 0);
    }

    #[test]
    fn resume_requires_a_matching_strong_validator_or_last_modified() {
        assert!(!validators_changed(Some("\"v1\""), None, Some("\"v1\""), None, true));
        assert!(validators_changed(Some("\"v1\""), None, Some("\"v2\""), None, true));
        assert!(validators_changed(Some("\"v1\""), None, None, None, true));
        assert!(!validators_changed(None, Some("date"), None, Some("date"), true));
        assert!(validators_changed(None, Some("date"), None, Some("other"), true));
        assert!(validators_changed(Some("W/\"weak\""), None, Some("W/\"weak\""), None, true));
        assert!(!validators_changed(None, None, None, None, false));
        assert!(validators_changed(None, None, None, None, true));
    }

    #[test]
    fn accepts_only_the_requested_byte_range() {
        assert!(validate_content_range(Some("bytes 5-9/100"), 5, 9, 100).is_ok());
        assert!(validate_content_range(Some("bytes 0-9/10"), 0, 9, 10).is_ok());
        assert!(validate_content_range(Some("bytes 4-9/100"), 5, 9, 100).is_err());
        assert!(validate_content_range(Some("bytes 5-10/100"), 5, 9, 100).is_err());
        assert!(validate_content_range(Some("bytes 5-9/101"), 5, 9, 100).is_err());
        assert!(validate_content_range(Some("items 5-9/100"), 5, 9, 100).is_err());
        assert!(validate_content_range(None, 5, 9, 100).is_err());
    }
}
