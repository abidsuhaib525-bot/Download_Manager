//! mydlm-grabber: Page link scanner / grabber (GetAll equivalent) + clipboard monitor.
//!
//! Own lightweight HTML tag scanner: pulls href/src/data-* /poster URLs out of
//! tags plus absolute media URLs inside inline scripts, resolves them against
//! the page base, dedupes, and classifies each one with mydlm-classify.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use mydlm_classify::{FileKind, FileTypeDb};

const MAX_HTML_BYTES: usize = 16 * 1024 * 1024;
const MAX_LINKS: usize = 50_000;
const MAX_TAG_LEN: usize = 8 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkSource {
    Anchor,
    Media,
    Asset,
    InlineScript,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub url: String,
    pub filename: String,
    pub type_id: String,
    pub kind: FileKind,
    pub source: LinkSource,
    pub tag: Option<String>,
    pub attribute: Option<String>,
}

impl Link {
    /// Media/content the download manager should offer (not pages or fragments).
    pub fn is_grabbable(&self) -> bool {
        self.kind != FileKind::Other && self.kind != FileKind::Image
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScanResult {
    pub links: Vec<Link>,
    pub media: Vec<Link>,
}

fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            let rest = &s[i..];
            if let Some(end) = rest[..rest.len().min(12)].find(';') {
                let ent = &rest[1..end];
                let decoded = match ent {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" | "#39" => Some('\''),
                    _ => {
                        if let Some(hex) = ent.strip_prefix("#x").or_else(|| ent.strip_prefix("#X")) {
                            u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                        } else if let Some(dec) = ent.strip_prefix('#') {
                            dec.parse::<u32>().ok().and_then(char::from_u32)
                        } else {
                            None
                        }
                    }
                };
                if let Some(c) = decoded {
                    out.push(c);
                    i += end + 1;
                    continue;
                }
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

struct Tag {
    name: String,
    attrs: Vec<(String, String)>,
}

impl Tag {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Parse the tag starting at html[start] == '<'. Returns None for comments,
/// doctypes, closing tags, or unterminated/malformed tags.
fn parse_tag(html: &str, start: usize) -> Option<(Tag, usize)> {
    let bytes = html.as_bytes();
    if bytes.get(start) != Some(&b'<') {
        return None;
    }
    let limit = (start + MAX_TAG_LEN).min(bytes.len());
    let mut i = start + 1;
    if i >= limit {
        return None;
    }
    if bytes[i] == b'!' || bytes[i] == b'?' || bytes[i] == b'/' {
        return None;
    }
    let name_start = i;
    while i < limit && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b':') {
        i += 1;
    }
    if i == name_start {
        return None;
    }
    let name = html[name_start..i].to_ascii_lowercase();
    let mut attrs = Vec::new();
    loop {
        while i < limit && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= limit {
            return None;
        }
        if bytes[i] == b'>' {
            return Some((Tag { name, attrs }, i + 1));
        }
        if bytes[i] == b'/' {
            i += 1;
            continue;
        }
        let an_start = i;
        while i < limit
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'>'
            && bytes[i] != b'/'
        {
            i += 1;
        }
        if i == an_start {
            i += 1;
            continue;
        }
        let attr_name = html[an_start..i].to_ascii_lowercase();
        while i < limit && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut value = String::new();
        if i < limit && bytes[i] == b'=' {
            i += 1;
            while i < limit && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < limit && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let q = bytes[i];
                i += 1;
                let v_start = i;
                while i < limit && bytes[i] != q {
                    i += 1;
                }
                if i >= limit {
                    return None;
                }
                value = decode_entities(&html[v_start..i]);
                i += 1;
            } else {
                let v_start = i;
                while i < limit && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                    i += 1;
                }
                value = decode_entities(&html[v_start..i]);
            }
        }
        if !attr_name.is_empty() {
            attrs.push((attr_name, value));
        }
    }
}

fn url_filename(url: &url::Url) -> String {
    let seg = url
        .path_segments()
        .and_then(|mut s| s.next_back())
        .unwrap_or("");
    if seg.is_empty() {
        return String::new();
    }
    url::form_urlencoded::parse(seg.as_bytes())
        .map(|(k, _)| k.into_owned())
        .collect::<Vec<_>>()
        .join("=")
}

fn resolve(base: Option<&url::Url>, raw: &str) -> Option<url::Url> {
    let t = raw.trim();
    if t.is_empty() || t.starts_with('#') {
        return None;
    }
    let lower = t.to_ascii_lowercase();
    if lower.starts_with("javascript:")
        || lower.starts_with("mailto:")
        || lower.starts_with("tel:")
        || lower.starts_with("data:")
        || lower.starts_with("blob:")
        || lower.starts_with("about:")
    {
        return None;
    }
    let joined = match base {
        Some(b) => b.join(t).ok()?,
        None => url::Url::parse(t).ok()?,
    };
    if joined.scheme() != "http" && joined.scheme() != "https" {
        return None;
    }
    Some(joined)
}

fn classify_url(db: &FileTypeDb, url: &url::Url) -> (String, FileKind) {
    let name = url_filename(url);
    let mut c = db.classify(&[], Some(&name), None);
    if c.kind == FileKind::Other {
        let c2 = db.classify(&[], Some(url.path()), None);
        if c2.kind != FileKind::Other {
            c = c2;
        }
    }
    if c.kind == FileKind::Other {
        if let Some(q) = url.query() {
            for (_, v) in url::form_urlencoded::parse(q.as_bytes()) {
                let c3 = db.classify(&[], Some(&v), None);
                if c3.kind != FileKind::Other {
                    c = c3;
                    break;
                }
            }
        }
    }
    (c.type_id, c.kind)
}

#[allow(clippy::too_many_arguments)]
fn push_link(
    db: &FileTypeDb,
    out: &mut Vec<Link>,
    seen: &mut HashSet<String>,
    base: Option<&url::Url>,
    raw: &str,
    source: LinkSource,
    tag: Option<&str>,
    attr: Option<&str>,
) {
    if out.len() >= MAX_LINKS {
        return;
    }
    let Some(u) = resolve(base, raw) else { return };
    let key = u.to_string();
    if !seen.insert(key.clone()) {
        return;
    }
    let filename = {
        let n = url_filename(&u);
        if n.is_empty() {
            let us = u.as_str();
            decode_entities(&us[..us.find('#').unwrap_or(us.len())])
                .split(['?', '#'])
                .next()
                .unwrap_or("")
                .to_string()
        } else {
            n
        }
    };
    let (type_id, kind) = classify_url(db, &u);
    out.push(Link {
        url: key,
        filename,
        type_id,
        kind,
        source,
        tag: tag.map(|s| s.to_string()),
        attribute: attr.map(|s| s.to_string()),
    });
}

fn scan_inline_scripts(
    db: &FileTypeDb,
    html: &str,
    base: Option<&url::Url>,
    out: &mut Vec<Link>,
    seen: &mut HashSet<String>,
) {
    let bytes = html.as_bytes();
    let mut i = 0usize;
    while i + 8 < bytes.len() && out.len() < MAX_LINKS {
        let slice = &html[i..];
        let rel = slice.find("http://").or_else(|| slice.find("https://"));
        let Some(rel) = rel else { break };
        let start = i + rel;
        let mut end = start;
        while end < bytes.len() {
            let b = bytes[end];
            if b.is_ascii_whitespace()
                || matches!(
                    b,
                    b'"' | b'\'' | 0x60 | b'<' | b'>' | b')' | b'}' | b']' | b',' | b'\\'
                )
            {
                break;
            }
            end += 1;
        }
        if end - start > 8 && end - start < 4096 {
            let candidate = &html[start..end];
            let trimmed = candidate.trim_end_matches(['.', ';', ':', '!']);
            if let Some(u) = resolve(base, trimmed) {
                let (_, kind) = classify_url(db, &u);
                if kind != FileKind::Other {
                    push_link(db, out, seen, base, trimmed, LinkSource::InlineScript, None, None);
                }
            }
        }
        i = end.max(start + 1);
        if i >= bytes.len() {
            break;
        }
    }
}

/// Extract all downloadable links from an HTML page. Base URL resolves relative
/// hrefs. Bounded by MAX_HTML_BYTES / MAX_TAG_LEN / MAX_LINKS.
pub fn extract_links(db: &FileTypeDb, base_url: &str, html: &str) -> Vec<Link> {
    let html = if html.len() > MAX_HTML_BYTES {
        let mut cut = MAX_HTML_BYTES;
        while cut > 0 && !html.is_char_boundary(cut) {
            cut -= 1;
        }
        &html[..cut]
    } else {
        html
    };
    let base = url::Url::parse(base_url).ok();
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let bytes = html.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && out.len() < MAX_LINKS {
        let Some(rel) = html[i..].find('<') else { break };
        let start = i + rel;
        if html[start..].starts_with("<!--") {
            if let Some(end) = html[start + 4..].find("-->") {
                i = start + 4 + end + 3;
            } else {
                break;
            }
            continue;
        }
        if let Some((tag, next)) = parse_tag(html, start) {
            i = next;
            let lower = tag.name.as_str();
            match lower {
                "a" => {
                    if let Some(h) = tag.attr("href") {
                        push_link(db, &mut out, &mut seen, base.as_ref(), h, LinkSource::Anchor, Some(&tag.name), Some("href"));
                    }
                }
                "video" => {
                    if let Some(v) = tag.attr("src") {
                        push_link(db, &mut out, &mut seen, base.as_ref(), v, LinkSource::Media, Some(&tag.name), Some("src"));
                    }
                    if let Some(v) = tag.attr("poster") {
                        push_link(db, &mut out, &mut seen, base.as_ref(), v, LinkSource::Asset, Some(&tag.name), Some("poster"));
                    }
                }
                "audio" | "source" | "track" | "embed" => {
                    if let Some(v) = tag.attr("src") {
                        push_link(db, &mut out, &mut seen, base.as_ref(), v, LinkSource::Media, Some(&tag.name), Some("src"));
                    }
                }
                "img" | "input" | "iframe" => {
                    if let Some(v) = tag.attr("src") {
                        push_link(db, &mut out, &mut seen, base.as_ref(), v, LinkSource::Asset, Some(&tag.name), Some("src"));
                    }
                }
                "object" => {
                    if let Some(v) = tag.attr("data") {
                        push_link(db, &mut out, &mut seen, base.as_ref(), v, LinkSource::Media, Some(&tag.name), Some("data"));
                    }
                }
                "meta" => {
                    if let Some(v) = tag.attr("content") {
                        let is_media_meta = tag
                            .attr("property")
                            .map(|p| p.starts_with("og:video") || p.starts_with("og:audio") || p.starts_with("twitter:player:stream"))
                            .unwrap_or(false);
                        if is_media_meta {
                            push_link(db, &mut out, &mut seen, base.as_ref(), v, LinkSource::Media, Some(&tag.name), Some("content"));
                        }
                    }
                }
                _ => {}
            }
            for (k, v) in &tag.attrs {
                if k.starts_with("data-")
                    && (k.contains("src") || k.contains("url") || k.contains("video") || k.contains("file") || k.contains("download"))
                {
                    push_link(db, &mut out, &mut seen, base.as_ref(), v, LinkSource::Media, Some(&tag.name), Some(k));
                }
            }
            if lower == "script" {
                if let Some(close) = html[i..].find("</script") {
                    let body_end = i + close;
                    scan_inline_scripts(db, &html[i..body_end], base.as_ref(), &mut out, &mut seen);
                    i = body_end;
                }
            }
        } else {
            i = start + 1;
        }
    }
    out
}

/// Full scan: all classified links plus grabbable media/content subset.
pub fn scan_page(db: &FileTypeDb, base_url: &str, html: &str) -> ScanResult {
    let links = extract_links(db, base_url, html);
    let media = links.iter().filter(|l| l.is_grabbable()).cloned().collect();
    ScanResult { links, media }
}

/// Extract http(s) URLs from arbitrary text (clipboard, chat, logs).
pub fn urls_in_text(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i + 8 < bytes.len() {
        let rest = &text[i..];
        let lower = rest.get(..8).unwrap_or("").to_ascii_lowercase();
        let rel = if lower.starts_with("http://") || lower.starts_with("https://") {
            Some(0)
        } else {
            match (rest.find("http://"), rest.find("https://")) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            }
        };
        let Some(rel) = rel else { break };
        let start = i + rel;
        let mut end = start;
        while end < bytes.len() {
            let b = bytes[end];
            if b.is_ascii_whitespace() || matches!(b, b'"' | b'\'' | 0x60 | b'<' | b'>' | b')' | b']' | b'}') {
                break;
            }
            end += 1;
        }
        let raw = text[start..end].trim_end_matches(['.', ',', ';', ':', '!', '?']);
        if raw.len() > 8 && seen.insert(raw.to_string()) {
            out.push(raw.to_string());
            if out.len() >= 256 {
                break;
            }
        }
        i = end.max(start + 1);
    }
    out
}

