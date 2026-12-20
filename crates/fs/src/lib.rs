//! mydlm-fs: Temp/storage handling and filesystem access helpers.
//!
//! Windows paths: reserved-name and character sanitisation, unique destinations,
//! free-space checks via native platform APIs, atomic replace moves, and a
//! Storage root that owns the temp and final-file layout.

use std::ffi::OsStr;
use std::io;
use std::io::Write;
#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static UNIQUE_FALLBACK_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, thiserror::Error)]
pub enum FsError {
    #[error("io: {0}")]
    Io(#[from] io::Error),
    #[error("not enough disk space: need {needed} bytes, have {available} usable (reserve {reserve})")]
    NoSpace { needed: u64, available: u64, reserve: u64 },
    #[error("invalid destination: {0}")]
    InvalidDestination(String),
}

const INVALID_CHARS: &[char] = &['<', '>', ':', '"', '/', '\\', '|', '?', '*'];
const RESERVED_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9",
    "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Make an arbitrary string safe as a single Windows filename component.
/// Strips invalid characters, control chars, trailing dots/spaces, reserved
/// device names, and caps the length at 180 chars while preserving the extension.
pub fn sanitize_filename(input: &str) -> String {
    let raw = input.rsplit(['/', '\\']).next().unwrap_or(input);
    let mut cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() && !INVALID_CHARS.contains(c))
        .collect();
    cleaned = cleaned.trim().trim_end_matches(['.', ' ']).to_string();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        return "download".to_string();
    }
    let stem_upper = cleaned
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches([' ', '.'])
        .to_ascii_uppercase();
    if RESERVED_NAMES.contains(&stem_upper.as_str()) {
        cleaned = format!("_{cleaned}");
    }
    if cleaned.len() > 180 {
        let (stem, ext) = split_ext(&cleaned);
        let ext_part = if ext.len() <= 20 { ext } else { "" };
        let max_stem = 180usize.saturating_sub(ext_part.len());
        let mut cut = max_stem.min(stem.len());
        while cut > 0 && !stem.is_char_boundary(cut) {
            cut -= 1;
        }
        cleaned = format!("{}{}", &stem[..cut], ext_part);
        cleaned = cleaned.trim_end_matches(['.', ' ']).to_string();
        if cleaned.is_empty() {
            return "download".to_string();
        }
    }
    cleaned
}

fn split_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(pos) if pos > 0 => (&name[..pos], &name[pos..]),
        _ => (name, ""),
    }
}

fn path_entry_exists(path: &Path) -> bool {
    match std::fs::symlink_metadata(path) {
        Ok(_) => true,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(_) => true,
    }
}

/// "file.mp4" -> "file (1).mp4", "file (2).mp4", ... with a unique fallback after exhaustion.
pub fn unique_path(dir: &Path, filename: &str) -> PathBuf {
    let safe = sanitize_filename(filename);
    let candidate = dir.join(&safe);
    if !path_entry_exists(&candidate) {
        return candidate;
    }
    let (stem, ext) = split_ext(&safe);
    for n in 1..=9999u32 {
        let next = dir.join(format!("{stem} ({n}){ext}"));
        if !path_entry_exists(&next) {
            return next;
        }
    }
    let mut fallback = None;
    for _ in 0..1024 {
        let sequence = UNIQUE_FALLBACK_COUNTER.fetch_add(1, Ordering::Relaxed);
        let name = format!("{stem} ({}-{sequence}){ext}", std::process::id());
        let candidate = dir.join(name);
        if !path_entry_exists(&candidate) {
            return candidate;
        }
        fallback = Some(candidate);
    }
    fallback.expect("fallback search always tries at least once")
}

/// Sidecar part file used while a download is incomplete.
pub fn part_path(dest: &Path) -> PathBuf {
    let mut os = dest.as_os_str().to_os_string();
    os.push(".mydlm.part");
    PathBuf::from(os)
}

/// Resolve a destination that may be a directory or a filename into a file path,
/// applying sanitisation and collision avoidance when needed.
pub fn resolve_destination(dir: &Path, requested_name: &str, overwrite: bool) -> PathBuf {
    let safe = sanitize_filename(requested_name);
    let direct = dir.join(&safe);
    if overwrite {
        direct
    } else {
        unique_path(dir, &safe)
    }
}

