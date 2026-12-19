//! Update feed manifest: { version, url, sha256, notes? }.

use serde::{Deserialize, Serialize};

use crate::version::Version;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateManifest {
    pub version: String,
    pub url: String,
    pub sha256: String,
    #[serde(default)]
    pub notes: String,
}

/// Parse and validate a feed manifest body.
pub fn parse_manifest(body: &[u8]) -> Result<UpdateManifest, String> {
    if body.len() > 64 * 1024 {
        return Err("update manifest too large".into());
    }
    let m: UpdateManifest = serde_json::from_slice(body).map_err(|e| format!("bad manifest json: {e}"))?;
    if Version::parse(&m.version).is_none() {
        return Err(format!("bad version: {}", m.version));
    }
    let url = m.url.trim();
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("update url must be http(s)".into());
    }
    if m.sha256.len() != 64 || !m.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("sha256 must be 64 hex characters".into());
    }
    Ok(m)
}
