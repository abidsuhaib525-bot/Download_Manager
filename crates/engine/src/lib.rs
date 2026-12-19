//! MyDLM download engine: segmented HTTP download, resume, queue, IPC server.

pub mod cli;
pub mod ipc;
mod job;
mod state;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use mydlm_core::{DownloadId, DownloadJob, DownloadStatus};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{broadcast, Semaphore, watch};
use tokio_util::sync::CancellationToken;

pub use state::StateStore;

#[derive(Debug, Error)]
pub enum EngineError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("http: {0}")]
    Http(#[from] reqwest::Error),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("invalid: {0}")]
    Invalid(String),
}

/// Engine configuration. All tunables live here, nothing hard-coded.
#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub download_dir: PathBuf,
    pub state_dir: PathBuf,
    /// Max parallel jobs.
    pub concurrency: usize,
    /// Byte-range segments per job.
    pub segments: u32,
    /// Optional HTTP/SOCKS proxy URL, e.g. `http://127.0.0.1:8080`.
    pub proxy: Option<String>,
    /// Optional global speed ceiling in bytes/second.
    pub speed_limit_bps: Option<u64>,
}

impl Default for EngineConfig {
    fn default() -> Self {
        let home = std::env::var("USERPROFILE")
            .or_else(|_| std::env::var("HOME"))
            .unwrap_or_else(|_| ".".to_string());
        let base = PathBuf::from(home);
        Self {
            download_dir: base.join("Downloads").join("MyDLM"),
            state_dir: base.join("AppData").join("Local").join("MyDLM").join("state"),
            concurrency: 4,
            segments: 8,
            proxy: None,
            speed_limit_bps: None,
        }
    }
}

