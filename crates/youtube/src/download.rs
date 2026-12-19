//! Guarded range download + own-mux save path for YouTube streams.
//!
//! Guard: bounded retries with backoff, Retry-After respect, hard byte ceiling,
//! optional pacing between chunks, fail-closed status handling (403 surfaces so
//! the caller can refresh expired URLs).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use tokio::io::{AsyncSeekExt, AsyncWriteExt};

use mydlm_media::{parse_mp4, webm::parse_webm, Handler};
use mydlm_mux::{mux_mp4, webm::mux_webm, MuxInput};

use crate::client::{ExtractResult, ResolvedFormat};
use crate::ExtractorError;

#[derive(Debug, Clone)]
pub struct DownloadGuard {
    pub max_retries: u32,
    pub retry_base_ms: u64,
    pub max_retry_after_secs: u64,
    pub chunk_size: u64,
    pub min_interval_ms: u64,
    pub max_total_bytes: u64,
}

impl Default for DownloadGuard {
    fn default() -> Self {
        Self {
            max_retries: 4,
            retry_base_ms: 400,
            max_retry_after_secs: 30,
            chunk_size: 4 * 1024 * 1024,
            min_interval_ms: 0,
            max_total_bytes: 32 * 1024 * 1024 * 1024,
        }
    }
}

fn parse_content_range_total(header: &str) -> Option<u64> {
    // format: bytes start-end/total  (total may be *)
    let total = header.rsplit('/').next()?.trim();
    if total == "*" {
        return None;
    }
    total.parse().ok()
}

fn parse_retry_after(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
}

