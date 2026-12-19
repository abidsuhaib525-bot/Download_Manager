use std::path::PathBuf;

use mydlm_core::{DownloadId, DownloadJob};

use crate::EngineError;

/// Crash-safe job state store: one JSON file per job, atomic rename on save.
pub struct StateStore {
    dir: PathBuf,
}

impl StateStore {
    pub fn new(dir: impl Into<PathBuf>) -> Result<Self, EngineError> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir)?;
        Ok(Self { dir })
    }

    pub fn dir(&self) -> &std::path::Path {
        &self.dir
    }

    fn path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    pub fn save(&self, job: &DownloadJob) -> Result<(), EngineError> {
        let path = self.path(&job.id);
        let tmp = self.dir.join(format!("{}.json.tmp", job.id));
        let data = serde_json::to_vec_pretty(job)?;
        std::fs::write(&tmp, &data)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    pub fn load(&self, id: &str) -> Result<DownloadJob, EngineError> {
        let path = self.path(id);
        if !path.exists() {
            return Err(EngineError::NotFound(id.to_string()));
        }
        let data = std::fs::read(&path)?;
        Ok(serde_json::from_slice(&data)?)
    }

    pub fn remove(&self, id: &str) -> Result<(), EngineError> {
        match std::fs::remove_file(self.path(id)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    /// All persisted jobs, sorted by id. Temporary files are ignored.
    pub fn list(&self) -> Result<Vec<DownloadJob>, EngineError> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(&self.dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let data = match std::fs::read(&path) {
                Ok(d) => d,
                Err(_) => continue,
            };
            match serde_json::from_slice::<DownloadJob>(&data) {
                Ok(job) => out.push(job),
                Err(_) => continue,
            }
        }
        out.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(out)
    }

    pub fn exists(&self, id: &DownloadId) -> bool {
        self.path(id).exists()
    }
}
