//! MyDLM download engine: segmented HTTP download, resume, queue, IPC server.

pub mod cli;
pub mod ipc;
mod job;
mod state;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use mydlm_core::{DownloadId, DownloadJob, DownloadStatus};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{broadcast, watch, Mutex as AsyncMutex, Notify};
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

fn home_directory() -> String {
    std::env::var("USERPROFILE")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| std::env::var("HOME").ok().filter(|value| !value.trim().is_empty()))
        .unwrap_or_else(|| ".".to_string())
}

fn state_dir_from(
    local_appdata: Option<&str>,
    xdg_state_home: Option<&str>,
    home: Option<&str>,
    windows: bool,
) -> PathBuf {
    let home = home.filter(|value| !value.trim().is_empty()).unwrap_or(".");
    if windows {
        if let Some(local) = local_appdata.filter(|value| !value.trim().is_empty()) {
            return PathBuf::from(local).join("MyDLM").join("state");
        }
        return PathBuf::from(home)
            .join("AppData")
            .join("Local")
            .join("MyDLM")
            .join("state");
    }
    if let Some(state_home) = xdg_state_home.filter(|value| !value.trim().is_empty()) {
        return PathBuf::from(state_home).join("mydlm");
    }
    PathBuf::from(home)
        .join(".local")
        .join("state")
        .join("mydlm")
}

fn default_state_dir() -> PathBuf {
    let local_appdata = std::env::var("LOCALAPPDATA").ok();
    let xdg_state_home = std::env::var("XDG_STATE_HOME").ok();
    let home = home_directory();
    state_dir_from(
        local_appdata.as_deref(),
        xdg_state_home.as_deref(),
        Some(&home),
        cfg!(windows),
    )
}

fn legacy_state_dir() -> PathBuf {
    PathBuf::from(home_directory())
        .join("AppData")
        .join("Local")
        .join("MyDLM")
        .join("state")
}

fn migrate_legacy_state(current: &StateStore, legacy: &StateStore) -> Result<(), EngineError> {
    let marker = current.dir().join(".legacy-state-migrated-v1");
    if std::fs::read(&marker).is_ok_and(|data| data.as_slice() == b"complete") {
        return Ok(());
    }
    for job in legacy.list()? {
        if current.load(&job.id).is_err() {
            current.save(&job)?;
        }
    }
    let temp_marker = marker.with_extension("tmp");
    std::fs::write(&temp_marker, b"complete")?;
    if marker.exists() {
        std::fs::remove_file(&marker)?;
    }
    std::fs::rename(temp_marker, marker)?;
    Ok(())
}

impl Default for EngineConfig {
    fn default() -> Self {
        let base = PathBuf::from(home_directory());
        let state_dir = default_state_dir();
        Self {
            download_dir: base.join("Downloads").join("MyDLM"),
            state_dir,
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
    /// Maximum concurrently active downloads.
    pub concurrency: usize,
    /// Byte-range segments used when a job is planned or resumed.
    pub segments: u32,
    /// Global speed ceiling in bytes/second; None = unlimited.
    pub speed_limit_bps: Option<u64>,
}

struct JobLimiter {
    active: AtomicUsize,
    limit: AtomicUsize,
    changed: Notify,
}

struct JobPermit(Arc<JobLimiter>);

struct SpeedBucket {
    tokens: f64,
    updated: Instant,
}

impl JobLimiter {
    fn new(limit: usize) -> Arc<Self> {
        Arc::new(Self {
            active: AtomicUsize::new(0),
            limit: AtomicUsize::new(limit.max(1)),
            changed: Notify::new(),
        })
    }

    fn set_limit(&self, limit: usize) {
        self.limit.store(limit.max(1), Ordering::Release);
        self.changed.notify_one();
    }

    async fn acquire(self: &Arc<Self>) -> JobPermit {
        loop {
            let notified = self.changed.notified();
            let limit = self.limit.load(Ordering::Acquire);
            let active = self.active.load(Ordering::Acquire);
            if active < limit
                && self
                    .active
                    .compare_exchange(active, active + 1, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                if active + 1 < limit {
                    self.changed.notify_one();
                }
                return JobPermit(self.clone());
            }
            notified.await;
        }
    }
}

impl Drop for JobPermit {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::AcqRel);
        self.0.changed.notify_one();
    }
}