/// Download a URL into dest using bounded Range chunks. Returns bytes written.
pub async fn download_url(
    http: &reqwest::Client,
    url: &str,
    user_agent: &str,
    dest: &Path,
    expected_len: Option<u64>,
    guard: &DownloadGuard,
) -> Result<u64, ExtractorError> {
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    if let Some(expected) = expected_len {
        if expected > guard.max_total_bytes {
            return Err(ExtractorError::TooLarge {
                size: expected,
                limit: guard.max_total_bytes,
            });
        }
    }
    let mut file = tokio::fs::File::create(dest).await?;
    let mut offset: u64 = 0;
    let mut total: Option<u64> = expected_len;
    let mut consecutive_zero = 0u32;

    loop {
        if let Some(t) = total {
            if offset >= t {
                break;
            }
        }
        let range_end = match total {
            Some(t) => (offset + guard.chunk_size - 1).min(t - 1),
            None => offset + guard.chunk_size - 1,
        };
        let range = format!("bytes={offset}-{range_end}");
        let started = Instant::now();

        let mut attempt = 0u32;
        let response = loop {
            let sent = http
                .get(url)
                .header(reqwest::header::USER_AGENT, user_agent)
                .header(reqwest::header::RANGE, &range)
                .send()
                .await;
            let resp = match sent {
                Ok(r) => r,
                Err(e) => {
                    if attempt >= guard.max_retries {
                        return Err(ExtractorError::Http(e));
                    }
                    attempt += 1;
                    backoff(guard, attempt, None).await;
                    continue;
                }
            };
            let status = resp.status();
            if status.is_success() {
                break resp;
            }
            if status.as_u16() == 416 {
                if let Some(t) = total {
                    if offset >= t {
                        break resp;
                    }
                }
                return Err(ExtractorError::Status {
                    status: 416,
                    body: format!("range {range} not satisfiable"),
                });
            }
            // 403/410: expired URL — surface immediately for caller refresh.
            if matches!(status.as_u16(), 401 | 403 | 410) {
                return Err(ExtractorError::Status {
                    status: status.as_u16(),
                    body: truncate_body(resp.text().await.unwrap_or_default()),
                });
            }
            if status.as_u16() == 429 || status.is_server_error() {
                if attempt >= guard.max_retries {
                    return Err(ExtractorError::Status {
                        status: status.as_u16(),
                        body: truncate_body(resp.text().await.unwrap_or_default()),
                    });
                }
                attempt += 1;
                let retry_after = parse_retry_after(resp.headers());
                backoff(guard, attempt, retry_after).await;
                continue;
            }
            return Err(ExtractorError::Status {
                status: status.as_u16(),
                body: truncate_body(resp.text().await.unwrap_or_default()),
            });
        };

        let status = response.status();
        if status.as_u16() == 416 {
            break;
        }
        // A 200 means the server ignored Range and sent the full body; track its
        // advertised length so a short body is caught as InvalidData, not retried.
        let full_body_len = if status.as_u16() == 200 {
            response.content_length()
        } else {
            None
        };
        if status.as_u16() == 200 {
            // Server ignored Range: restart from zero.
            if offset != 0 {
                file.flush().await?;
                file.set_len(0).await?;
                file.seek(std::io::SeekFrom::Start(0)).await?;
                offset = 0;
            }
            if let Some(len) = response.content_length() {
                if len > guard.max_total_bytes {
                    return Err(ExtractorError::TooLarge {
                        size: len,
                        limit: guard.max_total_bytes,
                    });
                }
                if total.is_none() {
                    total = Some(len);
                }
            }
        } else if status.as_u16() == 206 {
            if let Some(cr) = response
                .headers()
                .get(reqwest::header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
            {
                let start = cr
                    .strip_prefix("bytes ")
                    .and_then(|s| s.split('-').next())
                    .and_then(|s| s.trim().parse::<u64>().ok());
                if let Some(s) = start {
                    if s != offset {
                        return Err(ExtractorError::InvalidData(format!(
                            "content-range starts at {s}, expected {offset}"
                        )));
                    }
                }
                if let Some(t) = parse_content_range_total(cr) {
                    if t > guard.max_total_bytes {
                        return Err(ExtractorError::TooLarge {
                            size: t,
                            limit: guard.max_total_bytes,
                        });
                    }
                    total = Some(t);
                }
            }
        } else {
            return Err(ExtractorError::Status {
                status: status.as_u16(),
                body: String::new(),
            });
        }

        let before = offset;
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            if chunk.is_empty() {
                continue;
            }
            let next = offset
                .checked_add(chunk.len() as u64)
                .ok_or_else(|| ExtractorError::InvalidData("byte counter overflow".into()))?;
            if next > guard.max_total_bytes {
                return Err(ExtractorError::TooLarge {
                    size: next,
                    limit: guard.max_total_bytes,
                });
            }
            if let Some(t) = total {
                if next > t {
                    return Err(ExtractorError::InvalidData(format!(
                        "server sent past expected end: {next} > {t}"
                    )));
                }
            }
            file.write_all(&chunk).await?;
            offset = next;
        }
        if let Some(advertised) = full_body_len {
            if offset == advertised && Some(offset) != total {
                return Err(ExtractorError::InvalidData(format!(
                    "short download: got {offset} of server-advertised {advertised}"
                )));
            }
        }
        if offset == before {
            if total == Some(offset) {
                break;
            }
            consecutive_zero += 1;
            if consecutive_zero > guard.max_retries {
                return Err(ExtractorError::InvalidData(
                    "server returned empty body for range".into(),
                ));
            }
        } else {
            consecutive_zero = 0;
        }
        if guard.min_interval_ms > 0 {
            let elapsed = started.elapsed();
            let floor = Duration::from_millis(guard.min_interval_ms);
            if elapsed < floor {
                tokio::time::sleep(floor - elapsed).await;
            }
        }
        if total.is_none() && offset == range_end + 1 {
            // Unknown total and full chunk returned; keep going until a short chunk.
            continue;
        }
        if total.is_none() {
            break;
        }
    }

    file.flush().await?;
    if let Some(expected) = expected_len {
        if offset != expected {
            return Err(ExtractorError::InvalidData(format!(
                "short download: got {offset} of {expected} bytes"
            )));
        }
    }
    Ok(offset)
}

async fn backoff(guard: &DownloadGuard, attempt: u32, retry_after: Option<u64>) {
    let base = guard
        .retry_base_ms
        .saturating_mul(1u64 << attempt.min(6).saturating_sub(1));
    let retry_ms = retry_after
        .unwrap_or(0)
        .saturating_mul(1000)
        .min(guard.max_retry_after_secs.saturating_mul(1000));
    tokio::time::sleep(Duration::from_millis(base.max(retry_ms).min(60_000))).await;
}

fn truncate_body(mut s: String) -> String {
    s.truncate(s.len().min(300));
    s
}

fn temp_path(out: &Path, tag: &str) -> PathBuf {
    let mut name = out.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(format!(".{tag}.{}.part", std::process::id()));
    out.with_file_name(name)
}

