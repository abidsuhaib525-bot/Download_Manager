//! Pure context-menu dispatch logic (no Win32/COM here, so it is unit-testable).

use mydlm_classify::FileTypeDb;
use mydlm_host::EngineLink;

use crate::selection::collect_urls;

pub const MENU_LABEL: &str = "Download with MyDLM";
pub const MENU_VERB: &str = "download";
pub const MENU_HELP: &str = "Download shortcut and page links with MyDLM";

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DispatchReport {
    pub urls: Vec<String>,
    pub queued: Vec<String>,
    pub failed: Vec<String>,
}

impl DispatchReport {
    pub fn queued_count(&self) -> usize {
        self.queued.len()
    }
}

/// Resolve the selected items to URLs and enqueue each through the bridge.
/// Invalid/engine-rejected URLs are recorded in `failed` and do not stop the
/// rest of the selection.
pub fn dispatch_selection(
    engine: &mut dyn EngineLink,
    db: &FileTypeDb,
    paths: &[String],
) -> DispatchReport {
    let urls = collect_urls(db, paths);
    let mut report = DispatchReport { urls: urls.clone(), ..DispatchReport::default() };
    for url in urls {
        match mydlm_bridge::handle_url(engine, &url, None) {
            Ok(id) => report.queued.push(id),
            Err(e) => report.failed.push(format!("{url}: {e}")),
        }
    }
    report
}
