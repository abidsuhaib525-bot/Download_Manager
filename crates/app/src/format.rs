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
    let host = if let Some(bracketed) = host.strip_prefix('[') {
        bracketed.split(']').next().unwrap_or(bracketed)
    } else {
        host.split(':').next().unwrap_or(host)
    };
    host.to_ascii_lowercase()
}

fn percent_decode_path_component(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = std::str::from_utf8(bytes.get(index + 1..index + 3)?).ok()?;
            decoded.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

/// Best-effort file name from a URL path (percent-decoded, query stripped).
pub fn file_name_from_url(url: &str) -> Option<String> {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let without_query_or_fragment = rest.split(['?', '#']).next().unwrap_or(rest);
    let path = match without_query_or_fragment.split_once('/') {
        Some((_, p)) => p,
        None => return None,
    };
    let last = path.rsplit('/').next().unwrap_or("");
    if last.is_empty() {
        return None;
    }
    let decoded = percent_decode_path_component(last).unwrap_or_else(|| last.to_string());
    if decoded.trim().is_empty() {
        None
    } else {
        Some(decoded)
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

#[cfg(test)]
mod tests {
    use super::{file_name_from_url, host_of};

    #[test]
    fn host_display_handles_ipv6_ports_and_credentials() {
        assert_eq!(host_of("https://Example.COM:8443/file"), "example.com");
        assert_eq!(host_of("https://user:secret@[2001:DB8::1]:8443/file"), "2001:db8::1");
        assert_eq!(host_of("https://[::1]/file"), "::1");
    }

    #[test]
    fn url_filename_decodes_utf8_escapes_without_treating_plus_as_space() {
        assert_eq!(
            file_name_from_url("https://example.test/files/my%20file.mp4?token=x").as_deref(),
            Some("my file.mp4")
        );
        assert_eq!(
            file_name_from_url("https://example.test/caf%C3%A9.mp4").as_deref(),
            Some("café.mp4")
        );
        assert_eq!(
            file_name_from_url("https://example.test/plus+name.txt").as_deref(),
            Some("plus+name.txt")
        );
        assert_eq!(
            file_name_from_url("https://example.test/bad%ZZ.mp4").as_deref(),
            Some("bad%ZZ.mp4")
        );
        assert_eq!(file_name_from_url("https://example.test?redirect=/file.mp4"), None);
    }
}
