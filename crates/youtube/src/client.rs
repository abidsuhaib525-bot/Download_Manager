//! YouTube client: innertube player calls, watch-page fallback, session handling,
//! format resolution, expiry tracking and stream selection.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::player::{
    extract_json_string_field, extract_player_js_url, extract_player_response_json, PlayerResponse,
    RawFormat, StreamKind,
};
use crate::ExtractorError;

pub const DEFAULT_UA_ANDROID: &str =
    "com.google.android.youtube/20.10.38 (Linux; U; Android 14; en_US) gzip";
pub const DEFAULT_UA_BROWSER: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientVariant {
    Android,
    Web,
}

#[derive(Debug, Clone)]
pub struct Session {
    pub variant: ClientVariant,
    pub client_version: String,
    pub user_agent: String,
    pub hl: String,
    pub gl: String,
    pub visitor_data: Option<String>,
    pub cookie: Option<String>,
}

impl Session {
    pub fn android() -> Self {
        Self {
            variant: ClientVariant::Android,
            client_version: "20.10.38".into(),
            user_agent: DEFAULT_UA_ANDROID.into(),
            hl: "en".into(),
            gl: "US".into(),
            visitor_data: None,
            cookie: None,
        }
    }

    pub fn web() -> Self {
        Self {
            variant: ClientVariant::Web,
            client_version: "2.20261217.11.00".into(),
            user_agent: DEFAULT_UA_BROWSER.into(),
            hl: "en".into(),
            gl: "US".into(),
            visitor_data: None,
            cookie: None,
        }
    }

    pub fn with_cookie(mut self, cookie: impl Into<String>) -> Self {
        let c = cookie.into();
        self.cookie = if c.trim().is_empty() { None } else { Some(c) };
        self
    }

    pub fn with_visitor_data(mut self, visitor: impl Into<String>) -> Self {
        let v = visitor.into();
        self.visitor_data = if v.trim().is_empty() { None } else { Some(v) };
        self
    }

    pub fn with_language(mut self, hl: impl Into<String>, gl: impl Into<String>) -> Self {
        self.hl = hl.into();
        self.gl = gl.into();
        self
    }
}

impl Default for Session {
    fn default() -> Self {
        Self::android()
    }
}

#[derive(Debug, Clone)]
pub struct ResolvedFormat {
    pub itag: u32,
    pub kind: StreamKind,
    pub mime_type: String,
    pub container: String,
    pub url: String,
    pub bitrate: Option<u64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<u32>,
    pub quality_label: Option<String>,
    pub audio_quality: Option<String>,
    pub audio_codec: Option<String>,
    pub video_codec: Option<String>,
    pub content_length: Option<u64>,
    pub expires_at: Option<u64>,
}

impl ResolvedFormat {
    pub fn is_expired(&self, now_unix: u64) -> bool {
        self.expires_at.map(|e| now_unix >= e).unwrap_or(false)
    }
}

#[derive(Debug, Clone)]
pub struct ExtractResult {
    pub video_id: String,
    pub title: String,
    pub author: String,
    pub duration_seconds: Option<u64>,
    pub expires_at: u64,
    pub formats: Vec<ResolvedFormat>,
    pub variant: ClientVariant,
}

#[derive(Debug, Clone)]
pub struct Selection {
    pub video: Option<ResolvedFormat>,
    pub audio: Option<ResolvedFormat>,
    pub muxed: Option<ResolvedFormat>,
}

impl Selection {
    pub fn is_adaptive(&self) -> bool {
        self.video.is_some() && self.audio.is_some()
    }

    pub fn estimated_bytes(&self) -> Option<u64> {
        if self.is_adaptive() {
            let v = self.video.as_ref()?.content_length.unwrap_or(0);
            let a = self.audio.as_ref()?.content_length.unwrap_or(0);
            Some(v + a)
        } else {
            self.muxed.as_ref()?.content_length
        }
    }
}

impl ExtractResult {
    pub fn is_expired(&self, now_unix: u64) -> bool {
        now_unix >= self.expires_at
    }