struct Inner {
    download_dir: Mutex<PathBuf>,
    /// Runtime-tunable settings pushed by the UI.
    live: Mutex<LiveConfig>,
    state: StateStore,
    client: reqwest::Client,
    jobs: Mutex<HashMap<DownloadId, JobHandle>>,
    /// Serializes lifecycle operations so enqueue/resume/cancel cannot race
    /// destination reservation or persisted-state removal.
    lifecycle_lock: Mutex<()>,
    events: broadcast::Sender<EngineEvent>,
    limiter: Arc<JobLimiter>,
    speed_bucket: AsyncMutex<SpeedBucket>,
    speed_generation: watch::Sender<u64>,
    seq: AtomicU64,
}

impl Inner {
    /// Apply one aggregate byte-rate limit across every active job and segment.
    pub(crate) async fn throttle(&self, bytes: usize, cancel: &CancellationToken) -> bool {
        let mut speed_changes = self.speed_generation.subscribe();
        if bytes == 0 {
            return !cancel.is_cancelled();
        }
        loop {
            let Some(rate) = self.live.lock().unwrap().speed_limit_bps.filter(|rate| *rate > 0) else {
                return !cancel.is_cancelled();
            };
            let mut bucket = tokio::select! {
                _ = cancel.cancelled() => return false,
                guard = self.speed_bucket.lock() => guard,
            };
            let now = Instant::now();
            let capacity = (rate as f64).max(bytes as f64);
            let elapsed = now.duration_since(bucket.updated).as_secs_f64();
            bucket.tokens = (bucket.tokens + elapsed * rate as f64).min(capacity);
            bucket.updated = now;
            let needed = bytes as f64;
            if bucket.tokens >= needed {
                bucket.tokens -= needed;
                return true;
            }
            let wait_seconds = ((needed - bucket.tokens) / rate as f64).min(60.0);
            let wait = Duration::from_secs_f64(wait_seconds);
            bucket.tokens = 0.0;
            drop(bucket);
            tokio::select! {
                _ = cancel.cancelled() => return false,
                changed = speed_changes.changed() => {
                    if changed.is_err() {
                        return false;
                    }
                },
                _ = tokio::time::sleep(wait) => {}
            }
        }
    }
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
        if config.state_dir == default_state_dir() {
            let legacy_dir = legacy_state_dir();
            if legacy_dir != config.state_dir && legacy_dir.exists() {
                let legacy_state = StateStore::new(&legacy_dir)?;
                migrate_legacy_state(&state, &legacy_state)?;
            }
        }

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
        let (speed_generation, _) = watch::channel(0u64);
        let limiter = JobLimiter::new(config.concurrency.clamp(1, 16));