// ---------------- clipboard monitor ----------------

#[cfg(windows)]
mod clipboard {
    #[link(name = "user32")]
    extern "system" {
        fn OpenClipboard(hwnd_new_owner: isize) -> i32;
        fn CloseClipboard() -> i32;
        fn GetClipboardData(format: u32) -> isize;
        fn IsClipboardFormatAvailable(format: u32) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalLock(hmem: isize) -> *const u16;
        fn GlobalUnlock(hmem: isize) -> i32;
        fn GlobalSize(hmem: isize) -> usize;
    }

    const CF_UNICODETEXT: u32 = 13;
    const MAX_CLIP_CHARS: usize = 512 * 1024;

    pub fn read_text() -> Option<String> {
        unsafe {
            if IsClipboardFormatAvailable(CF_UNICODETEXT) == 0 {
                return None;
            }
            if OpenClipboard(0) == 0 {
                return None;
            }
            let handle = GetClipboardData(CF_UNICODETEXT);
            if handle == 0 {
                CloseClipboard();
                return None;
            }
            let ptr = GlobalLock(handle);
            if ptr.is_null() {
                CloseClipboard();
                return None;
            }
            let byte_size = GlobalSize(handle);
            let max_units = (byte_size / 2).min(MAX_CLIP_CHARS);
            let mut len = 0usize;
            while len < max_units {
                let ch = *ptr.add(len);
                if ch == 0 {
                    break;
                }
                len += 1;
            }
            let slice = std::slice::from_raw_parts(ptr, len);
            let text = String::from_utf16_lossy(slice);
            GlobalUnlock(handle);
            CloseClipboard();
            Some(text)
        }
    }
}

