//! mydlm-youtube: YouTube extractor.
//!
//! Modules: player response parsing (player.rs), innertube/watch client + session
//! handling (client.rs), JS signature/n decipher via QuickJS (cipher.rs), guarded
//! range download + own-mux save (download.rs).

pub mod cipher;
pub mod client;
pub mod download;
pub mod player;

pub use client::{
    parse_video_id, ClientVariant, ExtractResult, ResolvedFormat, Selection, Session,
    YoutubeClient, DEFAULT_UA_ANDROID, DEFAULT_UA_BROWSER,
};
pub use download::{download_url, save_selection, DownloadGuard};
pub use player::{PlayerResponse, RawFormat, StreamKind};

#[derive(Debug, thiserror::Error)]
pub enum ExtractorError {
    #[error("http: {0}")]
    Http(#[from] reqwest::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("missing: {0}")]
    Missing(String),
    #[error("unplayable ({status}): {reason}")]
    Unplayable { status: String, reason: String },
    #[error("no matching format: {0}")]
    NoFormat(String),
    #[error("decipher: {0}")]
    Decipher(String),
    #[error("js: {0}")]
    Js(String),
    #[error("http status {status}: {body}")]
    Status { status: u16, body: String },
    #[error("invalid data: {0}")]
    InvalidData(String),
    #[error("too large: {size} bytes exceeds limit {limit}")]
    TooLarge { size: u64, limit: u64 },
    #[error("mux: {0}")]
    Mux(String),
}

/// Convenience: extract a video, select up to max_height and save muxed output.
pub async fn fetch_and_save(
    input: &str,
    max_height: Option<u32>,
    out_path: &std::path::Path,
    guard: &DownloadGuard,
) -> Result<u64, ExtractorError> {
    let mut client = YoutubeClient::new()?;
    let result = client.extract(input).await?;
    let ua = client.session.user_agent.clone();
    let http = client.http().clone();
    match save_selection(&http, &ua, &result, max_height, out_path, guard).await {
        Ok(n) => Ok(n),
        Err(ExtractorError::Status { status, .. }) if status == 403 || status == 410 => {
            // URL expired mid-download: refresh once and retry.
            let fresh = client.refresh(&result).await?;
            let ua = client.session.user_agent.clone();
            save_selection(&http, &ua, &fresh, max_height, out_path, guard).await
        }
        Err(e) => Err(e),
    }
}
