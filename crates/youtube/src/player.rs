//! YouTube player response parsing: formats, adaptiveFormats, playability, page scraping.

use serde::Deserialize;

use crate::ExtractorError;

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PlayerResponse {
    #[serde(default)]
    pub playability_status: Option<PlayabilityStatus>,
    #[serde(default)]
    pub streaming_data: Option<StreamingData>,
    #[serde(default)]
    pub video_details: Option<VideoDetails>,
    #[serde(default)]
    pub response_context: Option<ResponseContext>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PlayabilityStatus {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StreamingData {
    #[serde(default)]
    pub expires_in_seconds: Option<String>,
    #[serde(default)]
    pub formats: Vec<RawFormat>,
    #[serde(default)]
    pub adaptive_formats: Vec<RawFormat>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct VideoDetails {
    #[serde(default)]
    pub video_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub length_seconds: Option<String>,
    #[serde(default)]
    pub is_live_content: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ResponseContext {
    #[serde(default)]
    pub visitor_data: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamKind {
    Video,
    Audio,
    Muxed,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RawFormat {
    pub itag: u32,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub signature_cipher: Option<String>,
    #[serde(default)]
    pub cipher: Option<String>,
    #[serde(default)]
    pub mime_type: String,
    #[serde(default)]
    pub bitrate: Option<u64>,
    #[serde(default)]
    pub average_bitrate: Option<u64>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub fps: Option<u32>,
    #[serde(default)]
    pub quality: Option<String>,
    #[serde(default)]
    pub quality_label: Option<String>,
    #[serde(default)]
    pub audio_quality: Option<String>,
    #[serde(default)]
    pub audio_sample_rate: Option<String>,
    #[serde(default)]
    pub audio_channels: Option<u32>,
    #[serde(default)]
    pub content_length: Option<String>,
    #[serde(default)]
    pub approx_duration_ms: Option<String>,
    #[serde(default)]
    pub last_modified: Option<String>,
    #[serde(default)]
    pub init_range: Option<RangeField>,
    #[serde(default)]
    pub index_range: Option<RangeField>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct RangeField {
    #[serde(default)]
    pub start: String,
    #[serde(default)]
    pub end: String,
}

impl RawFormat {
    pub fn cipher_payload(&self) -> Option<&str> {
        self.signature_cipher
            .as_deref()
            .or(self.cipher.as_deref())
            .filter(|s| !s.is_empty())
    }

    pub fn needs_decipher(&self) -> bool {
        self.url.is_none() && self.cipher_payload().is_some()
    }

    pub fn mime_base(&self) -> &str {
        self.mime_type.split(';').next().unwrap_or("").trim()
    }

    pub fn codecs(&self) -> String {
        let Some(idx) = self.mime_type.find("codecs=") else {
            return String::new();
        };
        self.mime_type[idx + 7..]
            .trim_matches(|c| c == '"' || c == ' ')
            .to_string()
    }

    pub fn video_codec(&self) -> Option<String> {
        self.codecs()
            .split(',')
            .map(|s| s.trim().trim_matches('"').to_string())
            .find(|c| {
                !c.is_empty()
                    && !c.starts_with("mp4a")
                    && !c.starts_with("opus")
                    && !c.starts_with("vorbis")
            })
    }

    pub fn audio_codec(&self) -> Option<String> {
        self.codecs()
            .split(',')
            .map(|s| s.trim().trim_matches('"').to_string())
            .find(|c| c.starts_with("mp4a") || c.starts_with("opus") || c.starts_with("vorbis"))
    }

    pub fn kind(&self) -> StreamKind {
        let base = self.mime_base();
        if base.starts_with("audio/") {
            return StreamKind::Audio;
        }
        if base.starts_with("video/") {
            if self.audio_codec().is_some() {
                return StreamKind::Muxed;
            }
            return StreamKind::Video;
        }
        if self.width.unwrap_or(0) > 0 || self.height.unwrap_or(0) > 0 {
            StreamKind::Video
        } else {
            StreamKind::Audio
        }
    }

    pub fn content_length_u64(&self) -> Option<u64> {
        self.content_length.as_deref().and_then(|s| s.trim().parse().ok())
    }

    pub fn duration_ms(&self) -> Option<u64> {
        self.approx_duration_ms.as_deref().and_then(|s| s.trim().parse().ok())
    }

    pub fn sample_rate(&self) -> Option<u32> {
        self.audio_sample_rate.as_deref().and_then(|s| s.trim().parse().ok())
    }

    pub fn container(&self) -> &str {
        match self.mime_base() {
            "video/mp4" | "audio/mp4" => "mp4",
            "video/webm" | "audio/webm" => "webm",
            other => other,
        }
    }

    /// Resolve a playable URL. Direct urls pass through; signatureCipher/cipher needs
    /// the player JS (cipher module) and fails closed when it is missing.
    pub fn resolve_url(&self, player_js: Option<&str>) -> Result<String, ExtractorError> {
        if let Some(url) = self.url.as_deref().filter(|u| !u.is_empty()) {
            if let Some(js) = player_js {
                if url.contains("&n=") || url.contains("?n=") {
                    if let Ok(fixed) = crate::cipher::apply_n_to_url(url, js) {
                        return Ok(fixed);
                    }
                }
            }
            return Ok(url.to_string());
        }
        if let Some(payload) = self.cipher_payload() {
            let js = player_js.ok_or_else(|| {
                ExtractorError::Decipher("signatureCipher present but no player JS loaded".into())
            })?;
            return crate::cipher::decipher_cipher(payload, js);
        }
        Err(ExtractorError::Missing(format!(
            "format {} has neither url nor cipher",
            self.itag
        )))
    }
}

impl PlayerResponse {
    pub fn parse(json: &str) -> Result<Self, ExtractorError> {
        let mut resp: PlayerResponse = serde_json::from_str(json)?;
        if resp.streaming_data.is_none() && resp.playability_status.is_none() {
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(json) {
                if let Some(inner) = value
                    .get("playerResponse")
                    .or_else(|| value.get("player_response"))
                {
                    if let Ok(parsed) = serde_json::from_value::<PlayerResponse>(inner.clone()) {
                        resp = parsed;
                    }
                }
            }
        }
        Ok(resp)
    }

    pub fn status(&self) -> &str {
        self.playability_status
            .as_ref()
            .map(|p| p.status.as_str())
            .unwrap_or("UNKNOWN")
    }

    pub fn status_reason(&self) -> Option<&str> {
        self.playability_status.as_ref().and_then(|p| p.reason.as_deref())
    }

    pub fn ensure_playable(&self) -> Result<(), ExtractorError> {
        if self.status() == "OK" || self.streaming_data.is_some() {
            return Ok(());
        }
        Err(ExtractorError::Unplayable {
            status: self.status().to_string(),
            reason: self.status_reason().unwrap_or("no reason given").to_string(),
        })
    }

    pub fn formats(&self) -> &[RawFormat] {
        self.streaming_data
            .as_ref()
            .map(|s| s.formats.as_slice())
            .unwrap_or(&[])
    }

    pub fn adaptive_formats(&self) -> &[RawFormat] {
        self.streaming_data
            .as_ref()
            .map(|s| s.adaptive_formats.as_slice())
            .unwrap_or(&[])
    }

    pub fn all_formats(&self) -> impl Iterator<Item = &RawFormat> {
        self.formats().iter().chain(self.adaptive_formats().iter())
    }

    pub fn expires_in_seconds(&self) -> Option<u64> {
        self.streaming_data
            .as_ref()
            .and_then(|s| s.expires_in_seconds.as_deref())
            .and_then(|s| s.trim().parse().ok())
    }

    pub fn video_id(&self) -> Option<&str> {
        self.video_details
            .as_ref()
            .map(|v| v.video_id.as_str())
            .filter(|s| !s.is_empty())
    }

    pub fn title(&self) -> &str {
        self.video_details
            .as_ref()
            .map(|v| v.title.as_str())
            .unwrap_or("")
    }

    pub fn author(&self) -> &str {
        self.video_details
            .as_ref()
            .map(|v| v.author.as_str())
            .unwrap_or("")
    }

    pub fn duration_seconds(&self) -> Option<u64> {
        self.video_details
            .as_ref()
            .and_then(|v| v.length_seconds.as_deref())
            .and_then(|s| s.trim().parse().ok())
    }
}

/// Read a balanced JSON object/array starting at the first '{' or '[' at or after
/// 'from'. Handles strings and escapes; returns the slice covering the full value.
pub fn scan_json_value(text: &str, from: usize) -> Option<&str> {
    let bytes = text.as_bytes();
    if from >= bytes.len() {
        return None;
    }
    let mut i = from;
    while i < bytes.len() && bytes[i] != b'{' && bytes[i] != b'[' {
        i += 1;
    }
    if i >= bytes.len() {
        return None;
    }
    let start = i;
    let mut depth: usize = 0;
    let mut in_string = false;
    let mut escape = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == b'"' {
                in_string = false;
            }
        } else {
            match b {
                b'"' => in_string = true,
                b'{' | b'[' => depth += 1,
                b'}' | b']' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return Some(&text[start..=i]);
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    None
}

fn find_marker_value<'a>(html: &'a str, markers: &[&str]) -> Option<&'a str> {
    for marker in markers {
        if let Some(pos) = html.find(marker) {
            let after = pos + marker.len();
            if let Some(json) = scan_json_value(html, after) {
                return Some(json);
            }
        }
    }
    None
}

/// Pull ytInitialPlayerResponse (or playerResponse) JSON out of a watch page.
pub fn extract_player_response_json(html: &str) -> Option<String> {
    find_marker_value(
        html,
        &[
            "ytInitialPlayerResponse = ",
            "ytInitialPlayerResponse=",
            "\"playerResponse\":",
            "\"player_response\":",
        ],
    )
    .map(|s| s.to_string())
}

/// Extract a double-quoted JSON string field value (unescaping simple escapes).
pub fn extract_json_string_field(text: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\":");
    let mut search_from = 0usize;
    while let Some(rel) = text[search_from..].find(&needle) {
        let pos = search_from + rel;
        let mut i = pos + needle.len();
        let bytes = text.as_bytes();
        while i < bytes.len()
            && (bytes[i] == b' ' || bytes[i] == b'\t' || bytes[i] == b'\n' || bytes[i] == b'\r')
        {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'"' {
            i += 1;
            let start = i;
            let mut escape = false;
            while i < bytes.len() {
                let b = bytes[i];
                if escape {
                    escape = false;
                } else if b == b'\\' {
                    escape = true;
                } else if b == b'"' {
                    return Some(unescape_json_string(&text[start..i]));
                }
                i += 1;
            }
            return None;
        }
        search_from = pos + needle.len();
    }
    None
}

fn unescape_json_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            Some('/') => out.push('/'),
            Some('u') => {
                let hex: String = chars.by_ref().take(4).collect();
                if let Ok(v) = u32::from_str_radix(&hex, 16) {
                    if let Some(ch) = char::from_u32(v) {
                        out.push(ch);
                    }
                }
            }
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => break,
        }
    }
    out
}

/// Find the player base.js URL inside a watch page, if present.
pub fn extract_player_js_url(html: &str) -> Option<String> {
    if let Some(pos) = html.find("\"jsUrl\":\"") {
        let start = pos + "\"jsUrl\":\"".len();
        if let Some(end_rel) = html[start..].find('"') {
            let raw = &html[start..start + end_rel];
            let url = raw.replace("\\/", "/");
            return Some(if let Some(rest) = url.strip_prefix("//") {
                format!("https://{rest}")
            } else if url.starts_with('/') {
                format!("https://www.youtube.com{url}")
            } else {
                url
            });
        }
    }
    let marker = "/s/player/";
    let pos = html.find(marker)?;
    let bytes = html.as_bytes();
    let mut end = pos;
    while end < bytes.len() {
        let b = bytes[end];
        if b == b'"' || b == b'\'' || b == b' ' || b == b'<' || b == b'>' {
            break;
        }
        end += 1;
    }
    let path = &html[pos..end];
    if path.ends_with(".js") {
        Some(format!("https://www.youtube.com{path}"))
    } else {
        None
    }
}