/// Move a completed temp file into place. Uses ReplaceFile-adjacent semantics:
/// rename over an existing destination via a temp swap, falling back to copy+delete
/// across volumes. Returns the final path.
pub fn atomic_move(src: &Path, dest: &Path) -> Result<(), FsError> {
    if dest.is_dir() {
        return Err(FsError::InvalidDestination(format!(
            "destination is a directory: {}",
            dest.display()
        )));
    }
    if let Some(parent) = dest.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    match std::fs::rename(src, dest) {
        Ok(()) => Ok(()),
        Err(_) => {
            // Cross-volume or existing destination: copy to a sibling temp then swap.
            // Create the temp exclusively so a planted symlink cannot redirect the copy.
            let tmp_base = part_path(dest);
            let tmp = if path_entry_exists(&tmp_base) {
                let parent = tmp_base.parent().unwrap_or_else(|| Path::new("."));
                let name = tmp_base.file_name().unwrap_or_else(|| OsStr::new("download.part"));
                unique_path(parent, &name.to_string_lossy())
            } else {
                tmp_base
            };
            let mut output = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)?;
            let copied = (|| -> io::Result<u64> {
                let mut input = std::fs::File::open(src)?;
                let bytes = io::copy(&mut input, &mut output)?;
                output.flush()?;
                output.sync_all()?;
                Ok(bytes)
            })();
            let copied = match copied {
                Ok(bytes) => bytes,
                Err(error) => {
                    drop(output);
                    let _ = std::fs::remove_file(&tmp);
                    return Err(FsError::Io(error));
                }
            };
            drop(output);
            let source_len = match std::fs::metadata(src) {
                Ok(metadata) => metadata.len(),
                Err(error) => {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(FsError::Io(error));
                }
            };
            if copied != source_len {
                let _ = std::fs::remove_file(&tmp);
                return Err(FsError::Io(io::Error::new(
                    io::ErrorKind::Other,
                    "copy verification failed: size mismatch",
                )));
            }
            let backup = if path_entry_exists(dest) {
                let backup_name = format!(
                    "{}.mydlm.bak",
                    dest.file_name().unwrap_or_else(|| OsStr::new("download")).to_string_lossy()
                );
                let backup = unique_path(dest.parent().unwrap_or_else(|| Path::new(".")), &backup_name);
                if let Err(error) = std::fs::rename(dest, &backup) {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(FsError::Io(error));
                }
                Some(backup)
            } else {
                None
            };
            if let Err(error) = std::fs::rename(&tmp, dest) {
                if let Some(backup) = backup.as_ref() {
                    if !path_entry_exists(dest) {
                        let _ = std::fs::rename(backup, dest);
                    }
                }
                let _ = std::fs::remove_file(&tmp);
                return Err(FsError::Io(error));
            }
            if let Some(backup) = backup {
                let _ = std::fs::remove_file(backup);
            }
            std::fs::remove_file(src)?;
            Ok(())
        }
    }
}

#[cfg(windows)]
mod win {
    use super::*;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDiskFreeSpaceExW(
            lpdirectoryname: *const u16,
            lpfreebytesavailabletocaller: *mut u64,
            lptotalnumberofbytes: *mut u64,
            lptotalnumberoffreebytes: *mut u64,
        ) -> i32;
    }

    pub fn free_space(path: &Path) -> io::Result<(u64, u64)> {
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        if !wide.contains(&0) {
            wide.push(0);
        }
        let mut avail = 0u64;
        let mut total = 0u64;
        let mut total_free = 0u64;
        let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut total_free) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((avail, total))
    }
}