#[cfg(not(windows))]
mod clipboard {
    pub fn read_text() -> Option<String> {
        None
    }
}

/// Current clipboard text (CF_UNICODETEXT), if any.
pub fn read_clipboard_text() -> Option<String> {
    clipboard::read_text()
}

/// Stateful clipboard watcher: remembers the last seen clipboard content and
/// yields classified links only when the clipboard holds new URL(s).
#[derive(Debug, Default)]
pub struct ClipboardWatcher {
    db: FileTypeDb,
    last_text: Option<String>,
}

impl ClipboardWatcher {
    pub fn new(db: FileTypeDb) -> Self {
        Self { db, last_text: None }
    }

    /// Seed last_text without emitting links (call once at startup so existing
    /// clipboard content is not re-captured).
    pub fn prime(&mut self) {
        self.last_text = read_clipboard_text();
    }

    /// Poll once; returns new links if the clipboard changed to text with URLs.
    pub fn poll(&mut self) -> Vec<Link> {
        let Some(text) = read_clipboard_text() else {
            return Vec::new();
        };
        if self.last_text.as_deref() == Some(text.as_str()) {
            return Vec::new();
        }
        self.last_text = Some(text.clone());
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for raw in urls_in_text(&text) {
            if out.len() >= 32 {
                break;
            }
            let Some(u) = resolve(None, &raw) else { continue };
            let key = u.to_string();
            if !seen.insert(key.clone()) {
                continue;
            }
            let filename = {
                let n = url_filename(&u);
                if n.is_empty() { key.clone() } else { n }
            };
            let (type_id, kind) = classify_url(&self.db, &u);
            out.push(Link {
                url: key,
                filename,
                type_id,
                kind,
                source: LinkSource::Asset,
                tag: None,
                attribute: None,
            });
        }
        out
    }

