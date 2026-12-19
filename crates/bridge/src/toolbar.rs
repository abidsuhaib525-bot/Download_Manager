//! Toolbar bridge: browser toolbar button entry point.
//! Download = enqueue the current URL; Grab = scan page HTML and enqueue
//! grabbable media links (bounded).

use mydlm_classify::FileTypeDb;
use mydlm_host::EngineLink;

use crate::error::BridgeError;
use crate::request::BridgeRequest;
use crate::router;

pub const MAX_GRAB_JOBS: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolbarCommand {
    Download { url: String, referer: Option<String> },
    Grab { page_url: String, html: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ToolbarOutcome {
    pub job_ids: Vec<String>,
    pub skipped: usize,
}

pub fn route_toolbar(
    engine: &mut dyn EngineLink,
    db: &FileTypeDb,
    cmd: &ToolbarCommand,
) -> Result<ToolbarOutcome, BridgeError> {
    match cmd {
        ToolbarCommand::Download { url, referer } => {
            let req = BridgeRequest::new(url)?.with_referer(referer.as_deref())?;
            let id = router::enqueue(engine, &req)?;
            Ok(ToolbarOutcome { job_ids: vec![id], skipped: 0 })
        }
        ToolbarCommand::Grab { page_url, html } => {
            let scan = mydlm_grabber::scan_page(db, page_url, html);
            let mut out = ToolbarOutcome::default();
            for link in scan.media.iter().filter(|l| l.is_grabbable()) {
                if out.job_ids.len() + out.skipped >= MAX_GRAB_JOBS {
                    break;
                }
                let req = match BridgeRequest::new(&link.url)
                    .and_then(|r| r.with_referer(Some(page_url)))
                {
                    Ok(r) => r,
                    Err(_) => {
                        out.skipped += 1;
                        continue;
                    }
                };
                match router::enqueue(engine, &req) {
                    Ok(id) => out.job_ids.push(id),
                    Err(_) => out.skipped += 1,
                }
            }
            Ok(out)
        }
    }
}