/// Free bytes available to the caller on the volume containing path (or its
/// nearest existing ancestor).
pub fn free_space(path: &Path) -> Result<u64, FsError> {
    let mut probe: PathBuf = path.to_path_buf();
    while !probe.exists() {
        match probe.parent() {
            Some(p) if !p.as_os_str().is_empty() => probe = p.to_path_buf(),
            _ => break,
        }
    }
    #[cfg(windows)]
    {
        let (avail, _total) = win::free_space(&probe)?;
        Ok(avail)
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let path = std::ffi::CString::new(probe.as_os_str().as_bytes())
            .map_err(|_| FsError::Io(io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL")))?;
        let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        let result = unsafe { libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) };
        if result != 0 {
            return Err(io::Error::last_os_error().into());
        }
        let stats = unsafe { stats.assume_init() };
        let block_size = if stats.f_frsize > 0 {
            stats.f_frsize
        } else {
            stats.f_bsize
        };
        let available = (stats.f_bavail as u128).saturating_mul(block_size as u128);
        Ok(available.min(u64::MAX as u128) as u64)
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = probe;
        Ok(u64::MAX)
    }
}

/// Check that at least needed + reserve bytes are available under dest's volume.
pub fn ensure_space(dest: &Path, needed: u64, reserve: u64) -> Result<(), FsError> {
    let available = free_space(dest)?;
    let required = needed.saturating_add(reserve);
    if available < required {
        return Err(FsError::NoSpace { needed, available, reserve });
    }
    Ok(())
}

/// Storage layout: a root directory with temp/, complete/ and state/ children.
#[derive(Debug, Clone)]
pub struct Storage {
    root: PathBuf,
    temp_dir: PathBuf,
    complete_dir: PathBuf,
    reserve_bytes: u64,
}

impl Storage {
    /// Build the layout under root without creating directories yet.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        Self {
            temp_dir: root.join("temp"),
            complete_dir: root.join("complete"),
            root,
            reserve_bytes: 64 * 1024 * 1024,
        }
    }

    pub fn with_reserve(mut self, reserve_bytes: u64) -> Self {
        self.reserve_bytes = reserve_bytes;
        self
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn temp_dir(&self) -> &Path {
        &self.temp_dir
    }

    pub fn complete_dir(&self) -> &Path {
        &self.complete_dir
    }

    pub fn reserve_bytes(&self) -> u64 {
        self.reserve_bytes
    }

    pub fn ensure_dirs(&self) -> Result<(), FsError> {
        std::fs::create_dir_all(&self.temp_dir)?;
        std::fs::create_dir_all(&self.complete_dir)?;
        Ok(())
    }

    /// Reserve a unique temp part path for a job id.
    pub fn temp_part(&self, job_id: &str) -> PathBuf {
        self.temp_dir.join(format!("{}.part", sanitize_filename(job_id)))
    }

    /// Prepare a final destination inside complete/ (or an explicit dir), checking space.
    pub fn prepare_destination(
        &self,
        dir: Option<&Path>,
        filename: &str,
        expected_bytes: u64,
        overwrite: bool,
    ) -> Result<PathBuf, FsError> {
        let target_dir = dir.unwrap_or(&self.complete_dir);
        std::fs::create_dir_all(target_dir)?;
        ensure_space(target_dir, expected_bytes, self.reserve_bytes)?;
        Ok(resolve_destination(target_dir, filename, overwrite))
    }

    /// Promote a finished part file to its final destination atomically.
    pub fn finish(&self, part: &Path, dest: &Path) -> Result<(), FsError> {
        atomic_move(part, dest)
    }

    /// Remove temp files older than max_age (orphaned parts from dead jobs).
    pub fn cleanup_temp(&self, max_age: std::time::Duration) -> Result<u64, FsError> {
        let mut removed = 0u64;
        let now = std::time::SystemTime::now();
        if !self.temp_dir.exists() {
            return Ok(0);
        }
        for entry in std::fs::read_dir(&self.temp_dir)? {
            let entry = entry?;
            let meta = match entry.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };
            if !meta.is_file() {
                continue;
            }
            let age = meta
                .modified()
                .ok()
                .and_then(|m| now.duration_since(m).ok())
                .unwrap_or_default();
            if age >= max_age {
                if std::fs::remove_file(entry.path()).is_ok() {
                    removed += 1;
                }
            }
        }
        Ok(removed)
    }
}

pub fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

