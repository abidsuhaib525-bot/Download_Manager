//! Pure display formatting helpers (bytes, speed, ETA, URLs, names).

/// Human-readable size using binary units, IDM-style short form.
pub fn format_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if n < 1024 {
        return format!("{n} B");
    }
    let mut value = n as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if value >= 100.0 {
        format!("{:.0} {}", value, UNITS[unit])
    } else if value >= 10.0 {
        format!("{:.1} {}", value, UNITS[unit])
    } else {
        format!("{:.2} {}", value, UNITS[unit])
    }
}

pub fn format_speed(bytes_per_sec: u64) -> String {
    if bytes_per_sec == 0 {
        "0 KB/s".to_string()
    } else if bytes_per_sec < 1024 {
        format!("{bytes_per_sec} B/s")
    } else {
        format!("{}/s", format_bytes(bytes_per_sec))
    }
}

pub fn format_eta(seconds: u64) -> String {
    if seconds >= 99 * 3600 + 3599 {
        return "> 99 h".to_string();
    }
    let h = seconds / 3600;
    let m = (seconds % 3600) / 60;
    let s = seconds % 60;
    if h > 0 {
        format!("{h}h {m:02}m")
    } else if m > 0 {
        format!("{m}m {s:02}s")
    } else {
        format!("{s}s")
    }
}

/// Seconds remaining from bytes left and current speed; None when unknown.
pub fn eta_seconds(done: u64, total: Option<u64>, bytes_per_sec: u64) -> Option<u64> {
    let total = total?;
    if bytes_per_sec == 0 {
        return None;
    }
    let left = total.saturating_sub(done);
    Some(left / bytes_per_sec)
}

/// Rounded percent 0..=100; None when total size is unknown.
pub fn percent(done: u64, total: Option<u64>) -> Option<u8> {
    let total = total?;
    if total == 0 {
        return Some(100);
    }
    let p = (done as f64 / total as f64) * 100.0;
    Some(p.round().clamp(0.0, 100.0) as u8)
}

/// Host part of an http(s) URL without scheme/userinfo/port noise.
pub fn host_of(url: &str) -> String {
    let rest = url
        .split_once("://")
        .map(|(_, r)| r)
        .unwrap_or(url);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit_once('@').map(|(_, h)| h).unwrap_or(authority);
    host.split(':').next().unwrap_or("").to_ascii_lowercase()
}

/// Best-effort file name from a URL path (percent-decoded, query stripped).
pub fn file_name_from_url(url: &str) -> Option<String> {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let without_frag = rest.split('#').next().unwrap_or(rest);
    let path = match without_frag.split_once('/') {
        Some((_, p)) => p.split('?').next().unwrap_or(p),
        None => return None,
    };
    let last = path.rsplit('/').next().unwrap_or("");
    if last.is_empty() {
        return None;
    }
    let cleaned = last.replace("%20", " ");
    if cleaned.trim().is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

/// Truncate in the middle keeping the extension and the start of the name.
pub fn truncate_middle(name: &str, max_chars: usize) -> String {
    let chars: Vec<char> = name.chars().collect();
    if chars.len() <= max_chars || max_chars < 8 {
        return name.to_string();
    }
    let keep = max_chars - 1;
    let head = keep / 2 + keep % 2;
    let tail = keep / 2;
    let mut out = String::new();
    out.extend(chars[..head].iter());
    out.push('…');
    out.extend(chars[chars.len() - tail..].iter());
    out
}

/// Directory portion of a destination path for the subtitle line.
pub fn parent_dir(path: &str) -> String {
    let p = std::path::Path::new(path);
    p.parent()
        .map(|d| d.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path.to_string())
}