    /// Pick the best video and audio streams at or below max_height.
    /// Adaptive MP4 (H.264 + AAC) is preferred so the own MP4 muxer can remux.
    pub fn select(&self, max_height: Option<u32>) -> Result<Selection, ExtractorError> {
        let height_ok = |f: &ResolvedFormat| match max_height {
            Some(max) => f.kind == StreamKind::Audio || f.height.unwrap_or(0) <= max,
            None => true,
        };

        let mut videos: Vec<&ResolvedFormat> = self
            .formats
            .iter()
            .filter(|f| f.kind == StreamKind::Video && height_ok(f))
            .collect();
        // rank: mp4 first, then height, fps, bitrate
        videos.sort_by_key(|f| {
            (
                if f.container == "mp4" { 0u8 } else { 1u8 },
                std::cmp::Reverse(f.height.unwrap_or(0)),
                std::cmp::Reverse(f.fps.unwrap_or(0)),
                std::cmp::Reverse(f.bitrate.unwrap_or(0)),
            )
        });
        let video = videos.first().map(|f| (*f).clone());

        let mut audios: Vec<&ResolvedFormat> = self
            .formats
            .iter()
            .filter(|f| f.kind == StreamKind::Audio)
            .collect();
        audios.sort_by_key(|f| {
            (
                if f.container == "mp4" { 0u8 } else { 1u8 },
                std::cmp::Reverse(f.bitrate.unwrap_or(0)),
            )
        });
        let audio = audios.first().map(|f| (*f).clone());

        if let (Some(v), Some(a)) = (&video, &audio) {
            if v.container == a.container {
                return Ok(Selection {
                    video: Some(v.clone()),
                    audio: Some(a.clone()),
                    muxed: None,
                });
            }
        }

        // Fall back to a muxed progressive format (classic 360p/720p).
        let mut muxed: Vec<&ResolvedFormat> = self
            .formats
            .iter()
            .filter(|f| f.kind == StreamKind::Muxed && height_ok(f))
            .collect();
        muxed.sort_by_key(|f| {
            (
                if f.container == "mp4" { 0u8 } else { 1u8 },
                std::cmp::Reverse(f.height.unwrap_or(0)),
                std::cmp::Reverse(f.bitrate.unwrap_or(0)),
            )
        });
        if let Some(m) = muxed.first() {
            return Ok(Selection {
                video: None,
                audio: None,
                muxed: Some((*m).clone()),
            });
        }
        // Last resort: adaptive pair even if containers differ (muxer will reject if unsupported).
        if let (Some(v), Some(a)) = (video, audio) {
            return Ok(Selection {
                video: Some(v),
                audio: Some(a),
                muxed: None,
            });
        }
        Err(ExtractorError::NoFormat(format!(
            "no downloadable stream at or below {:?}p",
            max_height
        )))
    }
}

impl ExtractResult {
    /// Pin a specific video/muxed itag (quality menu choice). Video-only itags
    /// pair with the best audio of the same container (mp4 preferred).
    pub fn select_itag(&self, itag: u32) -> Result<Selection, ExtractorError> {
        let target = self
            .formats
            .iter()
            .find(|f| f.itag == itag)
            .ok_or_else(|| ExtractorError::NoFormat(format!("itag {itag} not present in formats")))?;
        match target.kind {
            StreamKind::Muxed => Ok(Selection {
                video: None,
                audio: None,
                muxed: Some(target.clone()),
            }),
            StreamKind::Audio => Err(ExtractorError::NoFormat(format!(
                "itag {itag} is audio-only; pick a video itag or maxHeight"
            ))),
            StreamKind::Video => {
                let mut audios: Vec<&ResolvedFormat> = self
                    .formats
                    .iter()
                    .filter(|f| f.kind == StreamKind::Audio)
                    .collect();
                audios.sort_by_key(|f| {
                    (
                        if f.container == target.container { 0u8 } else { 1u8 },
                        if f.container == "mp4" { 0u8 } else { 1u8 },
                        std::cmp::Reverse(f.bitrate.unwrap_or(0)),
                    )
                });
                let audio = audios
                    .first()
                    .map(|f| (*f).clone())
                    .ok_or_else(|| {
                        ExtractorError::NoFormat(format!("no audio stream to pair with itag {itag}"))
                    })?;
                Ok(Selection {
                    video: Some(target.clone()),
                    audio: Some(audio),
                    muxed: None,
                })
            }
        }
    }
}

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn parse_url_expire(url: &str) -> Option<u64> {
    let q = url.split('?').nth(1)?;
    for part in q.split('&') {
        if let Some(v) = part.strip_prefix("expire=") {
            return v.parse().ok();
        }
    }
    None
}

