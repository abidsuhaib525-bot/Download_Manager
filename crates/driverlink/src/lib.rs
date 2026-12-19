//! mydlm-driverlink: Kernel<->user communication (device IOCTL client) for
//! the MyDLM WFP and TDI drivers (Phase 8).
//!
//! Wire protocol lives in driver/common/mydlm_ioctl.h and is mirrored by
//! protocol.rs (fixed 128-byte flow event, bounded 64-byte plaintext prefix,
//! 32-byte stats, 12-byte subscribe request). Heuristics only ever claim
//! plaintext HTTP media hints; TLS records are flagged encrypted and produce
//! no URL.
//!
//! Flow:
//!   driver -> DriverIo::read_event -> FlowEvent
//!          -> heuristics::analyze_flow -> FlowAnalysis { metadata, hint }
//!          -> forward_hint -> engine enqueue (via mydlm-bridge router)

pub mod error;
pub mod heuristics;
pub mod io;
pub mod protocol;

pub use error::DriverError;
pub use heuristics::{
    analyze_flow, flow_metadata, forward_hint, hint_from_response, DownloadHint, FlowAnalysis,
};
pub use io::{DriverIo, MemoryDriver, KERNEL_QUEUE_CAPACITY};
pub use protocol::{
    DriverStats, FlowDirection, FlowEvent, SubscribeRequest, DEVICE_PATH, DEVICE_PATH_TDI,
    FLOW_EVENT_SIZE, IOCTL_MYDLM_GET_STATS, IOCTL_MYDLM_READ_EVENT, IOCTL_MYDLM_REGISTER,
    IOCTL_MYDLM_UNREGISTER, MAX_FIRST_BYTES, STATS_SIZE, SUBSCRIBE_SIZE,
};

#[cfg(windows)]
pub use io::{probe_driver, DriverClient};

use mydlm_classify::FileTypeDb;
use mydlm_host::handler::EngineLink;

/// One poll iteration against any DriverIo: read at most one event, analyze it,
/// and forward a plaintext-HTTP download hint to the engine.
#[derive(Debug)]
pub struct PollResult {
    pub event: FlowEvent,
    pub analysis: FlowAnalysis,
    pub queued_job: Option<String>,
}

/// Poll one event. Returns Ok(None) when the driver queue is empty.
pub fn poll_once(
    io: &mut dyn DriverIo,
    engine: &mut dyn EngineLink,
    db: &FileTypeDb,
) -> Result<Option<PollResult>, DriverError> {
    let Some(event) = io.read_event()? else {
        return Ok(None);
    };
    let analysis = analyze_flow(db, &event);
    let queued_job = match &analysis.hint {
        Some(hint) => Some(forward_hint(engine, hint)?),
        None => None,
    };
    Ok(Some(PollResult { event, analysis, queued_job }))
}

/// Drain up to max_events from the driver queue (bounded loop).
pub fn poll_batch(
    io: &mut dyn DriverIo,
    engine: &mut dyn EngineLink,
    db: &FileTypeDb,
    max_events: usize,
) -> Result<Vec<PollResult>, DriverError> {
    let mut out = Vec::new();
    let limit = max_events.min(1024);
    for _ in 0..limit {
        match poll_once(io, engine, db)? {
            Some(r) => out.push(r),
            None => break,
        }
    }
    Ok(out)
}