    /// Poll repeatedly until stop flag is set (or max_polls reached, 0 = unbounded),
    /// forwarding new links to the callback.
    pub fn watch<F: FnMut(&Link)>(
        &mut self,
        interval: std::time::Duration,
        max_polls: u32,
        stop: &std::sync::atomic::AtomicBool,
        mut on_link: F,
    ) {
        let mut polls = 0u32;
        loop {
            if stop.load(std::sync::atomic::Ordering::Relaxed) {
                break;
            }
            if max_polls > 0 && polls >= max_polls {
                break;
            }
            for link in self.poll() {
                on_link(&link);
            }
            polls += 1;
            if max_polls == 0 || polls < max_polls {
                std::thread::sleep(interval.min(std::time::Duration::from_secs(5)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r##"<!doctype html>
<html><head>
<meta property="og:video" content="https://cdn.example.test/share/720.mp4">
<script>var cfg = {hls: "https://cdn.example.test/live/stream.m3u8", poster: "https://cdn.example.test/img/thumb.jpg", api: "https://cdn.example.test/api/null"};</script>
</head><body>
<a href="/files/Movie%202025.mkv?token=abc&amp;dl=1">Movie</a>
<a href="javascript:void(0)">skip</a>
<a href="mailto:a@b.c">skip</a>
<a href="#top">skip</a>
<a href="https://other.test/archive.zip">zip</a>
<a href="/files/Movie%202025.mkv?token=abc&amp;dl=1">dupe</a>
<img src="img/poster.jpg" data-src="/img/real-poster.webp">
<video src="media/clip.mp4" poster="media/poster.png"><source src="media/clip.webm" type="video/webm"></video>
<audio src="media/song.mp3"></audio>
<object data="media/movie.mov"></object>
<embed src="docs/manual.pdf">
<div data-download-url="/get/setup.exe"></div>
<!-- <a href="/hidden/secret.mp4">comment</a> -->
<a href="https://youtu.be/dQw4w9WgXcQ">youtube page</a>
</body></html>"##;

    #[test]
    fn page_scan_finds_and_classifies_links() {
        let db = FileTypeDb::builtin();
        let links = extract_links(&db, "https://site.test/", PAGE);
        let find = |u: &str| links.iter().find(|l| l.url == u);
        let mkv = find("https://site.test/files/Movie%202025.mkv?token=abc&dl=1").expect("mkv link");
        assert_eq!(mkv.kind, FileKind::Video);
        assert_eq!(mkv.filename, "Movie 2025.mkv");
        assert!(mkv.is_grabbable());
        assert_eq!(find("https://other.test/archive.zip").unwrap().kind, FileKind::Archive);
        assert_eq!(find("https://site.test/media/clip.mp4").unwrap().kind, FileKind::Video);
        assert_eq!(find("https://site.test/media/clip.webm").unwrap().kind, FileKind::Video);
        assert_eq!(find("https://site.test/media/song.mp3").unwrap().kind, FileKind::Audio);
        assert_eq!(find("https://site.test/docs/manual.pdf").unwrap().kind, FileKind::Document);
        assert_eq!(find("https://site.test/get/setup.exe").unwrap().kind, FileKind::Program);
        assert_eq!(find("https://cdn.example.test/live/stream.m3u8").unwrap().source, LinkSource::InlineScript);
        assert_eq!(find("https://cdn.example.test/share/720.mp4").unwrap().source, LinkSource::Media);
        assert_eq!(links.iter().filter(|l| l.url.contains("Movie%202025.mkv")).count(), 1);
        assert!(links.iter().all(|l| !l.url.contains("void(0)") && !l.url.contains("mailto") && !l.url.contains("hidden") && !l.url.contains("/api/null")));
        assert!(links.iter().all(|l| !l.url.ends_with("/#top")));
    }

    #[test]
    fn scan_page_media_subset_excludes_images_and_pages() {
        let db = FileTypeDb::builtin();
        let scan = scan_page(&db, "https://site.test/", PAGE);
        assert!(scan.media.iter().all(|l| l.is_grabbable()));
        assert!(scan.media.iter().any(|l| l.filename == "setup.exe"));
        assert!(!scan.media.iter().any(|l| l.filename == "poster.jpg"));
        assert!(!scan.media.iter().any(|l| l.filename == "thumb.jpg"));
        assert!(scan.links.iter().any(|l| l.url == "https://youtu.be/dQw4w9WgXcQ"));
    }

    #[test]
    fn malformed_html_is_bounded_and_safe() {
        let db = FileTypeDb::builtin();
        let junk = format!("<a href=\"/a.mp4\" <div class='x {} <a href=\"unterminated", "<".repeat(5000));
        let links = extract_links(&db, "https://site.test/", &junk);
        // Unterminated quote swallows the tag: bounded, no panic, no bogus link.
        assert!(links.is_empty());
        let broken = "<a href=\"/a.mp4\" broken <b><div class=x><a href='/b.mp3'>";
        let links2 = extract_links(&db, "https://site.test/", broken);
        assert!(links2.iter().any(|l| l.url == "https://site.test/a.mp4"));
        assert!(links2.iter().any(|l| l.url == "https://site.test/b.mp3"));
        assert!(extract_links(&db, "not a url", "<a href='/b.mp3'>").is_empty());
        assert!(extract_links(&db, "https://site.test/", "").is_empty());
        assert!(extract_links(&db, "https://site.test/", "<a href='https://x.test/../../etc/passwd'>").len() <= 1);
    }

    #[test]
    fn urls_in_text_handles_punctuation_and_multiple() {
        let text = "check this: https://site.test/a.mp4. and (http://site.test/b.mp3), plus https://site.test/a.mp4 again";
        let urls = urls_in_text(text);
        assert_eq!(urls, vec!["https://site.test/a.mp4", "http://site.test/b.mp3"]);
        assert!(urls_in_text("no links here").is_empty());
    }

    static CLIP_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn clipboard_read_and_watcher_are_safe_to_poll() {
        let _guard = CLIP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _ = read_clipboard_text();
        let mut w = ClipboardWatcher::new(FileTypeDb::builtin());
        w.prime();
        let _ = w.poll();
        let stop = std::sync::atomic::AtomicBool::new(true);
        let mut count = 0;
        w.watch(std::time::Duration::from_millis(10), 1, &stop, |_| count += 1);
        assert_eq!(count, 0);
    }

    #[cfg(windows)]
    mod clipboard_io {
        #[link(name = "user32")]
        extern "system" {
            pub fn OpenClipboard(hwnd_new_owner: isize) -> i32;
            pub fn CloseClipboard() -> i32;
            pub fn EmptyClipboard() -> i32;
            pub fn SetClipboardData(format: u32, hmem: isize) -> isize;
        }
        #[link(name = "kernel32")]
        extern "system" {
            pub fn GlobalAlloc(flags: u32, bytes: usize) -> isize;
            pub fn GlobalLock(hmem: isize) -> *const u16;
            pub fn GlobalUnlock(hmem: isize) -> i32;
        }
        pub fn set_text(text: &str) {
            let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            unsafe {
                if OpenClipboard(0) == 0 {
                    panic!("OpenClipboard failed");
                }
                EmptyClipboard();
                let h = GlobalAlloc(0x0002, wide.len() * 2);
                assert!(h != 0, "GlobalAlloc failed");
                let p = GlobalLock(h);
                assert!(!p.is_null());
                std::ptr::copy_nonoverlapping(wide.as_ptr(), p as *mut u16, wide.len());
                GlobalUnlock(h);
                let r = SetClipboardData(13, h);
                let _ = r;
                CloseClipboard();
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn clipboard_captures_new_link_and_ignores_unchanged() {
        let _guard = CLIP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let previous = read_clipboard_text();
        clipboard_io::set_text("look at https://cdn.example.test/video/clip 1080.mp4?x=1 .");
        let mut w = ClipboardWatcher::new(FileTypeDb::builtin());
        // First poll sees the text as new.
        let links = w.poll();
        assert!(links.iter().any(|l| l.url.starts_with("https://cdn.example.test/video/clip")), "links: {links:?}");
        // Second poll with the same clipboard yields nothing.
        assert!(w.poll().is_empty());
        // New clipboard content with another file link is captured.
        clipboard_io::set_text("https://files.test/archive.zip");
        let links2 = w.poll();
        assert_eq!(links2.len(), 1);
        assert_eq!(links2[0].kind, FileKind::Archive);
        // Restore the user's previous clipboard text when there was one.
        if let Some(prev) = previous {
            clipboard_io::set_text(&prev);
        }
    }
}
