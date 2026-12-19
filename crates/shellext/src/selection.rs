//! Selected-path resolution for the Explorer context menu.
//!
//! A shell selection yields URLs from:
//! - `.url` Internet Shortcut files (`URL=` under `[InternetShortcut]`)
//! - `.html` / `.htm` files: grabbable media/content links (via the page's
//!   `<base href>` for relative URLs; otherwise absolute links only)
//! - folders: one level of `.url` / `.html` / `.htm` files inside
//!
//! Everything is bounded: items, file sizes, folder entries, collected URLs.

use std::collections::HashSet;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use mydlm_classify::FileTypeDb;
use mydlm_grabber::extract_links;

pub const MAX_SELECTION_ITEMS: usize = 64;
pub const MAX_URL_FILE_BYTES: u64 = 64 * 1024;
pub const MAX_HTML_FILE_BYTES: u64 = 2 * 1024 * 1024;
pub const MAX_FOLDER_ENTRIES: usize = 256;
pub const MAX_FOLDER_LIST: usize = 1024;
pub const MAX_COLLECTED_URLS: usize = 64;

/// Parse an Internet Shortcut (.url) body and return an HTTP(S) URL.
pub fn parse_internet_shortcut(text: &str) -> Option<String> {
    for raw in text.lines() {
        let line = raw.trim().trim_start_matches('﻿');
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') || line.starts_with('[') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        if key.trim().eq_ignore_ascii_case("URL") {
            let url = value.trim().trim_matches('"').trim();
            let lower = url.to_ascii_lowercase();
            if lower.starts_with("http://") || lower.starts_with("https://") {
                return Some(url.to_string());
            }
            return None;
        }
    }
    None
}

fn read_bounded(path: &Path, max_bytes: u64) -> Option<Vec<u8>> {
    let file = File::open(path).ok()?;
    let mut buf = Vec::new();
    file.take(max_bytes.saturating_add(1)).read_to_end(&mut buf).ok()?;
    if buf.len() as u64 > max_bytes {
        return None;
    }
    Some(buf)
}

/// Find `<base href="http(s)://...">` in a saved page (bounded scan).
pub fn find_base_href(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let bytes = html.len();
    let mut from = 0usize;
    while from < bytes {
        let rel = lower[from..].find("<base")?;
        let start = from + rel;
        let tag_end = lower[start..].find('>').map(|e| start + e).unwrap_or(bytes);
        let end = (tag_end + 1).min(bytes);
        let tag = &html[start..end];
        let ltag = &lower[start..end];
        if let Some(rel_href) = ltag.find("href") {
            let after = tag.get(rel_href + 4..)?;
            let after_trim = after.trim_start();
            if let Some(rest) = after_trim.strip_prefix('=') {
                let rest = rest.trim_start();
                let value = if let Some(r) = rest.strip_prefix('"') {
                    r.split('"').next().unwrap_or("")
                } else if let Some(r) = rest.strip_prefix('\'') {
                    r.split('\'').next().unwrap_or("")
                } else {
                    rest.split(|c: char| c.is_ascii_whitespace() || c == '>').next().unwrap_or("")
                };
                let v = value.trim();
                let vl = v.to_ascii_lowercase();
                if vl.starts_with("http://") || vl.starts_with("https://") {
                    return Some(v.to_string());
                }
                if !v.is_empty() {
                    return None;
                }
            }
        }
        from = end.max(start + 5);
    }
    None
}

fn push_unique(out: &mut Vec<String>, seen: &mut HashSet<String>, url: String) {
    if out.len() >= MAX_COLLECTED_URLS {
        return;
    }
    if seen.insert(url.clone()) {
        out.push(url);
    }
}

fn collect_from_url_file(path: &Path, out: &mut Vec<String>, seen: &mut HashSet<String>) {
    let Some(bytes) = read_bounded(path, MAX_URL_FILE_BYTES) else { return };
    let text = String::from_utf8_lossy(&bytes);
    if let Some(url) = parse_internet_shortcut(&text) {
        push_unique(out, seen, url);
    }
}

fn collect_from_html_file(
    db: &FileTypeDb,
    path: &Path,
    out: &mut Vec<String>,
    seen: &mut HashSet<String>,
) {
    let Some(bytes) = read_bounded(path, MAX_HTML_FILE_BYTES) else { return };
    let text = String::from_utf8_lossy(&bytes);
    let base = find_base_href(&text).unwrap_or_else(|| "about:blank".to_string());
    for link in extract_links(db, &base, &text) {
        if !link.is_grabbable() {
            continue;
        }
        push_unique(out, seen, link.url);
    }
}

fn file_ext_lower(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default()
}

/// Collect download URLs reachable from the selected Explorer items.
pub fn collect_urls(db: &FileTypeDb, paths: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for raw in paths.iter().take(MAX_SELECTION_ITEMS) {
        if out.len() >= MAX_COLLECTED_URLS {
            break;
        }
        let path = Path::new(raw);
        let Ok(meta) = std::fs::metadata(path) else { continue };
        if meta.is_file() {
            match file_ext_lower(path).as_str() {
                "url" => collect_from_url_file(path, &mut out, &mut seen),
                "html" | "htm" => collect_from_html_file(db, path, &mut out, &mut seen),
                _ => {}
            }
        } else if meta.is_dir() {
            let Ok(rd) = std::fs::read_dir(path) else { continue };
            let mut entries: Vec<_> = rd.filter_map(|e| e.ok()).take(MAX_FOLDER_LIST).collect();
            entries.sort_by_key(|e| e.file_name());
            for entry in entries.into_iter().take(MAX_FOLDER_ENTRIES) {
                if out.len() >= MAX_COLLECTED_URLS {
                    break;
                }
                let Ok(ft) = entry.file_type() else { continue };
                if !ft.is_file() {
                    continue;
                }
                let p = entry.path();
                match file_ext_lower(&p).as_str() {
                    "url" => collect_from_url_file(&p, &mut out, &mut seen),
                    "html" | "htm" => collect_from_html_file(db, &p, &mut out, &mut seen),
                    _ => {}
                }
            }
        }
    }
    out
}