/// Accept a raw video id or common URL shapes and return the 11-char id.
pub fn parse_video_id(input: &str) -> Option<String> {
    let s = input.trim();
    if s.len() == 11
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Some(s.to_string());
    }
    let candidate = if let Some(rest) = s.strip_prefix("https://") {
        rest
    } else if let Some(rest) = s.strip_prefix("http://") {
        rest
    } else if s.starts_with("youtu.be/") || s.starts_with("www.youtube.com/") || s.starts_with("youtube.com/") {
        s
    } else {
        return None;
    };
    if let Some(rest) = candidate.strip_prefix("youtu.be/") {
        let id: String = rest.chars().take_while(|c| *c != '?' && *c != '&' && *c != '/').collect();
        if id.len() == 11 {
            return Some(id);
        }
    }
    let host = candidate.split('/').next().unwrap_or("").split(':').next().unwrap_or("");
    let host_ok = host == "youtube.com"
        || host == "www.youtube.com"
        || host == "m.youtube.com"
        || host == "music.youtube.com"
        || host == "youtube-nocookie.com"
        || host == "www.youtube-nocookie.com";
    if !host_ok {
        return None;
    }
    let after_host = candidate.split('/').skip(1).collect::<Vec<_>>().join("/");
    for (k, v) in url::form_urlencoded::parse(after_host.split('?').nth(1).unwrap_or("").as_bytes()) {
        if k == "v" && v.len() == 11 {
            return Some(v.into_owned());
        }
    }
    let segs: Vec<&str> = after_host.split('/').collect();
    for (i, seg) in segs.iter().enumerate() {
        if matches!(*seg, "shorts" | "embed" | "live" | "v") {
            if let Some(rest) = segs.get(i + 1) {
                let id: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
                if id.len() == 11 {
                    return Some(id);
                }
            }
        }
    }
    None
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ClientContext {
    #[serde(rename = "clientName")]
    client_name: String,
    #[serde(rename = "clientVersion")]
    client_version: String,
    #[serde(rename = "androidSdkVersion", skip_serializing_if = "Option::is_none")]
    android_sdk_version: Option<u32>,
    hl: String,
    gl: String,
    #[serde(rename = "visitorData", skip_serializing_if = "Option::is_none")]
    visitor_data: Option<String>,
}

#[derive(Debug, Serialize)]
struct PlayerRequestBody<'a> {
    context: serde_json::Value,
    #[serde(rename = "videoId")]
    video_id: &'a str,
    #[serde(rename = "contentCheckOk")]
    content_check_ok: bool,
    #[serde(rename = "racyCheckOk")]
    racy_check_ok: bool,
}

fn session_client_json(session: &Session) -> ClientContext {
    match session.variant {
        ClientVariant::Android => ClientContext {
            client_name: "ANDROID".into(),
            client_version: session.client_version.clone(),
            android_sdk_version: Some(34),
            hl: session.hl.clone(),
            gl: session.gl.clone(),
            visitor_data: session.visitor_data.clone(),
        },
        ClientVariant::Web => ClientContext {
            client_name: "WEB".into(),
            client_version: session.client_version.clone(),
            android_sdk_version: None,
            hl: session.hl.clone(),
            gl: session.gl.clone(),
            visitor_data: session.visitor_data.clone(),
        },
    }
}

#[derive(Debug, Clone)]
struct WatchPage {
    player_response_json: Option<String>,
    player_js_url: Option<String>,
    visitor_data: Option<String>,
    client_version: Option<String>,
}

pub struct YoutubeClient {
    http: reqwest::Client,
    pub session: Session,
    player_js: Option<String>,
}

impl YoutubeClient {
    pub fn new() -> Result<Self, ExtractorError> {
        Self::with_session(Session::android())
    }

