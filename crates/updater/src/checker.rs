//! Feed fetch, update decision and payload verification.

use serde::Serialize;

use crate::manifest::{parse_manifest, UpdateManifest};
use crate::sha256::sha256_hex;
use crate::version::Version;

pub const MAX_FEED_BYTES: usize = 64 * 1024;
pub const MAX_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error("bad current version: {0}")]
    BadCurrent(String),
    #[error("manifest: {0}")]
    Manifest(String),
    #[error("http: {0}")]
    Http(String),
    #[error("feed too large")]
    FeedTooLarge,
    #[error("download too large")]
    DownloadTooLarge,
    #[error("sha256 mismatch: expected {expected}, got {actual}")]
    ChecksumMismatch { expected: String, actual: String },
    #[error("size mismatch: expected {expected}, got {actual}")]
    SizeMismatch { expected: u64, actual: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UpdateCheck {
    pub current: String,
    pub latest: String,
    pub available: bool,
    pub url: String,
    pub sha256: String,
    pub notes: String,
}

/// Evaluate a feed body against the running version.
pub fn evaluate(current: &str, body: &[u8]) -> Result<UpdateCheck, UpdateError> {
    let cur = Version::parse(current).ok_or_else(|| UpdateError::BadCurrent(current.to_string()))?;
    let manifest = parse_manifest(body).map_err(UpdateError::Manifest)?;
    let latest = Version::parse(&manifest.version)
        .ok_or_else(|| UpdateError::Manifest("bad version".into()))?;
    Ok(UpdateCheck {
        current: cur.to_string(),
        latest: latest.to_string(),
        available: latest > cur,
        url: manifest.url,
        sha256: manifest.sha256.to_ascii_lowercase(),
        notes: manifest.notes,
    })
}

/// Verify downloaded payload bytes against the manifest hash.
pub fn verify_download(manifest: &UpdateManifest, bytes: &[u8]) -> Result<(), UpdateError> {
    let actual = sha256_hex(bytes);
    let expected = manifest.sha256.to_ascii_lowercase();
    if actual != expected {
        return Err(UpdateError::ChecksumMismatch { expected, actual });
    }
    Ok(())
}

/// Fetch the feed URL (http/https only) with a timeout and byte ceiling.
pub async fn fetch_feed(url: &str) -> Result<Vec<u8>, UpdateError> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(UpdateError::Http("feed url must be http(s)".into()));
    }
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .user_agent(concat!("MyDLM-Updater/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| UpdateError::Http(e.to_string()))?;
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| UpdateError::Http(e.to_string()))?
        .error_for_status()
        .map_err(|e| UpdateError::Http(e.to_string()))?;
    if let Some(len) = resp.content_length() {
        if len > MAX_FEED_BYTES as u64 {
            return Err(UpdateError::FeedTooLarge);
        }
    }
    let bytes = resp.bytes().await.map_err(|e| UpdateError::Http(e.to_string()))?;
    if bytes.len() > MAX_FEED_BYTES {
        return Err(UpdateError::FeedTooLarge);
    }
    Ok(bytes.to_vec())
}

/// Fetch the feed and evaluate it.
pub async fn check_feed(current: &str, feed_url: &str) -> Result<UpdateCheck, UpdateError> {
    let body = fetch_feed(feed_url).await?;
    evaluate(current, &body)
}