/// Events emitted by the engine to subscribers (UI, IPC, host).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum EngineEvent {
    Progress {
        id: DownloadId,
        bytes_done: u64,
        total_bytes: Option<u64>,
        bytes_per_sec: u64,
    },
    State {
        id: DownloadId,
        status: DownloadStatus,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveConfig {
    /// Byte-range segments used when a job is planned or resumed.
    pub segments: u32,
    /// Global speed ceiling in bytes/second; None = unlimited.
    pub speed_limit_bps: Option<u64>,
}

struct Inner {
    config: EngineConfig,
    /// Runtime-tunable settings pushed by the UI.
    live: Mutex<LiveConfig>,
    state: StateStore,
    client: reqwest::Client,
    jobs: Mutex<HashMap<DownloadId, JobHandle>>,
    events: broadcast::Sender<EngineEvent>,
    sem: Arc<Semaphore>,
    seq: AtomicU64,
}

struct JobHandle {
    control: Arc<Mutex<Option<job::Control>>>,
    cancel: CancellationToken,
    finished_tx: Arc<watch::Sender<bool>>,
}

/// The engine. Cheap to clone via Arc inside; all entry points share one queue.
#[derive(Clone)]
pub struct Engine {
    inner: Arc<Inner>,
}

impl Engine {
    pub fn new(config: EngineConfig) -> Result<Self, EngineError> {
        std::fs::create_dir_all(&config.download_dir)?;
        let state = StateStore::new(&config.state_dir)?;

        let mut builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .user_agent("MyDLM/0.1");
        if let Some(p) = &config.proxy {
            if !p.trim().is_empty() {
                builder = builder.proxy(reqwest::Proxy::all(p)?);
            }
        }
        let client = builder.build()?;

        let (events, _) = broadcast::channel(2048);
        let sem = Arc::new(Semaphore::new(config.concurrency.max(1)));

        let live = LiveConfig {
            segments: config.segments.clamp(1, 16),
            speed_limit_bps: config.speed_limit_bps.filter(|b| *b > 0),
        };
        let inner = Arc::new(Inner {
            config,
            live: Mutex::new(live),
            state,
            client,
            jobs: Mutex::new(HashMap::new()),
            events,
            sem,
            seq: AtomicU64::new(0),
        });

        // Crash recovery: anything that was in flight is now paused and resumable.
        for mut job in inner.state.list()? {
            if matches!(
                job.status,
                DownloadStatus::Queued
                    | DownloadStatus::Connecting
                    | DownloadStatus::Downloading
                    | DownloadStatus::Muxing
            ) {
                job.status = DownloadStatus::Paused;
                inner.state.save(&job)?;
            }
        }

        Ok(Self { inner })
    }

    pub fn state(&self) -> &StateStore {
        &self.inner.state
    }

    /// Current runtime-tunable settings.
    pub fn live_config(&self) -> LiveConfig {
        *self.inner.live.lock().unwrap()
    }

    /// Apply runtime settings: segments (1..=16) and optional speed ceiling in
    /// bytes/second (0 clears the ceiling). Affects jobs planned afterwards.
    pub fn configure(
        &self,
        segments: Option<u32>,
        speed_limit_bps: Option<Option<u64>>,
    ) -> Result<LiveConfig, EngineError> {
        let mut live = self.inner.live.lock().unwrap();
        if let Some(seg) = segments {
            if !(1..=16).contains(&seg) {
                return Err(EngineError::Invalid("segments must be 1..=16".into()));
            }
            live.segments = seg;
        }
        if let Some(limit) = speed_limit_bps {
            live.speed_limit_bps = limit.filter(|b| *b > 0);
        }
        Ok(*live)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<EngineEvent> {
        self.inner.events.subscribe()
    }

    fn next_id(&self) -> String {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seq = self.inner.seq.fetch_add(1, Ordering::Relaxed);
        format!("job-{nanos}-{seq}")
    }

    /// Queue a new download. Returns the job id.
    pub fn enqueue(
        &self,
        url: impl Into<String>,
        destination: Option<PathBuf>,
        headers: HashMap<String, String>,
    ) -> Result<DownloadId, EngineError> {
        let url = url.into();
        if url.trim().is_empty() {
            return Err(EngineError::Invalid("empty url".into()));
        }
        let id = self.next_id();
        let dest = destination
            .unwrap_or_else(|| default_destination(&self.inner.config.download_dir, &url, &id));
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let job = DownloadJob {
            id: id.clone(),
            url,
            destination: dest.to_string_lossy().into_owned(),
            status: DownloadStatus::Queued,
            total_bytes: None,
            segments: Vec::new(),
            etag: None,
            last_modified: None,
            headers,
            error: None,
        };
        self.inner.state.save(&job)?;
        self.spawn_runner(job);
        Ok(id)
    }

    fn spawn_runner(&self, job: DownloadJob) {
        let id = job.id.clone();
        let control = Arc::new(Mutex::new(None));
        let cancel = CancellationToken::new();
        let (finished_tx, _) = watch::channel(false);
        let finished_tx = Arc::new(finished_tx);

        self.inner.jobs.lock().unwrap().insert(
            id.clone(),
            JobHandle {
                control: control.clone(),
                cancel: cancel.clone(),
                finished_tx: finished_tx.clone(),
            },
        );

        let inner = self.inner.clone();
        let job_id = job.id.clone();
        tokio::spawn(async move {
            job::run(inner, job_id, cancel, control).await;
            let _ = finished_tx.send(true);
        });
    }

    /// Persisted state of one job.
    pub fn get(&self, id: &str) -> Result<DownloadJob, EngineError> {
        self.inner.state.load(id)
    }

    /// All persisted jobs.
    pub fn list(&self) -> Result<Vec<DownloadJob>, EngineError> {
        self.inner.state.list()
    }

    async fn wait_finished(handle: &JobHandle) {
        let mut rx = handle.finished_tx.subscribe();
        if *rx.borrow() {
            return;
        }
        let _ = tokio::time::timeout(Duration::from_secs(5), async {
            while !*rx.borrow() {
                if rx.changed().await.is_err() {
                    break;
                }
            }
        })
        .await;
    }

    fn prune(&self) {
        self.inner.jobs.lock().unwrap().retain(|_, h| !*h.finished_tx.borrow());
    }

    /// Pause a running job. Partial data and state are kept for resume.
    pub async fn pause(&self, id: &str) -> Result<(), EngineError> {
        self.prune();
        let (control, cancel, finished_tx) = {
            let jobs = self.inner.jobs.lock().unwrap();
            match jobs.get(id) {
                Some(h) => (h.control.clone(), h.cancel.clone(), h.finished_tx.clone()),
                None => return Err(EngineError::NotFound(id.to_string())),
            }
        };
        job::set_control(&control, job::Control::Pause);
        cancel.cancel();
        let h = JobHandle { control, cancel, finished_tx };
        Self::wait_finished(&h).await;
        self.prune();
        Ok(())
    }

    /// Cancel a job: state and partial file are removed.
    pub async fn cancel(&self, id: &str) -> Result<(), EngineError> {
        self.prune();
        let (control, cancel, finished_tx) = {
            let jobs = self.inner.jobs.lock().unwrap();
            match jobs.get(id) {
                Some(h) => (h.control.clone(), h.cancel.clone(), h.finished_tx.clone()),
                None => return Err(EngineError::NotFound(id.to_string())),
            }
        };
        job::set_control(&control, job::Control::Cancel);
        cancel.cancel();
        let h = JobHandle { control, cancel, finished_tx };
        Self::wait_finished(&h).await;
        self.prune();
        Ok(())
    }

    /// Resume a paused or failed job.
    pub fn resume(&self, id: &str) -> Result<(), EngineError> {
        self.prune();
        if let Some(h) = self.inner.jobs.lock().unwrap().get(id) {
            if !*h.finished_tx.borrow() {
                return Err(EngineError::Invalid(format!("job {id} is already running")));
            }
        }
        let mut job = self.inner.state.load(id)?;
        match job.status {
            DownloadStatus::Paused | DownloadStatus::Failed => {}
            DownloadStatus::Completed => return Err(EngineError::Invalid(format!("job {id} already completed"))),
            other => return Err(EngineError::Invalid(format!("job {id} cannot resume from {other}"))),
        }
        job.error = None;
        job.status = DownloadStatus::Queued;
        self.inner.state.save(&job)?;
        self.spawn_runner(job);
        Ok(())
    }
}

fn default_destination(dir: &std::path::Path, url: &str, id: &str) -> PathBuf {
    let without_query = url.split(['?', '#']).next().unwrap_or(url);
    let raw = without_query
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(id);
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' })
        .take(120)
        .collect();
    let name = if cleaned.is_empty() { format!("{id}.bin") } else { cleaned };
    dir.join(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_destination_strips_query_and_sanitises() {
        let dir = std::path::Path::new("C:\\dl");
        let p = default_destination(dir, "https://x.test/a/b/my%20file.mp4?token=abc", "job-1");
        assert_eq!(p.file_name().unwrap().to_string_lossy(), "my_20file.mp4");
        let p2 = default_destination(dir, "https://x.test/", "job-2");
        assert_eq!(p2.file_name().unwrap().to_string_lossy(), "job-2");
    }
}