/// Path extension lowercased, if any.
pub fn lower_extension(path: &Path) -> Option<String> {
    path.extension()
        .and_then(OsStr::to_str)
        .map(|s| s.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_strips_bad_chars_and_reserved_names() {
        assert_eq!(sanitize_filename("my:file*name?.mp4"), "myfilename.mp4");
        assert_eq!(
            sanitize_filename("The Mamluk Sultanate: A History.mp4"),
            "The Mamluk Sultanate A History.mp4"
        );
        assert_eq!(sanitize_filename("..\\..\\evil.exe"), "evil.exe");
        assert_eq!(sanitize_filename("trailing. . "), "trailing");
        assert_eq!(sanitize_filename("CON"), "_CON");
        assert_eq!(sanitize_filename("nul.txt"), "_nul.txt");
        assert_eq!(sanitize_filename("   "), "download");
        assert_eq!(sanitize_filename("folder/sub/.."), "download");
        let long = format!("{}.mp4", "a".repeat(300));
        let s = sanitize_filename(&long);
        assert!(s.len() <= 180 && s.ends_with(".mp4"));
    }

    #[test]
    fn unique_path_avoids_existing_files() {
        let dir = tempfile::tempdir().unwrap();
        let first = unique_path(dir.path(), "video.mp4");
        assert_eq!(first.file_name().unwrap(), "video.mp4");
        std::fs::write(&first, b"a").unwrap();
        let second = unique_path(dir.path(), "video.mp4");
        assert_eq!(second.file_name().unwrap(), "video (1).mp4");
        std::fs::write(&second, b"b").unwrap();
        let third = unique_path(dir.path(), "video.mp4");
        assert_eq!(third.file_name().unwrap(), "video (2).mp4");
        assert_eq!(resolve_destination(dir.path(), "video.mp4", true), first);

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink("missing-target", dir.path().join("dangling.mp4")).unwrap();
            assert_eq!(
                unique_path(dir.path(), "dangling.mp4").file_name().unwrap(),
                "dangling (1).mp4"
            );
        }
    }

    #[test]
    fn storage_layout_part_finish_and_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let storage = Storage::new(dir.path()).with_reserve(0);
        storage.ensure_dirs().unwrap();
        assert!(storage.temp_dir().is_dir());
        let part = storage.temp_part("job-1");
        std::fs::write(&part, b"hello world").unwrap();
        let dest = storage.prepare_destination(None, "final.txt", 11, false).unwrap();
        storage.finish(&part, &dest).unwrap();
        assert!(!part.exists());
        assert_eq!(std::fs::read(&dest).unwrap(), b"hello world");
        // Second finish with same name creates a unique destination.
        std::fs::write(&part, b"second").unwrap();
        let dest2 = storage.prepare_destination(None, "final.txt", 6, false).unwrap();
        storage.finish(&part, &dest2).unwrap();
        assert_eq!(dest2.file_name().unwrap(), "final (1).txt");
        // cleanup_temp removes old files only.
        std::fs::write(storage.temp_part("old"), b"x").unwrap();
        let removed = storage.cleanup_temp(std::time::Duration::from_secs(0)).unwrap();
        assert_eq!(removed, 1);
    }

    #[test]
    fn space_check_and_human_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let free = free_space(dir.path()).unwrap();
        assert!(free > 0);
        #[cfg(unix)]
        assert!(free < u64::MAX, "Unix free-space lookup should return a real capacity");
        let not_created = dir.path().join("future").join("nested");
        assert_eq!(free_space(&not_created).unwrap(), free);
        assert!(ensure_space(dir.path(), 1024, 0).is_ok());
        assert!(ensure_space(dir.path(), u64::MAX / 2, u64::MAX / 2).is_err());
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(1024 * 1024 * 3 / 2), "1.5 MB");
        let p = Path::new("C:\\x\\Movie.MP4");
        assert_eq!(lower_extension(p).as_deref(), Some("mp4"));
        assert_eq!(part_path(p).file_name().unwrap(), "Movie.MP4.mydlm.part");
    }

    #[test]
    fn atomic_move_handles_overwrite_and_missing_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let directory_dest = dir.path().join("directory-destination");
        std::fs::create_dir(&directory_dest).unwrap();
        let rejected_src = dir.path().join("rejected.bin");
        std::fs::write(&rejected_src, b"preserve me").unwrap();
        assert!(matches!(
            atomic_move(&rejected_src, &directory_dest),
            Err(FsError::InvalidDestination(_))
        ));
        assert_eq!(std::fs::read(&rejected_src).unwrap(), b"preserve me");
        assert!(directory_dest.is_dir());

        let src = dir.path().join("src.bin");
        std::fs::write(&src, b"one").unwrap();
        let dest = dir.path().join("nested").join("dest.bin");
        atomic_move(&src, &dest).unwrap();
        assert!(!src.exists());
        assert_eq!(std::fs::read(&dest).unwrap(), b"one");
        let src2 = dir.path().join("src2.bin");
        std::fs::write(&src2, b"two").unwrap();
        atomic_move(&src2, &dest).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"two");
        assert!(!src2.exists());
        assert!(std::fs::read_dir(dest.parent().unwrap())
            .unwrap()
            .all(|entry| !entry.unwrap().file_name().to_string_lossy().ends_with(".mydlm.bak")));
    }
}
