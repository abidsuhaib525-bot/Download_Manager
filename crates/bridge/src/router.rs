//! Route bridge requests (URI, hook URL, content response, toolbar) to the
//! engine named-pipe protocol (op=enqueue / op=ping).

use mydlm_classify::FileTypeDb;
use mydlm_host::EngineLink;
use mydlm_netmon::{detect_download, HttpResponseInfo};
use serde_json::{json, Value};

use crate::error::BridgeError;
use crate::request::BridgeRequest;
use crate::uri::{MydlmUri, UriAction};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UriOutcome {
    Queued(String),
    Pong,
}

pub fn ping(engine: &mut dyn EngineLink) -> Result<(), BridgeError> {
    let resp = engine
        .request(&json!({ "op": "ping" }))
        .map_err(BridgeError::Engine)?;
    if resp.get("ok").and_then(Value::as_bool) == Some(true) {
        Ok(())
    } else {
        Err(BridgeError::Engine(
            resp.get("error")
                .and_then(Value::as_str)
                .unwrap_or("engine ping failed")
                .to_string(),
        ))
    }
}

/// Send one op=enqueue request; returns the engine job id.
pub fn enqueue(engine: &mut dyn EngineLink, req: &BridgeRequest) -> Result<String, BridgeError> {
    let mut payload = json!({ "op": "enqueue", "url": req.url });
    if let Some(dest) = &req.destination {
        payload["destination"] = Value::String(dest.clone());
    }
    if !req.headers.is_empty() {
        payload["headers"] = serde_json::to_value(&req.headers)?;
    }
    let resp = engine.request(&payload).map_err(BridgeError::Engine)?;
    if resp.get("ok").and_then(Value::as_bool) == Some(true) {
        resp.get("id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| BridgeError::Engine("engine response missing id".into()))
    } else {
        Err(BridgeError::Engine(
            resp.get("error")
                .and_then(Value::as_str)
                .unwrap_or("engine rejected enqueue")
                .to_string(),
        ))
    }
}

/// Full mydlm:// URI entry point (protocol handler).
pub fn route_uri(engine: &mut dyn EngineLink, raw: &str) -> Result<UriOutcome, BridgeError> {
    let uri = MydlmUri::parse(raw)?;
    match uri.action {
        UriAction::Ping => {
            ping(engine)?;
            Ok(UriOutcome::Pong)
        }
        UriAction::Download => {
            let req = BridgeRequest::from_uri(&uri)?;
            Ok(UriOutcome::Queued(enqueue(engine, &req)?))
        }
    }
}

/// Direct URL entry point (browser hook, toolbar, protocol exe fed a bare URL).
pub fn handle_url(
    engine: &mut dyn EngineLink,
    url: &str,
    referer: Option<&str>,
) -> Result<String, BridgeError> {
    let req = BridgeRequest::new(url)?.with_referer(referer)?;
    enqueue(engine, &req)
}

/// Content/cache handler: decide from HTTP response headers whether the object
/// is a download candidate, and only then route it to the engine.
pub fn route_response(
    engine: &mut dyn EngineLink,
    db: &FileTypeDb,
    url: &str,
    resp: &HttpResponseInfo,
    referer: Option<&str>,
) -> Result<Option<String>, BridgeError> {
    let candidate = match detect_download(db, url, resp) {
        Some(c) => c,
        None => return Ok(None),
    };
    let req = BridgeRequest::new(&candidate.url)?.with_referer(referer)?;
    Ok(Some(enqueue(engine, &req)?))
}

/// Header-flavoured content handler used by the hook DLL FFI and IE events.
pub fn route_headers(
    engine: &mut dyn EngineLink,
    db: &FileTypeDb,
    url: &str,
    referer: Option<&str>,
    content_type: Option<&str>,
    content_disposition: Option<&str>,
    content_length: Option<u64>,
) -> Result<Option<String>, BridgeError> {
    let mut headers: Vec<(String, String)> = Vec::new();
    if let Some(ct) = content_type.map(str::trim).filter(|s| !s.is_empty()) {
        headers.push(("Content-Type".into(), ct.into()));
    }
    if let Some(cd) = content_disposition.map(str::trim).filter(|s| !s.is_empty()) {
        headers.push(("Content-Disposition".into(), cd.into()));
    }
    if let Some(len) = content_length {
        headers.push(("Content-Length".into(), len.to_string()));
    }
    let resp = HttpResponseInfo {
        status: 200,
        reason: "OK".into(),
        headers,
        content_length,
    };
    route_response(engine, db, url, &resp, referer)
}
