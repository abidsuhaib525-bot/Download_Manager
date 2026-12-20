//! Shared domain types for every MyDLM crate.
//! Wire formats and job state live here so all layers stay aligned.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;

/// Unique identifier for a download job.
pub type DownloadId = String;

/// Lifecycle state of a download job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadStatus {
    Queued,
    Connecting,
    Downloading,
    Paused,
    Muxing,
    Completed,
    Failed,
    Cancelled,
}

impl fmt::Display for DownloadStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            DownloadStatus::Queued => "queued",
            DownloadStatus::Connecting => "connecting",
            DownloadStatus::Downloading => "downloading",
            DownloadStatus::Paused => "paused",
            DownloadStatus::Muxing => "muxing",
            DownloadStatus::Completed => "completed",
            DownloadStatus::Failed => "failed",
            DownloadStatus::Cancelled => "cancelled",
        };
        f.write_str(s)
    }
}

/// One byte range of a segmented download. `end` is inclusive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Segment {
    pub index: u32,
    pub start: u64,
    pub end: u64,
    /// Bytes already persisted for this range.
    pub done: u64,
}

impl Segment {
    /// Total bytes covered by this range.
    pub fn len(&self) -> u64 {
        if self.end < self.start {
            0
        } else {
            self.end.saturating_sub(self.start).saturating_add(1)
        }
    }

    /// Bytes still missing from this range.
    pub fn remaining(&self) -> u64 {
        self.len().saturating_sub(self.done)
    }

    pub fn is_empty(&self) -> bool {
        self.end < self.start
    }

    pub fn is_complete(&self) -> bool {
        self.done >= self.len()
    }

    /// Next byte offset the engine should request, if any.
    pub fn next_offset(&self) -> Option<u64> {
        if self.is_complete() {
            None
        } else {
            Some(self.start.saturating_add(self.done))
        }
    }
}

/// Split a known total size into `count` contiguous inclusive ranges.
/// If size is smaller than count, produces one segment per remaining byte.
pub fn plan_segments(total_bytes: u64, count: u32) -> Vec<Segment> {
    if total_bytes == 0 || count == 0 {
        return Vec::new();
    }
    let n = (count as u64).min(total_bytes) as u32;
    let chunk = total_bytes / n as u64;
    let extra = total_bytes % n as u64;
    let mut out = Vec::with_capacity(n as usize);
    let mut start = 0u64;
    for i in 0..n {
        let len = chunk + if (i as u64) < extra { 1 } else { 0 };
        let end = start + len - 1;
        out.push(Segment { index: i, start, end, done: 0 });
        start = end + 1;
    }
    out
}

/// Durable description of a download job; serialised into the state store.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadJob {
    pub id: DownloadId,
    pub url: String,
    pub destination: String,
    /// True when the engine picked the destination and may use server filename metadata.
    #[serde(default)]
    pub auto_destination: bool,
    pub status: DownloadStatus,
    pub total_bytes: Option<u64>,
    /// Progress for sequential transfers whose total size is unknown.
    #[serde(default)]
    pub stream_bytes_done: u64,
    pub segments: Vec<Segment>,
    /// Strong validator for safe resume.
    pub etag: Option<String>,
    /// Weak/time validator for safe resume.
    pub last_modified: Option<String>,
    /// Extra request headers (cookies, referer, auth) captured from the browser.
    #[serde(default)]
    pub headers: HashMap<String, String>,
    /// Last error message when status is Failed.
    #[serde(default)]
    pub error: Option<String>,
}

impl DownloadJob {
    pub fn bytes_done(&self) -> u64 {
        let done = self
            .segments
            .iter()
            .fold(self.stream_bytes_done, |done, segment| {
                done.saturating_add(segment.done.min(segment.len()))
            });
        self.total_bytes.map_or(done, |total| done.min(total))
    }

