//! IE entry points (context menu selection, FileDownload event, toolbar
//! click) routed to the engine through the shared bridge router.

use mydlm_bridge::toolbar::{route_toolbar, ToolbarCommand, ToolbarOutcome};
use mydlm_bridge::{enqueue, route_headers, BridgeRequest};
use mydlm_classify::FileTypeDb;
use mydlm_host::handler::EngineLink;

use crate::error::IeError;

/// Resolve the IE context-menu target: anchor href against page URL, or the
/// page itself when no anchor was clicked.
pub fn resolve_ie_target(page_url: &str, href: Option<&str>) -> Result<String, IeError> {
    let page = url::Url::parse(page_url)
        .map_err(|e| IeError::Invalid(format!("page url: {e}")))?;
    if !matches!(page.scheme(), "http" | "https") {
        return Err(IeError::Invalid("page url must be http(s)".into()));
    }
    let target = match href.map(str::trim).filter(|h| !h.is_empty()) {
        None => page.clone(),
        Some(h) => {
            if h.starts_with('#') {
                return Err(IeError::Invalid("fragment link is not a download target".into()));
            }
            page.join(h).map_err(|e| IeError::Invalid(format!("href: {e}")))?
        }
    };
    if !matches!(target.scheme(), "http" | "https") {
        return Err(IeError::Invalid("target must be http(s)".into()));
    }
    Ok(target.to_string())
}

/// Context-menu selection: route resolved target to the engine.
pub fn dispatch_menu_selection(
    engine: &mut dyn EngineLink,
    page_url: &str,
    anchor_href: Option<&str>,
) -> Result<String, IeError> {
    let target = resolve_ie_target(page_url, anchor_href)?;
    let req = BridgeRequest::new(&target)?.with_referer(Some(page_url))?;
    Ok(enqueue(engine, &req)?)
}

/// Download event as observed by the IE bridge (FileDownload / URLMON hook).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDownloadEvent {
    pub url: String,
    pub referer: Option<String>,
    pub content_type: Option<String>,
    pub content_disposition: Option<String>,
    pub content_length: Option<u64>,
}

/// With response headers: only downloadable candidates are routed (HTML
/// pages are skipped). Without headers IE already decided it is a download,
/// so the URL is routed directly.
pub fn dispatch_file_download(
    engine: &mut dyn EngineLink,
    db: &FileTypeDb,
    ev: &FileDownloadEvent,
) -> Result<Option<String>, IeError> {
    let has_headers = ev.content_type.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false)
        || ev.content_disposition.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false);
    if has_headers {
        Ok(route_headers(
            engine,
            db,
            &ev.url,
            ev.referer.as_deref(),
            ev.content_type.as_deref(),
            ev.content_disposition.as_deref(),
            ev.content_length,
        )?)
    } else {
        let req = BridgeRequest::new(&ev.url)?.with_referer(ev.referer.as_deref())?;
        Ok(Some(enqueue(engine, &req)?))
    }
}

/// Toolbar click: with page HTML grab media links, otherwise download the
/// current URL directly.
pub fn dispatch_toolbar_click(
    engine: &mut dyn EngineLink,
    db: &FileTypeDb,
    current_url: &str,
    html: Option<&str>,
) -> Result<ToolbarOutcome, IeError> {
    let cmd = match html {
        Some(h) => ToolbarCommand::Grab { page_url: current_url.to_string(), html: h.to_string() },
        None => ToolbarCommand::Download { url: current_url.to_string(), referer: None },
    };
    Ok(route_toolbar(engine, db, &cmd)?)
}