/// Download the selected streams and mux them with the own muxer.
/// MP4 (H.264 + AAC) uses mux_mp4; WebM uses mux_webm. Progressive formats are written directly.
pub async fn save_selection(
    http: &reqwest::Client,
    user_agent: &str,
    result: &ExtractResult,
    max_height: Option<u32>,
    out_path: &Path,
    guard: &DownloadGuard,
) -> Result<u64, ExtractorError> {
    let selection = result.select(max_height)?;
    save_selected(http, user_agent, &selection, out_path, guard).await
}

/// Pin a specific video itag (quality menu choice) and save it muxed.
pub async fn save_itag(
    http: &reqwest::Client,
    user_agent: &str,
    result: &ExtractResult,
    itag: u32,
    out_path: &Path,
    guard: &DownloadGuard,
) -> Result<u64, ExtractorError> {
    let selection = result.select_itag(itag)?;
    save_selected(http, user_agent, &selection, out_path, guard).await
}

async fn save_selected(
    http: &reqwest::Client,
    user_agent: &str,
    selection: &crate::client::Selection,
    out_path: &Path,
    guard: &DownloadGuard,
) -> Result<u64, ExtractorError> {
    if let Some(m) = &selection.muxed {
        return download_url(
            http,
            &m.url,
            user_agent,
            out_path,
            m.content_length,
            guard,
        )
        .await;
    }
    let (video, audio) = match (&selection.video, &selection.audio) {
        (Some(v), Some(a)) => (v.clone(), a.clone()),
        _ => {
            return Err(ExtractorError::NoFormat(
                "selection has neither muxed nor adaptive pair".into(),
            ))
        }
    };
    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let vpath = temp_path(out_path, "video");
    let apath = temp_path(out_path, "audio");
    let cleanup = |paths: &[PathBuf]| {
        for p in paths {
            let _ = std::fs::remove_file(p);
        }
    };
    if let Err(e) = download_url(http, &video.url, user_agent, &vpath, video.content_length, guard).await {
        cleanup(&[vpath.clone(), apath.clone()]);
        return Err(e);
    }
    if let Err(e) = download_url(http, &audio.url, user_agent, &apath, audio.content_length, guard).await {
        cleanup(&[vpath.clone(), apath.clone()]);
        return Err(e);
    }
    let mux_result = mux_pair(&video, &audio, &vpath, &apath, out_path);
    cleanup(&[vpath, apath]);
    mux_result.map_err(|e| ExtractorError::Mux(e.to_string()))?;
    let size = std::fs::metadata(out_path).map(|m| m.len()).unwrap_or(0);
    Ok(size)
}

fn mux_pair(
    video: &ResolvedFormat,
    audio: &ResolvedFormat,
    vpath: &Path,
    apath: &Path,
    out_path: &Path,
) -> Result<(), ExtractorError> {
    match (video.container.as_str(), audio.container.as_str()) {
        ("mp4", "mp4") => {
            let vtracks = parse_mp4(vpath)
                .map_err(|e| ExtractorError::Mux(format!("parse video mp4: {e}")))?;
            let atracks = parse_mp4(apath)
                .map_err(|e| ExtractorError::Mux(format!("parse audio mp4: {e}")))?;
            let vt = vtracks
                .into_iter()
                .find(|t| t.handler == Handler::Video)
                .ok_or_else(|| ExtractorError::Mux("video stream has no video track".into()))?;
            let at = atracks
                .into_iter()
                .find(|t| t.handler == Handler::Audio)
                .ok_or_else(|| ExtractorError::Mux("audio stream has no audio track".into()))?;
            let inputs = vec![
                MuxInput { path: vpath.to_path_buf(), track: vt },
                MuxInput { path: apath.to_path_buf(), track: at },
            ];
            mux_mp4(&inputs, out_path).map(|_| ()).map_err(|e| ExtractorError::Mux(e.to_string()))
        }
        ("webm", "webm") => {
            let vf = parse_webm(vpath)
                .map_err(|e| ExtractorError::Mux(format!("parse video webm: {e}")))?;
            let af = parse_webm(apath)
                .map_err(|e| ExtractorError::Mux(format!("parse audio webm: {e}")))?;
            mux_webm(&[&vf, &af], out_path, "webm")
                .map(|_| ())
                .map_err(|e| ExtractorError::Mux(e.to_string()))
        }
        (vc, ac) => Err(ExtractorError::Mux(format!(
            "unsupported container pair for mux: {vc} + {ac}"
        ))),
    }
}