        let live = LiveConfig {
            concurrency: config.concurrency.clamp(1, 16),
            segments: config.segments.clamp(1, 16),
            speed_limit_bps: config.speed_limit_bps.filter(|b| *b > 0),
        };
        let inner = Arc::new(Inner {
            download_dir: Mutex::new(config.download_dir.clone()),
            live: Mutex::new(live),
            state,
            client,
            jobs: Mutex::new(HashMap::new()),
            lifecycle_lock: Mutex::new(()),
            events,
            limiter,
            speed_bucket: AsyncMutex::new(SpeedBucket { tokens: 0.0, updated: Instant::now() }),
            speed_generation,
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

    /// Apply runtime concurrency/segment limits, optional speed ceiling (0
    /// clears it), and a future-download destination directory.
    pub fn configure(
        &self,
        concurrency: Option<usize>,
        segments: Option<u32>,
        speed_limit_bps: Option<Option<u64>>,
        download_dir: Option<PathBuf>,
    ) -> Result<LiveConfig, EngineError> {
        if concurrency.is_some_and(|limit| !(1..=16).contains(&limit)) {
            return Err(EngineError::Invalid("concurrency must be 1..=16".into()));
        }
        if segments.is_some_and(|seg| !(1..=16).contains(&seg)) {
            return Err(EngineError::Invalid("segments must be 1..=16".into()));
        }
        if let Some(dir) = &download_dir {
            if dir.as_os_str().is_empty() {
                return Err(EngineError::Invalid("download directory cannot be empty".into()));
            }
            std::fs::create_dir_all(dir)?;
        }
        let mut live = self.inner.live.lock().unwrap();
        if let Some(limit) = concurrency {
            live.concurrency = limit;
            self.inner.limiter.set_limit(limit);
        }
        if let Some(seg) = segments {
            live.segments = seg;
        }
        if let Some(limit) = speed_limit_bps {
            live.speed_limit_bps = limit.filter(|b| *b > 0);
            self.inner
                .speed_generation
                .send_modify(|generation| *generation = generation.wrapping_add(1));
        }
        if let Some(dir) = download_dir {
            *self.inner.download_dir.lock().unwrap() = dir;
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
    ///
    /// Requires an active Tokio runtime; otherwise returns an error without
    /// persisting the job.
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
        validate_download_request(&url, &headers)?;
        if let Some(path) = destination.as_ref() {
            if path.as_os_str().is_empty() || path.file_name().is_none() {
                return Err(EngineError::Invalid(
                    "destination must name a file".into(),
                ));
            }
        }
        let runtime = tokio::runtime::Handle::try_current().map_err(|_| {
            EngineError::Invalid("enqueue requires an active Tokio runtime".into())
        })?;
        let _lifecycle_guard = self.inner.lifecycle_lock.lock().unwrap();
        let id = self.next_id();
        let auto_destination = destination.is_none();
        let download_dir = self.inner.download_dir.lock().unwrap().clone();
        // Automatically chosen names must not silently overwrite an existing file
        // (or another queued download with the same URL-derived basename). Explicit
        // destinations retain the caller's overwrite semantics.
        let dest = match destination {
            Some(path) => path,
            None => {
                let candidate = default_destination(&download_dir, &url, &id);
                let reserved: Vec<String> = self
                    .inner
                    .state
                    .list()?
                    .into_iter()
                    .map(|job| job.destination)
                    .collect();
                unique_default_destination(
                    &download_dir,
                    candidate.file_name().unwrap_or_default().to_string_lossy().as_ref(),
                    &reserved,
                )
            }
        };
        job::ensure_regular_destination(&dest)?;
        if let Some(parent) = dest.parent().filter(|parent| !parent.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let job = DownloadJob {
            id: id.clone(),
            url,
            destination: dest.to_string_lossy().into_owned(),
            auto_destination,
            status: DownloadStatus::Queued,
            total_bytes: None,
            stream_bytes_done: 0,
            segments: Vec::new(),
            etag: None,
            last_modified: None,
            headers,
            error: None,
        };
        self.inner.state.save(&job)?;
        self.spawn_runner(job, runtime);
        Ok(id)
    }

    fn spawn_runner(&self, job: DownloadJob, runtime: tokio::runtime::Handle) {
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
        runtime.spawn(async move {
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

    async fn wait_finished(handle: &JobHandle) -> bool {
        let mut rx = handle.finished_tx.subscribe();
        if *rx.borrow() {
            return true;
        }
        tokio::time::timeout(Duration::from_secs(30), async {
            while !*rx.borrow() {
                if rx.changed().await.is_err() {
                    break;
                }
            }
        })
        .await
        .is_ok()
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
        if !Self::wait_finished(&h).await {
            self.prune();
            return Err(EngineError::Invalid(format!("timed out waiting for job {id} to pause")));
        }
        self.prune();
        Ok(())
    }

    /// Cancel a job: state and partial file are removed.
    pub async fn cancel(&self, id: &str) -> Result<(), EngineError> {
        self.prune();
        // Serialize inactive removal against resume so a runner cannot be
        // spawned between reading a persisted job and deleting its state.
        let active = {
            let _lifecycle_guard = self.inner.lifecycle_lock.lock().unwrap();
            let active = {
                let jobs = self.inner.jobs.lock().unwrap();
                jobs.get(id)
                    .map(|h| (h.control.clone(), h.cancel.clone(), h.finished_tx.clone()))
            };
            if active.is_none() {
                // Paused/failed jobs no longer have a runner handle, but the UI
                // still offers Remove. Serialize state removal against resume.
                let mut job = self.inner.state.load(id)?;
                if !matches!(
                    job.status,
                    DownloadStatus::Queued
                        | DownloadStatus::Connecting
                        | DownloadStatus::Paused
                        | DownloadStatus::Failed
                ) {
                    return Err(EngineError::Invalid(format!(
                        "job {id} cannot be cancelled from {}",
                        job.status
                    )));
                }
                job::cancel_persisted(&self.inner, &mut job)?;
            }
            active
        };
        if let Some((control, cancel, finished_tx)) = active {
            job::set_control(&control, job::Control::Cancel);
            cancel.cancel();
            let h = JobHandle { control, cancel, finished_tx };
            if !Self::wait_finished(&h).await {
                self.prune();
                return Err(EngineError::Invalid(format!("timed out waiting for job {id} to cancel")));
            }
            self.prune();
            return match self.inner.state.load(id) {
                Ok(job) => Err(EngineError::Invalid(
                    job.error
                        .unwrap_or_else(|| format!("cancellation left job in {} state", job.status)),
                )),
                Err(EngineError::NotFound(_)) => Ok(()),
                Err(error) => Err(error),
            };
        }
        Ok(())
    }

    /// Resume a paused or failed job.
    ///
    /// Requires an active Tokio runtime; otherwise leaves the persisted state unchanged.
    pub fn resume(&self, id: &str) -> Result<(), EngineError> {
        let runtime = tokio::runtime::Handle::try_current().map_err(|_| {
            EngineError::Invalid("resume requires an active Tokio runtime".into())
        })?;
        let _lifecycle_guard = self.inner.lifecycle_lock.lock().unwrap();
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
        self.spawn_runner(job, runtime);
        Ok(())
    }
}

fn validate_download_request(
    url: &str,
    headers: &HashMap<String, String>,
) -> Result<(), EngineError> {
    const MAX_URL_BYTES: usize = 64 * 1024;
    const MAX_REQUEST_HEADERS: usize = 64;
    const MAX_REQUEST_HEADER_BYTES: usize = 64 * 1024;
    if url.len() > MAX_URL_BYTES {
        return Err(EngineError::Invalid(format!(
            "download URL exceeds {MAX_URL_BYTES} bytes"
        )));
    }
    if headers.len() > MAX_REQUEST_HEADERS {
        return Err(EngineError::Invalid(format!(
            "too many request headers (maximum {MAX_REQUEST_HEADERS})"
        )));
    }
    let header_bytes = headers.iter().try_fold(0usize, |total, (name, value)| {
        total.checked_add(name.len())?.checked_add(value.len())
    });
    if header_bytes.map_or(true, |bytes| bytes > MAX_REQUEST_HEADER_BYTES) {
        return Err(EngineError::Invalid(format!(
            "request headers exceed {MAX_REQUEST_HEADER_BYTES} bytes"
        )));
    }

    let parsed = reqwest::Url::parse(url)
        .map_err(|e| EngineError::Invalid(format!("invalid download URL: {e}")))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(EngineError::Invalid(
            "download URL must be an absolute HTTP or HTTPS URL".into(),
        ));
    }

    for (name, value) in headers {
        let name = reqwest::header::HeaderName::from_bytes(name.as_bytes())
            .map_err(|e| EngineError::Invalid(format!("invalid request header name: {e}")))?;
        reqwest::header::HeaderValue::from_bytes(value.as_bytes())
            .map_err(|e| EngineError::Invalid(format!("invalid request header value: {e}")))?;
        if matches!(
            name.as_str(),
            "host" | "range" | "if-range" | "content-length" | "transfer-encoding"
        ) {
            return Err(EngineError::Invalid(format!(
                "request header {} is managed by the download engine",
                name.as_str()
            )));
        }
    }
    Ok(())
}

fn destination_is_reserved(candidate: &std::path::Path, reserved: &[String]) -> bool {
    let candidate = candidate.to_string_lossy();
    reserved.iter().any(|path| {
        #[cfg(windows)]
        {
            candidate.replace('/', "\\").eq_ignore_ascii_case(&path.replace('/', "\\"))
        }
        #[cfg(not(windows))]
        {
            candidate.as_ref() == path.as_str()
        }
    })
}

static DEFAULT_DESTINATION_FALLBACK: AtomicU64 = AtomicU64::new(0);

fn unique_default_destination(
    dir: &std::path::Path,
    filename: &str,
    reserved: &[String],
) -> PathBuf {
    let path = std::path::Path::new(filename);
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let ext = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();

    for n in 0..=9999u32 {
        let requested = if n == 0 {
            filename.to_string()
        } else {
            format!("{stem} ({n}){ext}")
        };
        let candidate = mydlm_fs::unique_path(dir, &requested);
        if !destination_is_reserved(&candidate, reserved) {
            return candidate;
        }
    }
    loop {
        let sequence = DEFAULT_DESTINATION_FALLBACK.fetch_add(1, Ordering::Relaxed);
        let requested = format!("{stem} ({}-{sequence}){ext}", std::process::id());
        let candidate = mydlm_fs::unique_path(dir, &requested);
        if !destination_is_reserved(&candidate, reserved) {
            return candidate;
        }
    }
}

fn default_destination(dir: &std::path::Path, url: &str, id: &str) -> PathBuf {
    let without_query = url.split(['?', '#']).next().unwrap_or(url);
    let raw = without_query
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(id);
    let decoded = job::percent_decode(raw).unwrap_or_else(|| raw.to_string());
    let cleaned: String = decoded
        .chars()
        .map(|c| if c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') { c } else { '_' })
        .take(120)
        .collect();
    let name = if cleaned.is_empty() { format!("{id}.bin") } else { cleaned };
    dir.join(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enqueue_without_runtime_fails_before_persisting_a_job() {
        let tmp = tempfile::tempdir().unwrap();
        let engine = Engine::new(EngineConfig {
            download_dir: tmp.path().join("downloads"),
            state_dir: tmp.path().join("state"),
            ..EngineConfig::default()
        })
        .unwrap();
        assert!(engine
            .enqueue("https://example.test/file.bin", None, HashMap::new())
            .is_err());
        assert!(engine.list().unwrap().is_empty());
    }

    #[test]
    fn resume_without_runtime_does_not_change_persisted_job_state() {
        let tmp = tempfile::tempdir().unwrap();
        let state_dir = tmp.path().join("state");
        let store = StateStore::new(state_dir.clone()).unwrap();
        let job = DownloadJob {
            id: "paused-without-runtime".into(),
            url: "https://example.test/file.bin".into(),
            destination: tmp.path().join("file.bin").to_string_lossy().into_owned(),
            auto_destination: true,
            status: DownloadStatus::Paused,
            total_bytes: None,
            stream_bytes_done: 0,
            segments: Vec::new(),
            etag: None,
            last_modified: None,
            headers: HashMap::new(),
            error: None,
        };
        store.save(&job).unwrap();
        let engine = Engine::new(EngineConfig {
            download_dir: tmp.path().join("downloads"),
            state_dir,
            ..EngineConfig::default()
        })
        .unwrap();
        assert!(engine.resume(&job.id).is_err());
        assert_eq!(engine.get(&job.id).unwrap().status, DownloadStatus::Paused);
    }

    #[test]
    fn legacy_state_migration_copies_only_missing_jobs() {
        let tmp = tempfile::tempdir().unwrap();
        let current = StateStore::new(tmp.path().join("new-state")).unwrap();
        let legacy = StateStore::new(tmp.path().join("legacy-state")).unwrap();
        let mut job = DownloadJob {
            id: "job-migrate".into(),
            url: "https://example.test/file".into(),
            destination: "file.bin".into(),
            auto_destination: true,
            status: DownloadStatus::Paused,
            total_bytes: Some(10),
            stream_bytes_done: 4,
            segments: mydlm_core::plan_segments(10, 1),
            etag: None,
            last_modified: None,
            headers: HashMap::new(),
            error: None,
        };
        legacy.save(&job).unwrap();
        std::fs::write(current.dir().join("job-migrate.json"), b"corrupt current state").unwrap();
        migrate_legacy_state(&current, &legacy).unwrap();
        assert_eq!(current.load(&job.id).unwrap().stream_bytes_done, 4);

        job.status = DownloadStatus::Completed;
        job.stream_bytes_done = 10;
        current.save(&job).unwrap();
        migrate_legacy_state(&current, &legacy).unwrap();
        assert_eq!(current.load(&job.id).unwrap().status, DownloadStatus::Completed);
        assert_eq!(legacy.load(&job.id).unwrap().status, DownloadStatus::Paused);
        current.remove(&job.id).unwrap();
        migrate_legacy_state(&current, &legacy).unwrap();
        assert!(current.load(&job.id).is_err());
    }

    #[test]
    fn default_state_directory_uses_platform_state_locations() {
        assert_eq!(
            state_dir_from(Some("local"), Some("xdg-state"), Some("home"), true),
            PathBuf::from("local/MyDLM/state")
        );
        assert_eq!(
            state_dir_from(None, None, Some("profile"), true),
            PathBuf::from("profile/AppData/Local/MyDLM/state")
        );
        assert_eq!(
            state_dir_from(None, Some("xdg-state"), Some("home"), false),
            PathBuf::from("xdg-state/mydlm")
        );
        assert_eq!(
            state_dir_from(None, None, Some("home"), false),
            PathBuf::from("home/.local/state/mydlm")
        );
    }

    #[tokio::test]
    async fn job_limiter_applies_live_concurrency_changes() {
        let limiter = JobLimiter::new(1);
        let first = limiter.acquire().await;
        let waiting_limiter = limiter.clone();
        let mut waiting = tokio::spawn(async move { waiting_limiter.acquire().await });
        assert!(tokio::time::timeout(Duration::from_millis(20), &mut waiting).await.is_err());
        limiter.set_limit(2);
        let second = tokio::time::timeout(Duration::from_secs(1), waiting).await.unwrap().unwrap();
        drop(first);
        drop(second);
    }

    #[tokio::test]
    async fn global_speed_limiter_waits_for_requested_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let config = EngineConfig {
            download_dir: tmp.path().join("downloads"),
            state_dir: tmp.path().join("state"),
            ..EngineConfig::default()
        };
        let engine = Engine::new(config).unwrap();
        engine.configure(None, None, Some(Some(100)), None).unwrap();
        let cancel = CancellationToken::new();
        let started = std::time::Instant::now();
        for _ in 0..10 {
            assert!(engine.inner.throttle(20, &cancel).await);
        }
        assert!(started.elapsed() >= Duration::from_millis(500));
    }

    #[tokio::test]
    async fn removing_speed_limit_releases_existing_waiters() {
        let tmp = tempfile::tempdir().unwrap();
        let engine = Engine::new(EngineConfig {
            download_dir: tmp.path().join("downloads"),
            state_dir: tmp.path().join("state"),
            ..EngineConfig::default()
        })
        .unwrap();
        engine.configure(None, None, Some(Some(1)), None).unwrap();
        let waiting_engine = engine.clone();
        let cancel = CancellationToken::new();
        let waiting_cancel = cancel.clone();
        let mut waiter = tokio::spawn(async move {
            waiting_engine.inner.throttle(10, &waiting_cancel).await
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        engine.configure(None, None, Some(None), None).unwrap();
        assert!(tokio::time::timeout(Duration::from_millis(500), &mut waiter)
            .await
            .unwrap()
            .unwrap());
    }

    #[test]
    fn live_configuration_updates_concurrency_and_is_atomic_on_invalid_input() {
        let tmp = tempfile::tempdir().unwrap();
        let config = EngineConfig {
            download_dir: tmp.path().join("downloads"),
            state_dir: tmp.path().join("state"),
            ..EngineConfig::default()
        };
        let engine = Engine::new(config).unwrap();
        let live = engine.configure(Some(6), Some(3), Some(Some(2048)), None).unwrap();
        assert_eq!(live.concurrency, 6);
        assert_eq!(live.segments, 3);
        assert_eq!(live.speed_limit_bps, Some(2048));
        assert!(engine.configure(Some(8), Some(0), None, None).is_err());
        assert_eq!(engine.live_config(), live);
    }

    #[tokio::test]
    async fn configure_changes_default_download_folder_for_future_jobs() {
        let tmp = tempfile::tempdir().unwrap();
        let engine = Engine::new(EngineConfig {
            download_dir: tmp.path().join("old"),
            state_dir: tmp.path().join("state"),
            ..EngineConfig::default()
        })
        .unwrap();
        let new_dir = tmp.path().join("new");
        engine.configure(None, None, None, Some(new_dir.clone())).unwrap();
        let id = engine
            .enqueue("http://127.0.0.1:1/live-folder.bin", None, HashMap::new())
            .unwrap();
        let job = engine.get(&id).unwrap();
        assert_eq!(std::path::Path::new(&job.destination).parent(), Some(new_dir.as_path()));
    }

    #[tokio::test]
    async fn cancel_removes_persisted_paused_jobs_and_known_partial_data() {
        let tmp = tempfile::tempdir().unwrap();
        let engine = Engine::new(EngineConfig {
            download_dir: tmp.path().join("downloads"),
            state_dir: tmp.path().join("state"),
            ..EngineConfig::default()
        })
        .unwrap();
        let destination = tmp.path().join("paused.bin");
        std::fs::write(&destination, b"partial").unwrap();
        let job = DownloadJob {
            id: "paused-cancel".into(),
            url: "https://example.test/file.bin".into(),
            destination: destination.to_string_lossy().into_owned(),
            auto_destination: false,
            status: DownloadStatus::Paused,
            total_bytes: Some(10),
            stream_bytes_done: 0,
            segments: vec![mydlm_core::Segment {
                index: 0,
                start: 0,
                end: 9,
                done: 7,
            }],
            etag: None,
            last_modified: None,
            headers: HashMap::new(),
            error: None,
        };
        engine.state().save(&job).unwrap();
        engine.cancel(&job.id).await.unwrap();
        assert!(!destination.exists());
        assert!(engine.get(&job.id).is_err());
    }

    #[tokio::test]
    async fn enqueue_accepts_a_bare_relative_destination_filename() {
        let tmp = tempfile::tempdir().unwrap();
        let engine = Engine::new(EngineConfig {
            download_dir: tmp.path().join("downloads"),
            state_dir: tmp.path().join("state"),
            ..EngineConfig::default()
        })
        .unwrap();
        let destination = PathBuf::from(format!("{}.bin", engine.next_id()));
        let id = engine
            .enqueue("http://127.0.0.1:1/file.bin", Some(destination.clone()), HashMap::new())
            .unwrap();
        engine.cancel(&id).await.unwrap();
        assert!(!destination.exists());
    }

    #[test]
    fn enqueue_rejects_invalid_explicit_destinations() {
        let tmp = tempfile::tempdir().unwrap();
        let engine = Engine::new(EngineConfig {
            download_dir: tmp.path().join("downloads"),
            state_dir: tmp.path().join("state"),
            ..EngineConfig::default()
        })
        .unwrap();
        assert!(engine
            .enqueue(
                "https://example.test/file.bin",
                Some(PathBuf::new()),
                HashMap::new(),
            )
            .is_err());
        assert!(engine
            .enqueue(
                "https://example.test/file.bin",
                Some(tmp.path().to_path_buf()),
                HashMap::new(),
            )
            .is_err());
        assert!(engine.list().unwrap().is_empty());
    }

    #[test]
    fn download_request_rejects_bad_schemes_and_engine_headers() {
        let mut headers = HashMap::new();
        assert!(validate_download_request("https://example.test/file", &headers).is_ok());
        assert!(validate_download_request("file:///etc/passwd", &headers).is_err());
        assert!(validate_download_request("not a url", &headers).is_err());
        let long_url = format!("https://example.test/{}", "a".repeat(64 * 1024));
        assert!(validate_download_request(&long_url, &headers).is_err());
        headers.insert("Range".into(), "bytes=0-10".into());
        assert!(validate_download_request("https://example.test/file", &headers).is_err());
        headers.clear();
        headers.insert("X-Test".into(), "bad\nvalue".into());
        assert!(validate_download_request("https://example.test/file", &headers).is_err());

        headers.clear();
        for index in 0..65 {
            headers.insert(format!("X-Test-{index}"), "ok".into());
        }
        assert!(validate_download_request("https://example.test/file", &headers).is_err());

        headers.clear();
        headers.insert("X-Large".into(), "x".repeat(64 * 1024));
        assert!(validate_download_request("https://example.test/file", &headers).is_err());
    }

    #[tokio::test]
    async fn concurrent_enqueues_reserve_distinct_automatic_destinations() {
        let tmp = tempfile::tempdir().unwrap();
        let engine = Engine::new(EngineConfig {
            download_dir: tmp.path().join("downloads"),
            state_dir: tmp.path().join("state"),
            ..EngineConfig::default()
        })
        .unwrap();
        let first_engine = engine.clone();
        let second_engine = engine.clone();
        let first_runtime = tokio::runtime::Handle::current();
        let second_runtime = first_runtime.clone();
        let (first, second) = tokio::join!(
            tokio::task::spawn_blocking(move || {
                let _entered = first_runtime.enter();
                first_engine.enqueue("http://127.0.0.1:1/movie.mp4", None, HashMap::new())
            }),
            tokio::task::spawn_blocking(move || {
                let _entered = second_runtime.enter();
                second_engine.enqueue("http://127.0.0.1:1/movie.mp4", None, HashMap::new())
            }),
        );
        let first = first.unwrap().unwrap();
        let second = second.unwrap().unwrap();
        let first_path = std::path::PathBuf::from(engine.get(&first).unwrap().destination);
        let second_path = std::path::PathBuf::from(engine.get(&second).unwrap().destination);
        assert_ne!(first_path, second_path);
        let names = [
            first_path.file_name().unwrap().to_string_lossy().into_owned(),
            second_path.file_name().unwrap().to_string_lossy().into_owned(),
        ];
        assert!(names.iter().any(|name| name == "movie.mp4"));
        assert!(names.iter().any(|name| name == "movie (1).mp4"));
        for id in [&first, &second] {
            // Connection-refused probes are retried with backoff, which can
            // take several seconds on Windows loopback.
            tokio::time::timeout(Duration::from_secs(30), async {
                loop {
                    if engine
                        .get(id)
                        .is_ok_and(|job| job.status == DownloadStatus::Failed)
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
        }
    }

    #[test]
    fn automatic_destination_avoids_existing_and_queued_names() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("movie.mp4"), b"existing").unwrap();
        let queued = vec![dir.path().join("movie (1).mp4").to_string_lossy().into_owned()];
        let path = unique_default_destination(dir.path(), "movie.mp4", &queued);
        assert_eq!(path.file_name().unwrap(), "movie (2).mp4");
        let reserved_overflow = vec![
            dir.path().join("movie (overflow).mp4").to_string_lossy().into_owned(),
        ];
        let fallback = unique_default_destination(dir.path(), "movie.mp4", &reserved_overflow);
        assert_ne!(fallback.to_string_lossy(), reserved_overflow[0]);
    }

    #[test]
    fn default_destination_strips_query_and_sanitises() {
        let dir = std::path::Path::new("C:\\dl");
        let p = default_destination(dir, "https://x.test/a/b/my%20file.mp4?token=abc", "job-1");
        assert_eq!(p.file_name().unwrap().to_string_lossy(), "my file.mp4");
        let unicode = default_destination(dir, "https://x.test/caf%C3%A9.mp4", "job-3");
        assert_eq!(unicode.file_name().unwrap().to_string_lossy(), "café.mp4");
        let encoded_separator = default_destination(dir, "https://x.test/%2e%2e%2fsecret.bin", "job-4");
        assert_eq!(encoded_separator.parent(), Some(dir));
        assert_eq!(encoded_separator.file_name().unwrap().to_string_lossy(), ".._secret.bin");
        let malformed = default_destination(dir, "https://x.test/bad%ZZ.mp4", "job-5");
        assert_eq!(malformed.file_name().unwrap().to_string_lossy(), "bad_ZZ.mp4");
        let p2 = default_destination(dir, "https://x.test/", "job-2");
        assert_eq!(p2.file_name().unwrap().to_string_lossy(), "job-2");
    }
}