    pub fn is_complete(&self) -> bool {
        if self.segments.is_empty() {
            return self
                .total_bytes
                .map(|total| self.stream_bytes_done >= total)
                .unwrap_or(false);
        }
        self.segments.iter().all(|s| s.is_complete())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_segments_covers_exact_range() {
        let segs = plan_segments(100, 8);
        assert_eq!(segs.len(), 8);
        assert_eq!(segs.first().unwrap().start, 0);
        assert_eq!(segs.last().unwrap().end, 99);
        let mut cursor = 0u64;
        for s in &segs {
            assert_eq!(s.start, cursor);
            cursor = s.end + 1;
        }
        assert_eq!(cursor, 100);

        let maximum = plan_segments(u64::MAX, 8);
        assert_eq!(maximum.first().unwrap().start, 0);
        assert_eq!(maximum.last().unwrap().end, u64::MAX - 1);
        assert_eq!(
            maximum
                .iter()
                .fold(0u64, |sum, segment| sum.saturating_add(segment.len())),
            u64::MAX
        );
    }

    #[test]
    fn plan_segments_handles_small_files() {
        let segs = plan_segments(3, 8);
        assert_eq!(segs.len(), 3);
        for s in &segs {
            assert_eq!(s.len(), 1);
        }
        assert!(plan_segments(0, 8).is_empty());
        assert!(plan_segments(100, 0).is_empty());
    }

    #[test]
    fn segment_progress_semantics() {
        let mut s = Segment { index: 0, start: 10, end: 19, done: 0 };
        assert_eq!(s.len(), 10);
        assert_eq!(s.remaining(), 10);
        assert_eq!(s.next_offset(), Some(10));
        s.done = 4;
        assert_eq!(s.next_offset(), Some(14));
        s.done = 10;
        assert!(s.is_complete());
        assert_eq!(s.next_offset(), None);
        assert_eq!(s.remaining(), 0);
    }

    #[test]
    fn malformed_segment_bounds_do_not_underflow_progress_math() {
        let segment = Segment { index: 0, start: 20, end: 10, done: 1 };
        assert!(segment.is_empty());
        assert_eq!(segment.len(), 0);
        assert_eq!(segment.remaining(), 0);
        assert!(segment.is_complete());
        assert_eq!(segment.next_offset(), None);
    }

    #[test]
    fn sequential_unknown_size_progress_roundtrips_and_completes() {
        let job = DownloadJob {
            id: "stream".into(),
            url: "https://example.test/stream".into(),
            destination: "stream.bin".into(),
            auto_destination: true,
            status: DownloadStatus::Completed,
            total_bytes: Some(42),
            stream_bytes_done: 42,
            segments: Vec::new(),
            etag: None,
            last_modified: None,
            headers: HashMap::new(),
            error: None,
        };
        let decoded: DownloadJob = serde_json::from_slice(&serde_json::to_vec(&job).unwrap()).unwrap();
        assert_eq!(decoded.bytes_done(), 42);
        assert!(decoded.is_complete());
        let mut inconsistent = decoded;
        inconsistent.stream_bytes_done = 60;
        assert_eq!(inconsistent.bytes_done(), 42);
        inconsistent.stream_bytes_done = 0;
        inconsistent.segments.push(Segment { index: 0, start: 0, end: 9, done: 99 });
        assert_eq!(inconsistent.bytes_done(), 10);
    }

    #[test]
    fn job_status_roundtrip() {
        for st in [
            DownloadStatus::Queued,
            DownloadStatus::Connecting,
            DownloadStatus::Downloading,
            DownloadStatus::Paused,
            DownloadStatus::Muxing,
            DownloadStatus::Completed,
            DownloadStatus::Failed,
            DownloadStatus::Cancelled,
        ] {
            let mut headers = HashMap::new();
            headers.insert("referer".to_string(), "https://example.com".to_string());
            let j = DownloadJob {
                id: "j1".into(),
                url: "https://example.com/f".into(),
                destination: "f".into(),
                auto_destination: false,
                status: st,
                total_bytes: Some(100),
                stream_bytes_done: 0,
                segments: plan_segments(100, 4),
                etag: Some("\"abc\"".into()),
                last_modified: None,
                headers,
                error: None,
            };
            let js = serde_json::to_string(&j).unwrap();
            let back: DownloadJob = serde_json::from_str(&js).unwrap();
            assert_eq!(back.status, st);
            assert_eq!(back.segments.len(), 4);
            assert_eq!(back.bytes_done(), 0);
            assert_eq!(back.headers.get("referer").map(String::as_str), Some("https://example.com"));
            assert!(!back.is_complete());
        }
    }

    #[test]
    fn old_state_without_new_fields_still_loads() {
        let old = r#"{
            "id":"j1","url":"https://example.com/f","destination":"f",
            "status":"downloading","total_bytes":10,
            "segments":[{"index":0,"start":0,"end":9,"done":0}],
            "etag":null,"last_modified":null
        }"#;
        let job: DownloadJob = serde_json::from_str(old).unwrap();
        assert!(job.headers.is_empty());
        assert!(job.error.is_none());
        assert!(!job.auto_destination);
        assert_eq!(job.stream_bytes_done, 0);
    }
}