    pub fn with_session(session: Session) -> Result<Self, ExtractorError> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .connect_timeout(Duration::from_secs(10))
            .build()?;
        Ok(Self {
            http,
            session,
            player_js: None,
        })
    }

    pub fn with_player_js(mut self, js: impl Into<String>) -> Self {
        self.player_js = Some(js.into());
        self
    }

    pub fn cached_player_js(&self) -> Option<&str> {
        self.player_js.as_deref()
    }

    /// Forget cached player JS + expiry-sensitive state so a refresh re-fetches.
    pub fn clear_caches(&mut self) {
        self.player_js = None;
    }

    async fn load_player_js(&mut self, url: Option<&str>) -> Result<&str, ExtractorError> {
        if self.player_js.is_none() {
            let js_url = match url {
                Some(u) => u.to_string(),
                None => self.discover_player_js_url().await?,
            };
            let text = self.fetch_text(&js_url).await?;
            if text.len() < 10_000 {
                return Err(ExtractorError::Missing(format!(
                    "player JS too small ({} bytes) from {js_url}",
                    text.len()
                )));
            }
            self.player_js = Some(text);
        }
        Ok(self.player_js.as_deref().unwrap())
    }

    async fn discover_player_js_url(&self) -> Result<String, ExtractorError> {
        let html = self.fetch_text("https://www.youtube.com/watch?v=jNQXAC9IVRw").await?;
        extract_player_js_url(&html)
            .ok_or_else(|| ExtractorError::Missing("player base.js url not found in watch page".into()))
    }

    async fn fetch_text(&self, url: &str) -> Result<String, ExtractorError> {
        let mut req = self
            .http
            .get(url)
            .header(reqwest::header::USER_AGENT, &self.session.user_agent)
            .header(reqwest::header::ACCEPT_LANGUAGE, "en-US,en;q=0.9");
        if let Some(cookie) = &self.session.cookie {
            req = req.header(reqwest::header::COOKIE, cookie);
        }
        let resp = req.send().await?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(ExtractorError::Status {
                status: status.as_u16(),
                body: truncate(&body, 300),
            });
        }
        Ok(resp.text().await?)
    }

    async fn fetch_watch_page(&self, video_id: &str) -> Result<WatchPage, ExtractorError> {
        let url = format!("https://www.youtube.com/watch?v={video_id}&hl={}", self.session.hl);
        let mut req = self
            .http
            .get(url)
            .header(reqwest::header::USER_AGENT, DEFAULT_UA_BROWSER)
            .header(reqwest::header::ACCEPT_LANGUAGE, "en-US,en;q=0.9")
            .header(reqwest::header::ACCEPT, "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8");
        if let Some(cookie) = &self.session.cookie {
            req = req.header(reqwest::header::COOKIE, cookie);
        }
        let resp = req.send().await?;
        let status = resp.status();
        if !status.is_success() {
            return Err(ExtractorError::Status {
                status: status.as_u16(),
                body: String::new(),
            });
        }
        let html = resp.text().await?;
        Ok(WatchPage {
            player_response_json: extract_player_response_json(&html),
            player_js_url: extract_player_js_url(&html),
            visitor_data: extract_json_string_field(&html, "VISITOR_DATA")
                .or_else(|| extract_json_string_field(&html, "visitorData")),
            client_version: extract_json_string_field(&html, "INNERTUBE_CLIENT_VERSION"),
        })
    }

    async fn request_player(&self, video_id: &str, session: &Session) -> Result<PlayerResponse, ExtractorError> {
        let body = PlayerRequestBody {
            context: serde_json::json!({ "client": session_client_json(session) }),
            video_id,
            content_check_ok: true,
            racy_check_ok: true,
        };
        let mut req = self
            .http
            .post("https://www.youtube.com/youtubei/v1/player?prettyPrint=false")
            .header(reqwest::header::USER_AGENT, &session.user_agent)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header(reqwest::header::ORIGIN, "https://www.youtube.com")
            .header(
                reqwest::header::REFERER,
                format!("https://www.youtube.com/watch?v={video_id}"),
            )
            .json(&body);
        if let Some(visitor) = &session.visitor_data {
            req = req.header("X-Goog-Visitor-Id", visitor);
        }
        if let Some(cookie) = &session.cookie {
            req = req.header(reqwest::header::COOKIE, cookie);
        }
        let resp = req.send().await?;
        let status = resp.status();
        let text = resp.text().await?;
        if !status.is_success() {
            return Err(ExtractorError::Status {
                status: status.as_u16(),
                body: truncate(&text, 300),
            });
        }
        let parsed: PlayerResponse = serde_json::from_str(&text)?;
        Ok(parsed)
    }

    /// Full extraction for a video id or URL. Tries the configured session first,
    /// then falls back to the browser watch-page path with cipher decipher.
    pub async fn extract(&mut self, input: &str) -> Result<ExtractResult, ExtractorError> {
        let video_id = parse_video_id(input)
            .ok_or_else(|| ExtractorError::Missing(format!("not a YouTube video id/url: {input}")))?;
        let primary = self.extract_with_session(&video_id, self.session.clone()).await;
        let primary_err = match primary {
            Ok(r) => return Ok(r),
            Err(e) => e,
        };
        // Fallback: browser watch page + player JS decipher.
        let web_session = Session::web();
        match self.extract_with_watch_page(&video_id, &web_session).await {
            Ok(r) => Ok(r),
            Err(web_err) => Err(ExtractorError::Unplayable {
                status: format!("{primary_err} / fallback: {web_err}"),
                reason: "all client paths failed".into(),
            }),
        }
    }

    async fn extract_with_session(
        &mut self,
        video_id: &str,
        session: Session,
    ) -> Result<ExtractResult, ExtractorError> {
        let resp = self.request_player(video_id, &session).await?;
        resp.ensure_playable()?;
        if resp.all_formats().next().is_none() {
            return Err(ExtractorError::Unplayable {
                status: resp.status().to_string(),
                reason: "player response has no formats".into(),
            });
        }
        let js_url = extract_player_js_url_from_session_needed();
        let _ = js_url;
        self.build_result(video_id, &resp, None, session.variant).await
    }

    async fn extract_with_watch_page(
        &mut self,
        video_id: &str,
        session: &Session,
    ) -> Result<ExtractResult, ExtractorError> {
        let page = self.fetch_watch_page(video_id).await?;
        let mut resp: Option<PlayerResponse> = None;
        if let Some(json) = &page.player_response_json {
            if let Ok(p) = PlayerResponse::parse(json) {
                if p.ensure_playable().is_ok() && p.all_formats().next().is_some() {
                    resp = Some(p);
                }
            }
        }
        if resp.is_none() {
            // Try innertube with page-derived visitor data / client version.
            let mut s = session.clone();
            if let Some(v) = &page.visitor_data {
                s.visitor_data = Some(v.clone());
            }
            if let Some(cv) = &page.client_version {
                s.client_version = cv.clone();
            }
            if let Ok(p) = self.request_player(video_id, &s).await {
                if p.ensure_playable().is_ok() && p.all_formats().next().is_some() {
                    resp = Some(p);
                }
            }
        }
        let resp = resp.ok_or_else(|| {
            ExtractorError::Unplayable {
                status: "WATCH_PAGE".into(),
                reason: "watch page carried no playable player response".into(),
            }
        })?;
        self.build_result(video_id, &resp, page.player_js_url.as_deref(), ClientVariant::Web)
            .await
    }

    async fn build_result(
        &mut self,
        video_id: &str,
        resp: &PlayerResponse,
        player_js_url: Option<&str>,
        variant: ClientVariant,
    ) -> Result<ExtractResult, ExtractorError> {
        let needs_js = resp.all_formats().any(|f| {
            f.needs_decipher()
                || f.url
                    .as_deref()
                    .map(|u| u.contains("&n=") || u.contains("?n="))
                    .unwrap_or(false)
        });
        if needs_js {
            let _ = self.load_player_js(player_js_url).await?;
        }
        let js = self.player_js.clone();
        let now = now_unix();
        let mut formats = Vec::new();
        let mut resolve_errors = Vec::new();
        for raw in resp.all_formats() {
            match resolve_one(raw, js.as_deref()) {
                Ok(f) => formats.push(f),
                Err(e) => resolve_errors.push(format!("{}: {e}", raw.itag)),
            }
        }
        if formats.is_empty() {
            let detail = if resolve_errors.is_empty() {
                "no formats".to_string()
            } else {
                truncate(&resolve_errors.join("; "), 300)
            };
            return Err(ExtractorError::NoFormat(format!(
                "no format resolved for {video_id}: {detail}"
            )));
        }
        let exp_by_seconds = resp
            .expires_in_seconds()
            .map(|s| now.saturating_add(s))
            .unwrap_or(now + 6 * 3600);
        let exp_by_url = formats
            .iter()
            .filter_map(|f| f.expires_at)
            .min()
            .unwrap_or(exp_by_seconds);
        let expires_at = exp_by_seconds.min(exp_by_url);
        Ok(ExtractResult {
            video_id: video_id.to_string(),
            title: resp.title().to_string(),
            author: resp.author().to_string(),
            duration_seconds: resp.duration_seconds(),
            expires_at,
            formats,
            variant,
        })
    }

    /// Re-run extraction (used when cached URLs expired or a download hit 403).
    pub async fn refresh(&mut self, result: &ExtractResult) -> Result<ExtractResult, ExtractorError> {
        self.clear_caches();
        self.extract(&result.video_id).await
    }

    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }
}

fn extract_player_js_url_from_session_needed() -> Option<String> {
    None
}

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &s[..end])
}

fn resolve_one(raw: &RawFormat, player_js: Option<&str>) -> Result<ResolvedFormat, ExtractorError> {
    let url = raw.resolve_url(player_js)?;
    let kind = raw.kind();
    let expires_at = parse_url_expire(&url);
    Ok(ResolvedFormat {
        itag: raw.itag,
        kind,
        mime_type: raw.mime_type.clone(),
        container: raw.container().to_string(),
        url,
        bitrate: raw.bitrate.or(raw.average_bitrate),
        width: raw.width,
        height: raw.height,
        fps: raw.fps,
        quality_label: raw.quality_label.clone(),
        audio_quality: raw.audio_quality.clone(),
        audio_codec: raw.audio_codec(),
        video_codec: raw.video_codec(),
        content_length: raw.content_length_u64(),
        expires_at,
    })
}
