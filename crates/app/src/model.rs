//! View model: job rows, filters, sorting, and a byte-rate estimator.

use std::collections::HashMap;
use std::time::Instant;

use mydlm_classify::{FileKind, FileTypeDb};
use mydlm_core::{DownloadJob, DownloadStatus, Segment};

pub fn bytes_done(segments: &[Segment]) -> u64 {
    segments.iter().fold(0u64, |total, segment| {
        total.saturating_add(segment.done.min(segment.len()))
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    Video,
    Audio,
    Image,
    Document,
    Archive,
    Program,
    Data,
    Other,
}

impl Category {
    pub fn from_kind(kind: FileKind) -> Self {
        match kind {
            FileKind::Video => Category::Video,
            FileKind::Audio => Category::Audio,
            FileKind::Image => Category::Image,
            FileKind::Document => Category::Document,
            FileKind::Archive => Category::Archive,
            FileKind::Program => Category::Program,
            FileKind::Data | FileKind::Font => Category::Data,
            FileKind::Other => Category::Other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    All,
    Downloading,
    Completed,
    Paused,
    Failed,
    Video,
    Audio,
    Documents,
    Archives,
    Programs,
    Other,
}

impl Filter {
    pub fn is_active_status(status: DownloadStatus) -> bool {
        matches!(
            status,
            DownloadStatus::Queued
                | DownloadStatus::Connecting
                | DownloadStatus::Downloading
                | DownloadStatus::Muxing
        )
    }

    pub fn accepts(self, row: &JobRow) -> bool {
        match self {
            Filter::All => true,
            Filter::Downloading => Self::is_active_status(row.status),
            Filter::Completed => row.status == DownloadStatus::Completed,
            Filter::Paused => row.status == DownloadStatus::Paused,
            Filter::Failed => matches!(row.status, DownloadStatus::Failed | DownloadStatus::Cancelled),
            Filter::Video => row.category == Category::Video,
            Filter::Audio => row.category == Category::Audio,
            Filter::Documents => row.category == Category::Document,
            Filter::Archives => row.category == Category::Archive,
            Filter::Programs => row.category == Category::Program,
            Filter::Other => matches!(row.category, Category::Other | Category::Data | Category::Image),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortBy {
    Name,
    Size,
    Progress,
    Status,
}

#[derive(Debug, Clone)]
pub struct JobRow {
    pub id: String,
    pub url: String,
    pub filename: String,
    pub destination: String,
    pub host: String,
    pub status: DownloadStatus,
    pub total: Option<u64>,
    pub done: u64,
    pub error: Option<String>,
    pub category: Category,
    pub headers: usize,
}

impl JobRow {
    pub fn from_job(db: &FileTypeDb, job: &DownloadJob) -> Self {
        let filename = std::path::Path::new(&job.destination)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .or_else(|| crate::format::file_name_from_url(&job.url))
            .unwrap_or_else(|| job.url.clone());
        let classification = db.classify(&[], Some(&filename), None);
        Self {
            id: job.id.clone(),
            url: job.url.clone(),
            filename,
            destination: job.destination.clone(),
            host: crate::format::host_of(&job.url),
            status: job.status,
            total: job.total_bytes,
            done: job.bytes_done(),
            error: job.error.clone(),
            category: Category::from_kind(classification.kind),
            headers: job.headers.len(),
        }
    }

    pub fn fraction(&self) -> Option<f32> {
        let total = self.total?;
        if total == 0 {
            return Some(1.0);
        }
        Some((self.done as f32 / total as f32).clamp(0.0, 1.0))
    }

    pub fn percent_label(&self) -> String {
        match crate::format::percent(self.done, self.total) {
            Some(p) => format!("{p}%"),
            None => String::new(),
        }
    }

    pub fn matches_search(&self, needle: &str) -> bool {
        let needle = needle.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return true;
        }
        self.filename.to_ascii_lowercase().contains(&needle)
            || self.host.contains(&needle)
            || self.url.to_ascii_lowercase().contains(&needle)
    }
}

/// Filter + search + sort in one pass (stable for equal keys).
pub fn visible_rows(rows: &[JobRow], filter: Filter, search: &str, sort: SortBy) -> Vec<JobRow> {
    let mut out: Vec<JobRow> = rows
        .iter()
        .filter(|r| filter.accepts(r) && r.matches_search(search))
        .cloned()
        .collect();
    match sort {
        SortBy::Name => out.sort_by(|a, b| {
            a.filename
                .to_ascii_lowercase()
                .cmp(&b.filename.to_ascii_lowercase())
        }),
        SortBy::Size => out.sort_by(|a, b| b.total.unwrap_or(0).cmp(&a.total.unwrap_or(0))),
        SortBy::Progress => out.sort_by(|a, b| {
            b.fraction()
                .unwrap_or(0.0)
                .partial_cmp(&a.fraction().unwrap_or(0.0))
                .unwrap_or(std::cmp::Ordering::Equal)
        }),
        SortBy::Status => out.sort_by_key(|r| status_rank(r.status)),
    }
    out
}

#[cfg(test)]
mod tests {
    use super::bytes_done;
    use mydlm_core::Segment;

    #[test]
    fn byte_progress_clamps_corrupt_segments_and_saturates_overflow() {
        let segments = [
            Segment { index: 0, start: 0, end: 9, done: u64::MAX },
            Segment { index: 1, start: 10, end: 19, done: 5 },
            Segment { index: 2, start: 30, end: 20, done: 9 },
        ];
        assert_eq!(bytes_done(&segments), 15);
        let huge = [
            Segment { index: 0, start: 0, end: u64::MAX - 1, done: u64::MAX - 1 },
            Segment { index: 1, start: 0, end: 1, done: 2 },
        ];
        assert_eq!(bytes_done(&huge), u64::MAX);
    }
}

fn status_rank(status: DownloadStatus) -> u8 {
    match status {
        DownloadStatus::Downloading => 0,
        DownloadStatus::Connecting => 1,
        DownloadStatus::Muxing => 2,
        DownloadStatus::Queued => 3,
        DownloadStatus::Paused => 4,
        DownloadStatus::Failed => 5,
        DownloadStatus::Cancelled => 6,
        DownloadStatus::Completed => 7,
    }
}

/// Short status key used by the status pill.
pub fn status_key(status: DownloadStatus) -> &'static str {
    match status {
        DownloadStatus::Queued => "queued",
        DownloadStatus::Connecting => "connecting",
        DownloadStatus::Downloading => "downloading",
        DownloadStatus::Paused => "paused",
        DownloadStatus::Muxing => "muxing",
        DownloadStatus::Completed => "completed",
        DownloadStatus::Failed => "failed",
        DownloadStatus::Cancelled => "cancelled",
    }
}

/// Exponential moving average of per-job byte rates from periodic snapshots.
#[derive(Debug, Default)]
pub struct SpeedTracker {
    samples: HashMap<String, (Instant, u64, f64)>,
    total_bps: f64,
}

pub struct SpeedReport {
    pub total_bps: u64,
    pub per_job: HashMap<String, u64>,
}

impl SpeedTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.samples.clear();
        self.total_bps = 0.0;
    }

    /// Feed a snapshot; rates are smoothed so the UI does not jitter.
    pub fn update(&mut self, rows: &[JobRow], now: Instant) -> SpeedReport {
        let mut per_job = HashMap::new();
        let mut keep = HashMap::new();
        for row in rows {
            if !Filter::is_active_status(row.status) {
                continue;
            }
            if let Some((last_time, last_done, last_bps)) = self.samples.get(&row.id) {
                let elapsed = now.saturating_duration_since(*last_time).as_secs_f64();
                if elapsed >= 0.05 {
                    let delta = row.done.saturating_sub(*last_done);
                    let instant = delta as f64 / elapsed;
                    // Ignore progress regressions (resume restarts) instead of spiking.
                    let blended = if delta == 0 {
                        last_bps * 0.55
                    } else {
                        last_bps * 0.4 + instant * 0.6
                    };
                    let bps = blended.max(0.0);
                    per_job.insert(row.id.clone(), bps as u64);
                    keep.insert(row.id.clone(), (now, row.done, bps));
                } else {
                    keep.insert(row.id.clone(), (*last_time, *last_done, *last_bps));
                    per_job.insert(row.id.clone(), *last_bps as u64);
                }
            } else {
                keep.insert(row.id.clone(), (now, row.done, 0.0));
                per_job.insert(row.id.clone(), 0);
            }
        }
        self.samples = keep;
        let total = per_job.values().sum::<u64>() as f64;
        self.total_bps = self.total_bps * 0.4 + total * 0.6;
        SpeedReport { total_bps: self.total_bps as u64, per_job }
    }

    pub fn total_bps(&self) -> u64 {
        self.total_bps as u64
    }
}
