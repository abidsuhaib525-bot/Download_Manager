use std::path::PathBuf;

use mydlm_core::{DownloadId, DownloadJob};

use crate::EngineError;

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn regular_file(path: &std::path::Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|metadata| metadata.file_type().is_file())
        .unwrap_or(false)
}

fn state_file_matches(path: &std::path::Path, id: &str) -> bool {
    regular_file(path)
        && std::fs::read(path)
        .ok()
        .and_then(|data| serde_json::from_slice::<DownloadJob>(&data).ok())
        .is_some_and(|job| job.id == id && valid_id(&job.id))
}

fn recover_state_backup(backup: &std::path::Path) -> std::io::Result<()> {
    let target = backup.with_extension("");
    let Some(id) = target.file_stem().and_then(|stem| stem.to_str()) else {
        if backup.exists() {
            std::fs::remove_file(backup)?;
        }
        return Ok(());
    };
    if state_file_matches(&target, id) {
        if regular_file(backup) {
            std::fs::remove_file(backup)?;
        }
    } else if state_file_matches(backup, id) {
        match std::fs::symlink_metadata(&target) {
            Ok(metadata) if metadata.file_type().is_file() || metadata.file_type().is_symlink() => {
                std::fs::remove_file(&target)?;
            }
            Ok(_) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "state recovery target is not a file",
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        std::fs::rename(backup, target)?;
    } else if regular_file(backup) {
        std::fs::remove_file(backup)?;
    }
    Ok(())
}

/// Crash-safe job state store: one JSON file per job, with replacement recovery.
pub struct StateStore {
    dir: PathBuf,
}

impl StateStore {
    pub fn new(dir: impl Into<PathBuf>) -> Result<Self, EngineError> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir)?;
        #[cfg(windows)]
        for entry in std::fs::read_dir(&dir)? {
            let path = entry?.path();
            if path.extension().and_then(|extension| extension.to_str()) != Some("bak")
                || !path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .is_some_and(|stem| stem.ends_with(".json"))
                || !regular_file(&path)
            {
                continue;
            }
            recover_state_backup(&path)?;
        }
        Ok(Self { dir })
    }

    pub fn dir(&self) -> &std::path::Path {
        &self.dir
    }

    fn path(&self, id: &str) -> Result<PathBuf, EngineError> {
        if !valid_id(id) {
            return Err(EngineError::Invalid("invalid download id".into()));
        }
        Ok(self.dir.join(format!("{id}.json")))
    }

    pub fn save(&self, job: &DownloadJob) -> Result<(), EngineError> {
        let path = self.path(&job.id)?;
        let tmp = self.dir.join(format!("{}.json.tmp", job.id));
        let data = serde_json::to_vec_pretty(job)?;
        if regular_file(&tmp) {
            std::fs::remove_file(&tmp)?;
        }
        let mut temp_file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        use std::io::Write;
        if let Err(error) = temp_file.write_all(&data).and_then(|()| temp_file.sync_all()) {
            drop(temp_file);
            let _ = std::fs::remove_file(&tmp);
            return Err(error.into());
        }
        drop(temp_file);
        #[cfg(windows)]
        if path.exists() {
            let backup = self.dir.join(format!("{}.json.bak", job.id));
            if backup.exists() {
                if let Err(error) = std::fs::remove_file(&backup) {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(error.into());
                }
            }
            if let Err(error) = std::fs::rename(&path, &backup) {
                let _ = std::fs::remove_file(&tmp);
                return Err(error.into());
            }
            if let Err(error) = std::fs::rename(&tmp, &path) {
                let _ = std::fs::rename(&backup, &path);
                let _ = std::fs::remove_file(&tmp);
                return Err(error.into());
            }
            let _ = std::fs::remove_file(backup);
            return Ok(());
        }
        if let Err(error) = std::fs::rename(&tmp, &path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(error.into());
        }
        Ok(())
    }

    pub fn load(&self, id: &str) -> Result<DownloadJob, EngineError> {
        let path = self.path(id)?;
        match std::fs::symlink_metadata(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(EngineError::NotFound(id.to_string()));
            }
            Err(error) => return Err(error.into()),
            Ok(metadata) if !metadata.file_type().is_file() => {
                return Err(EngineError::Invalid("stored job state is not a regular file".into()));
            }
            Ok(_) => {}
        }
        let data = std::fs::read(&path)?;
        let job: DownloadJob = serde_json::from_slice(&data)?;
        if job.id != id {
            return Err(EngineError::Invalid("stored job id does not match its state filename".into()));
        }
        Ok(job)
    }

    pub fn remove(&self, id: &str) -> Result<(), EngineError> {
        match std::fs::remove_file(self.path(id)?) {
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
            if path.extension().and_then(|e| e.to_str()) != Some("json") || !regular_file(&path) {
                continue;
            }
            let data = match std::fs::read(&path) {
                Ok(d) => d,
                Err(_) => continue,
            };
            let filename_id = path.file_stem().and_then(|stem| stem.to_str());
            match serde_json::from_slice::<DownloadJob>(&data) {
                Ok(job)
                    if filename_id == Some(job.id.as_str()) && self.path(&job.id).is_ok() =>
                {
                    out.push(job)
                }
                Ok(_) | Err(_) => continue,
            }
        }
        out.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(out)
    }

    pub fn exists(&self, id: &DownloadId) -> bool {
        matches!(
            self.path(id).and_then(|path| {
                std::fs::symlink_metadata(path)
                    .map(|metadata| metadata.file_type().is_file())
                    .map_err(Into::into)
            }),
            Ok(true)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{recover_state_backup, state_file_matches, StateStore};
    use mydlm_core::{DownloadJob, DownloadStatus};
    use std::collections::HashMap;

    #[test]
    fn repeated_state_saves_replace_the_existing_job_file() {
        let tmp = tempfile::tempdir().unwrap();
        let state = StateStore::new(tmp.path()).unwrap();
        let mut job = DownloadJob {
            id: "job-state-test".into(),
            url: "https://example.test/file".into(),
            destination: "file.bin".into(),
            auto_destination: true,
            status: DownloadStatus::Queued,
            total_bytes: None,
            stream_bytes_done: 0,
            segments: Vec::new(),
            etag: None,
            last_modified: None,
            headers: HashMap::new(),
            error: None,
        };
        state.save(&job).unwrap();
        let state_file = tmp.path().join("job-state-test.json");
        assert!(state_file_matches(&state_file, &job.id));
        job.status = DownloadStatus::Paused;
        state.save(&job).unwrap();
        assert_eq!(state.load(&job.id).unwrap().status, DownloadStatus::Paused);

        let mut corrupted = serde_json::to_value(&job).unwrap();
        corrupted["id"] = serde_json::Value::String("../../outside".into());
        std::fs::write(&state_file, serde_json::to_vec(&corrupted).unwrap()).unwrap();
        assert!(!state_file_matches(&state_file, &job.id));
        assert!(state.load("job-state-test").is_err());
        assert!(state.list().unwrap().is_empty());

        let backup = state_file.with_extension("json.bak");
        let valid_data = serde_json::to_vec(&job).unwrap();
        std::fs::write(&backup, &valid_data).unwrap();
        std::fs::write(&state_file, b"corrupt primary").unwrap();
        recover_state_backup(&backup).unwrap();
        assert_eq!(state.load(&job.id).unwrap().status, DownloadStatus::Paused);

        std::fs::copy(&state_file, &backup).unwrap();
        std::fs::remove_file(&state_file).unwrap();
        recover_state_backup(&backup).unwrap();
        assert_eq!(state.load(&job.id).unwrap().status, DownloadStatus::Paused);

        std::fs::copy(&state_file, &backup).unwrap();
        recover_state_backup(&backup).unwrap();
        assert!(state_file.exists());
        assert!(!backup.exists());
    }

    #[cfg(unix)]
    #[test]
    fn state_save_refuses_a_symlinked_temporary_file() {
        let tmp = tempfile::tempdir().unwrap();
        let state = StateStore::new(tmp.path()).unwrap();
        let outside = tmp.path().join("outside.json");
        std::fs::write(&outside, b"untouched").unwrap();
        std::os::unix::fs::symlink(&outside, tmp.path().join("safe-job.json.tmp")).unwrap();
        let job = DownloadJob {
            id: "safe-job".into(),
            url: "https://example.test/file".into(),
            destination: "file.bin".into(),
            auto_destination: true,
            status: DownloadStatus::Queued,
            total_bytes: None,
            stream_bytes_done: 0,
            segments: Vec::new(),
            etag: None,
            last_modified: None,
            headers: HashMap::new(),
            error: None,
        };
        assert!(state.save(&job).is_err());
        assert_eq!(std::fs::read(&outside).unwrap(), b"untouched");
    }

    #[cfg(unix)]
    #[test]
    fn backup_recovery_replaces_a_symlink_without_touching_its_target() {
        let tmp = tempfile::tempdir().unwrap();
        let state = StateStore::new(tmp.path()).unwrap();
        let job = DownloadJob {
            id: "restore-job".into(),
            url: "https://example.test/file".into(),
            destination: "file.bin".into(),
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
        let state_path = tmp.path().join("restore-job.json");
        let backup = state_path.with_extension("json.bak");
        let outside = tmp.path().join("outside.json");
        std::fs::write(&outside, b"outside data").unwrap();
        std::fs::write(&backup, serde_json::to_vec(&job).unwrap()).unwrap();
        std::os::unix::fs::symlink(&outside, &state_path).unwrap();
        recover_state_backup(&backup).unwrap();
        assert_eq!(state.load(&job.id).unwrap().status, DownloadStatus::Paused);
        assert_eq!(std::fs::read(outside).unwrap(), b"outside data");
    }

    #[cfg(unix)]
    #[test]
    fn state_store_does_not_follow_symlinked_job_files() {
        let tmp = tempfile::tempdir().unwrap();
        let state = StateStore::new(tmp.path()).unwrap();
        let outside = tmp.path().join("outside.json");
        std::fs::write(&outside, b"{}").unwrap();
        let linked = tmp.path().join("linked-job.json");
        std::os::unix::fs::symlink(&outside, &linked).unwrap();
        assert!(state.load("linked-job").is_err());
        assert!(!state.exists(&"linked-job".to_string()));
        assert!(state.list().unwrap().is_empty());
    }

    #[test]
    fn state_ids_cannot_escape_the_state_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let state = StateStore::new(tmp.path()).unwrap();
        assert!(state.load("../../outside").is_err());
        assert!(state.remove("..\\outside").is_err());
        assert!(!state.exists(&"../../outside".to_string()));
    }
}
