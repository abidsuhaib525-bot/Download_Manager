//! Media heuristics over driver flow events.
//!
//! Plaintext HTTP only: the driver hands at most 64 leading bytes. A response
//! that looks like a file (Content-Disposition / media Content-Type / media
//! extension) becomes a download candidate; a plaintext HTTP request yields a
//! hinted URL. TLS records are flagged encrypted and never yield URL claims.

use mydlm_bridge::request::BridgeRequest;
use mydlm_bridge::router;
use mydlm_classify::FileTypeDb;
use mydlm_host::handler::EngineLink;
use mydlm_netmon::{detect_download, parse_http_request, parse_http_response, HttpResponseInfo};
use serde_json::{json, Value};

use crate::error::DriverError;
use crate::protocol::{FlowDirection, FlowEvent};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadHint {
    pub url: String,
    pub filename: String,
    pub type_id: String,
    pub mime: Option<String>,
    pub size: Option<u64>,
    pub from_disposition: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlowAnalysis {
    /// Flow metadata safe to forward to the UI/engine (never payload bytes).
    pub metadata: Value,
    pub encrypted: bool,
    pub hint: Option<DownloadHint>,
    /// True when the hint URL was synthesized from driver addresses rather
    /// than a plaintext Host header.
    pub url_inferred: bool,
}

fn authority(remote: std::net::IpAddr, port: u16) -> String {
    match remote {
        std::net::IpAddr::V4(v4) => format!("{v4}:{port}"),
        std::net::IpAddr::V6(v6) => format!("[{v6}]:{port}"),
    }
}

/// TLS record header: content type 20..23 followed by version 0x03 0x00..0x04.
fn looks_like_tls(bytes: &[u8]) -> bool {
    bytes.len() >= 3 && (20..=23).contains(&bytes[0]) && bytes[1] == 0x03 && bytes[2] <= 0x04
}

fn direction_str(d: FlowDirection) -> &'static str {
    match d {
        FlowDirection::Outbound => "outbound",
        FlowDirection::Inbound => "inbound",
        FlowDirection::Unknown => "unknown",
    }
}

/// Build the metadata object for one flow event (bounded fields only).
pub fn flow_metadata(event: &FlowEvent) -> Value {
    json!({
        "pid": event.pid,
        "protocol": event.protocol_name(),
        "direction": direction_str(event.direction),
        "localAddr": event.local_addr.to_string(),
        "localPort": event.local_port,
        "remoteAddr": event.remote_addr.to_string(),
        "remotePort": event.remote_port,
        "firstBytesLen": event.first_bytes.len(),
    })
}

/// Pure heuristic over one event: metadata + optional download hint.
pub fn analyze_flow(db: &FileTypeDb, event: &FlowEvent) -> FlowAnalysis {
    let metadata = flow_metadata(event);
    let base = FlowAnalysis { metadata, encrypted: false, hint: None, url_inferred: false };
    let bytes = &event.first_bytes;
    if bytes.is_empty() {
        return base;
    }
    if looks_like_tls(bytes) {
        return FlowAnalysis { encrypted: true, ..base };
    }

    // Response path: parse the leading HTTP response header block. The path
    // is unknown from a 64-byte prefix, so the URL is synthesized (/download)
    // and flagged inferred.
    if let Ok(Some(resp)) = parse_http_response(bytes) {
        let authority = authority(event.remote_addr, event.remote_port);
        let synth = format!("http://{authority}/download");
        let candidate = detect_download(db, &synth, &resp);
        let mut meta = base.metadata;
        if let Some(mime) = resp.mime() {
            meta["mime"] = Value::String(mime.to_string());
        }
        if let Some(c) = candidate {
            let hint = DownloadHint {
                url: synth,
                filename: c.filename,
                type_id: c.type_id,
                mime: c.mime,
                size: c.size,
                from_disposition: c.from_disposition,
            };
            return FlowAnalysis { metadata: meta, hint: Some(hint), url_inferred: true, ..base };
        }
        return FlowAnalysis { metadata: meta, ..base };
    }

    // Request path: plaintext HTTP request gives a real Host-based URL hint.
    if let Ok(Some(req)) = parse_http_request(bytes) {
        let authority = authority(event.remote_addr, event.remote_port);
        let url = if req.target.starts_with("http://") || req.target.starts_with("https://") {
            req.target.clone()
        } else {
            let host = req.host.clone().unwrap_or(authority);
            if req.target.starts_with('/') {
                format!("http://{host}{}", req.target)
            } else {
                format!("http://{host}/{}", req.target)
            }
        };
        let mut meta = base.metadata;
        meta["httpRequest"] = Value::String(format!("{} {}", req.method, req.target));
        let path_part = url.split(['?', '#']).next().unwrap_or(&url);
        let name = path_part.rsplit('/').next().unwrap_or("");
        if !name.is_empty() {
            let decoded = percent_decode_loose(name);
            let classified = db.classify(&[], Some(&decoded), None);
            if mydlm_classify::FileKind::Other != classified.kind || looks_like_media_ext(&decoded) {
                let hint = DownloadHint {
                    url,
                    filename: decoded,
                    type_id: classified.type_id,
                    mime: None,
                    size: None,
                    from_disposition: false,
                };
                return FlowAnalysis {
                    metadata: meta,
                    hint: Some(hint),
                    url_inferred: req.host.is_none(),
                    ..base
                };
            }
        }
        return FlowAnalysis { metadata: meta, ..base };
    }

    base
}

fn looks_like_media_ext(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let Some(ext) = lower.rsplit('.').next() else { return false };
    matches!(
        ext,
        "mp4" | "mkv" | "webm" | "mp3" | "m4a" | "flac" | "wav" | "avi" | "mov" | "ts"
            | "zip" | "rar" | "7z" | "iso" | "pdf" | "exe" | "msi" | "apk"
    )
}

fn percent_decode_loose(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Synthetic response helper for tests and callers that already have headers.
pub fn hint_from_response(
    db: &FileTypeDb,
    url: &str,
    resp: &HttpResponseInfo,
) -> Option<DownloadHint> {
    detect_download(db, url, resp).map(|c| DownloadHint {
        url: url.to_string(),
        filename: c.filename,
        type_id: c.type_id,
        mime: c.mime,
        size: c.size,
        from_disposition: c.from_disposition,
    })
}

/// Forward a download hint to the engine as an enqueue request.
pub fn forward_hint(
    engine: &mut dyn EngineLink,
    hint: &DownloadHint,
) -> Result<String, DriverError> {
    let req = BridgeRequest::new(&hint.url).map_err(|e| DriverError::Engine(e.to_string()))?;
    router::enqueue(engine, &req).map_err(|e| DriverError::Engine(e.to_string()))
}
