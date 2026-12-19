//! mydlm-netmon: User-mode network traffic observer.
//!
//! Two observers, both bounded and fail-quiet:
//! - TCP flow table snapshot (GetExtendedTcpTable) with owning process name,
//!   diffed between polls into new/closed events.
//! - Plaintext HTTP header parser for proxy-style traffic: extracts requests,
//!   responses, Content-Disposition filenames and media download candidates.
//!   TLS payloads are opaque here; the browser extension supplies decrypted links.

use std::net::Ipv4Addr;

use serde::{Deserialize, Serialize};

use mydlm_classify::{FileKind, FileTypeDb};

#[derive(Debug, thiserror::Error)]
pub enum NetmonError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("win32 error {code}: {op}")]
    Win32 { code: u32, op: &'static str },
    #[error("malformed http: {0}")]
    Http(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TcpConnection {
    pub local_ip: Ipv4Addr,
    pub local_port: u16,
    pub remote_ip: Ipv4Addr,
    pub remote_port: u16,
    pub state: String,
    pub pid: u32,
    #[serde(default)]
    pub process: Option<String>,
}

impl TcpConnection {
    pub fn key(&self) -> (Ipv4Addr, u16, Ipv4Addr, u16) {
        (self.local_ip, self.local_port, self.remote_ip, self.remote_port)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlowEvent {
    Opened(TcpConnection),
    Closed(TcpConnection),
}

/// Diff two connection snapshots into opened/closed events. Pure and testable.
pub fn diff_connections(prev: &[TcpConnection], curr: &[TcpConnection]) -> Vec<FlowEvent> {
    let mut events = Vec::new();
    for c in curr {
        if !prev.iter().any(|p| p.key() == c.key()) {
            events.push(FlowEvent::Opened(c.clone()));
        }
    }
    for p in prev {
        if !curr.iter().any(|c| c.key() == p.key()) {
            events.push(FlowEvent::Closed(p.clone()));
        }
    }
    events
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct MibTcpRowOwnerPid {
        state: u32,
        local_addr: u32,
        local_port: u32,
        remote_addr: u32,
        remote_port: u32,
        owning_pid: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct MibTcp6RowOwnerPid {
        local_addr: [u8; 16],
        local_scope_id: u32,
        local_port: u32,
        remote_addr: [u8; 16],
        remote_scope_id: u32,
        remote_port: u32,
        state: u32,
        owning_pid: u32,
    }

    #[link(name = "iphlpapi")]
    extern "system" {
        fn GetExtendedTcpTable(
            p_tcp_table: *mut u8,
            pdw_size: *mut u32,
            b_order: i32,
            ul_af: u32,
            table_class: i32,
            reserved: u32,
        ) -> u32;
        fn GetTcpTable2(
            p_tcp_table: *mut u8,
            pdw_size: *mut u32,
            b_order: i32,
        ) -> u32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(desired_access: u32, inherit: i32, pid: u32) -> isize;
        fn CloseHandle(h: isize) -> i32;
        fn QueryFullProcessImageNameW(
            process: isize,
            flags: u32,
            exe_name: *mut u16,
            size: *mut u32,
        ) -> i32;
    }

    const AF_INET: u32 = 2;
    const AF_INET6: u32 = 23;
    const TCP_TABLE_OWNER_PID_ALL: i32 = 5;
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const TCP_TABLE_OWNER_PID_LISTENER: i32 = 3;

    fn state_name(state: u32) -> &'static str {
        match state {
            1 => "CLOSED",
            2 => "LISTEN",
            3 => "SYN_SENT",
            4 => "SYN_RCVD",
            5 => "ESTABLISHED",
            6 => "FIN_WAIT1",
            7 => "FIN_WAIT2",
            8 => "CLOSE_WAIT",
            9 => "CLOSING",
            10 => "LAST_ACK",
            11 => "TIME_WAIT",
            12 => "DELETE_TCB",
            _ => "UNKNOWN",
        }
    }

    fn port_from_network(raw: u32) -> u16 {
        let bytes = raw.to_ne_bytes();
        // Table stores port in network byte order in the first two bytes on LE.
        u16::from_be_bytes([bytes[0], bytes[1]])
    }

    fn process_name(pid: u32) -> Option<String> {
        if pid == 0 {
            return Some("System Idle Process".into());
        }
        if pid == 4 {
            return Some("System".into());
        }
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h == 0 {
                return None;
            }
            let mut buf = vec![0u16; 520];
            let mut size = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut size);
            CloseHandle(h);
            if ok == 0 {
                return None;
            }
            let os = OsString::from_wide(&buf[..size as usize]);
            let full = std::path::PathBuf::from(os);
            Some(full.file_name().and_then(|s| s.to_str()).unwrap_or("?").to_string())
        }
    }

    pub fn snapshot_tcp() -> Result<Vec<TcpConnection>, NetmonError> {
        let mut out = Vec::new();
        snapshot_v4(&mut out)?;
        let _ = snapshot_v6(&mut out);
        Ok(out)
    }

    fn query_table(family: u32, class: i32) -> Result<Vec<u8>, NetmonError> {
        let mut size: u32 = 0;
        let mut buf: Vec<u8> = Vec::new();
        for _ in 0..4 {
            let ret = unsafe {
                GetExtendedTcpTable(
                    if buf.is_empty() { std::ptr::null_mut::<u8>() } else { buf.as_mut_ptr() },
                    &mut size,
                    0,
                    family,
                    class,
                    0,
                )
            };
            if ret == 0 {
                buf.resize(size as usize, 0);
                let ret2 = unsafe {
                    GetExtendedTcpTable(buf.as_mut_ptr(), &mut size, 0, family, class, 0)
                };
                if ret2 == 0 {
                    buf.truncate(size as usize);
                    return Ok(buf);
                }
                if ret2 != ERROR_INSUFFICIENT_BUFFER {
                    return Err(NetmonError::Win32 { code: ret2, op: "GetExtendedTcpTable" });
                }
            } else if ret == ERROR_INSUFFICIENT_BUFFER {
                buf.resize(size as usize, 0);
            } else {
                return Err(NetmonError::Win32 { code: ret, op: "GetExtendedTcpTable" });
            }
        }
        let _ = GetTcpTable2;
        Err(NetmonError::Win32 { code: ERROR_INSUFFICIENT_BUFFER, op: "GetExtendedTcpTable" })
    }

    fn snapshot_v4(out: &mut Vec<TcpConnection>) -> Result<(), NetmonError> {
        let _ = TCP_TABLE_OWNER_PID_LISTENER;
        let buf = query_table(AF_INET, TCP_TABLE_OWNER_PID_ALL)?;
        if buf.len() < 4 {
            return Ok(());
        }
        let count = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
        let row_size = std::mem::size_of::<MibTcpRowOwnerPid>();
        let start = 4usize;
        for i in 0..count {
            let off = start + i * row_size;
            if off + row_size > buf.len() {
                break;
            }
            let row: MibTcpRowOwnerPid = unsafe {
                std::ptr::read_unaligned(buf.as_ptr().add(off) as *const MibTcpRowOwnerPid)
            };
            let local_ip = Ipv4Addr::from(row.local_addr.to_ne_bytes());
            let remote_ip = Ipv4Addr::from(row.remote_addr.to_ne_bytes());
            let conn = TcpConnection {
                local_ip,
                local_port: port_from_network(row.local_port),
                remote_ip,
                remote_port: port_from_network(row.remote_port),
                state: state_name(row.state).to_string(),
                pid: row.owning_pid,
                process: process_name(row.owning_pid),
            };
            if !out.iter().any(|c| c.key() == conn.key()) {
                out.push(conn);
            }
        }
        Ok(())
    }

    fn snapshot_v6(out: &mut Vec<TcpConnection>) -> Result<(), NetmonError> {
        // IPv6 mapped: report only IPv4-mapped peers; pure v6 rows are skipped
        // (user-mode observer focuses on IPv4 flows for now).
        let buf = query_table(AF_INET6, TCP_TABLE_OWNER_PID_ALL)?;
        if buf.len() < 4 {
            return Ok(());
        }
        let count = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
        let row_size = std::mem::size_of::<MibTcp6RowOwnerPid>();
        let start = 4usize;
        for i in 0..count {
            let off = start + i * row_size;
            if off + row_size > buf.len() {
                break;
            }
            let row: MibTcp6RowOwnerPid = unsafe {
                std::ptr::read_unaligned(buf.as_ptr().add(off) as *const MibTcp6RowOwnerPid)
            };
            // ::ffff:a.b.c.d mapped addresses
            let is_mapped = |a: &[u8; 16]| a[..10].iter().all(|b| *b == 0) && a[10] == 0xff && a[11] == 0xff;
            if !is_mapped(&row.remote_addr) {
                continue;
            }
            let local_ip = Ipv4Addr::new(row.local_addr[12], row.local_addr[13], row.local_addr[14], row.local_addr[15]);
            let remote_ip = Ipv4Addr::new(row.remote_addr[12], row.remote_addr[13], row.remote_addr[14], row.remote_addr[15]);
            let conn = TcpConnection {
                local_ip,
                local_port: port_from_network(row.local_port),
                remote_ip,
                remote_port: port_from_network(row.remote_port),
                state: state_name(row.state).to_string(),
                pid: row.owning_pid,
                process: process_name(row.owning_pid),
            };
            if !out.iter().any(|c| c.key() == conn.key()) {
                out.push(conn);
            }
        }
        Ok(())
    }
}

/// Snapshot current TCP connections (IPv4 + IPv4-mapped IPv6).
#[cfg(windows)]
pub fn snapshot_tcp() -> Result<Vec<TcpConnection>, NetmonError> {
    win::snapshot_tcp()
}

#[cfg(not(windows))]
pub fn snapshot_tcp() -> Result<Vec<TcpConnection>, NetmonError> {
    Ok(Vec::new())
}

/// Poll the TCP table at interval, invoking on_event for each opened/closed flow.
/// Bounded by max_polls (0 = until stop flag is set). Never holds state locks
/// across user callbacks.
#[cfg(windows)]
pub fn watch_flows<F: FnMut(&FlowEvent)>(
    interval: std::time::Duration,
    max_polls: u32,
    stop: &std::sync::atomic::AtomicBool,
    mut on_event: F,
) -> Result<(), NetmonError> {
    let mut prev: Vec<TcpConnection> = Vec::new();
    let mut polls = 0u32;
    loop {
        if stop.load(std::sync::atomic::Ordering::Relaxed) {
            break;
        }
        if max_polls > 0 && polls >= max_polls {
            break;
        }
        let curr = snapshot_tcp()?;
        if polls > 0 {
            for ev in diff_connections(&prev, &curr) {
                on_event(&ev);
            }
        }
        prev = curr;
        polls += 1;
        std::thread::sleep(interval);
    }
    Ok(())
}

// ---------------- plaintext HTTP observer ----------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HttpRequestInfo {
    pub method: String,
    pub target: String,
    pub host: Option<String>,
    pub headers: Vec<(String, String)>,
    pub content_length: Option<u64>,
}

impl HttpRequestInfo {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn absolute_url(&self, scheme: &str) -> String {
        if self.target.starts_with("http://") || self.target.starts_with("https://") {
            return self.target.clone();
        }
        let host = self.host.as_deref().unwrap_or("");
        let path = if self.target.starts_with('/') {
            self.target.clone()
        } else {
            format!("/{}", self.target)
        };
        format!("{scheme}://{host}{path}")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HttpResponseInfo {
    pub status: u16,
    pub reason: String,
    pub headers: Vec<(String, String)>,
    pub content_length: Option<u64>,
}

impl HttpResponseInfo {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn mime(&self) -> Option<&str> {
        self.header("Content-Type").map(|v| v.split(';').next().unwrap_or(v).trim())
    }

    /// Filename advertised via Content-Disposition, if any (RFC 5987 filename* preferred).
    pub fn disposition_filename(&self) -> Option<String> {
        let value = self.header("Content-Disposition")?;
        parse_content_disposition(value)
    }
}

/// Parse Content-Disposition: filename*=UTF-8''.. / filename="a b.mp4" / filename=name.bin
pub fn parse_content_disposition(value: &str) -> Option<String> {
    let mut plain: Option<String> = None;
    for part in value.split(';').skip(1) {
        let part = part.trim();
        let Some((k, v)) = part.split_once('=') else { continue };
        let key = k.trim().to_ascii_lowercase();
        let mut val = v.trim().trim_matches('"').to_string();
        if key == "filename*" {
            if let Some((_, encoded)) = val.split_once("''") {
                let decoded = percent_decode(encoded);
                return Some(trim_path_components(&decoded));
            }
            if let Some((_, encoded)) = val.split_once('\'') {
                let decoded = percent_decode(encoded);
                return Some(trim_path_components(&decoded));
            }
            return Some(trim_path_components(&val));
        }
        if key == "filename" && plain.is_none() {
            val = val.replace("\\\"", "\"");
            plain = Some(trim_path_components(&val));
        }
    }
    plain.filter(|s| !s.is_empty())
}

fn trim_path_components(name: &str) -> String {
    let s = name.rsplit(['/', '\\']).next().unwrap_or(name).trim();
    s.to_string()
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn find_header_end(data: &[u8]) -> Option<usize> {
    data.windows(4).position(|w| w == b"\r\n\r\n")
}

fn parse_headers(lines: &[&str]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            out.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    out
}

fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

/// Parse one HTTP/1.x request from the start of a buffer. Returns None unless the
/// full header block is present and the request line is valid.
pub fn parse_http_request(data: &[u8]) -> Result<Option<HttpRequestInfo>, NetmonError> {
    let Some(end) = find_header_end(data) else {
        return Ok(None);
    };
    if end > 64 * 1024 {
        return Err(NetmonError::Http("header block too large".into()));
    }
    let head = std::str::from_utf8(&data[..end]).map_err(|_| NetmonError::Http("non-utf8 headers".into()))?;
    let mut lines = head.split("\r\n");
    let request = lines.next().ok_or_else(|| NetmonError::Http("empty request".into()))?;
    let mut parts = request.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("").to_string();
    let version = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/") || method.is_empty() || target.is_empty() {
        return Err(NetmonError::Http(format!("bad request line: {request}")));
    }
    let headers = parse_headers(&lines.collect::<Vec<_>>());
    let content_length = header_value(&headers, "Content-Length").and_then(|v| v.parse().ok());
    let host = header_value(&headers, "Host").map(|s| s.to_string());
    Ok(Some(HttpRequestInfo { method, target, host, headers, content_length }))
}

/// Parse one HTTP/1.x response header block.
pub fn parse_http_response(data: &[u8]) -> Result<Option<HttpResponseInfo>, NetmonError> {
    let Some(end) = find_header_end(data) else {
        return Ok(None);
    };
    if end > 64 * 1024 {
        return Err(NetmonError::Http("header block too large".into()));
    }
    let head = std::str::from_utf8(&data[..end]).map_err(|_| NetmonError::Http("non-utf8 headers".into()))?;
    let mut lines = head.split("\r\n");
    let status_line = lines.next().ok_or_else(|| NetmonError::Http("empty response".into()))?;
    let mut parts = status_line.splitn(3, ' ');
    let proto = parts.next().unwrap_or("");
    if !proto.starts_with("HTTP/") {
        return Err(NetmonError::Http(format!("bad status line: {status_line}")));
    }
    let status: u16 = parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| NetmonError::Http(format!("bad status code: {status_line}")))?;
    let reason = parts.next().unwrap_or("").to_string();
    let headers = parse_headers(&lines.collect::<Vec<_>>());
    let content_length = header_value(&headers, "Content-Length").and_then(|v| v.parse().ok());
    Ok(Some(HttpResponseInfo { status, reason, headers, content_length }))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadCandidate {
    pub url: String,
    pub filename: String,
    pub mime: Option<String>,
    pub type_id: String,
    pub kind: FileKind,
    pub size: Option<u64>,
    pub from_disposition: bool,
}

/// Decide whether a plaintext HTTP response is a downloadable file.
/// Uses Content-Disposition first, then Content-Type, then URL extension.
/// HTML responses are never candidates (they are pages, not downloads).
pub fn detect_download(
    db: &FileTypeDb,
    url: &str,
    resp: &HttpResponseInfo,
) -> Option<DownloadCandidate> {
    let disposition_name = resp.disposition_filename();
    let mime = resp.mime().map(|s| s.to_string());
    if !(200..300).contains(&resp.status) {
        return None;
    }
    // HTML/JSON/plain text without attachment disposition are page traffic.
    let is_attachment = resp
        .header("Content-Disposition")
        .map(|v| v.to_ascii_lowercase().starts_with("attachment"))
        .unwrap_or(false);
    if let Some(m) = mime.as_deref() {
        let lower = m.to_ascii_lowercase();
        if !is_attachment && disposition_name.is_none() && (lower == "text/html" || lower == "application/xhtml+xml") {
            return None;
        }
        if !is_attachment && (lower.starts_with("text/") || lower == "application/json" || lower.starts_with("image/")) && disposition_name.is_none() {
            return None;
        }
    }
    let url_name = url
        .split(['?', '#'])
        .next()
        .unwrap_or(url)
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_string();
    let filename = disposition_name
        .clone()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let decoded = percent_decode(&url_name);
            if decoded.is_empty() {
                None
            } else {
                Some(decoded)
            }
        })?;
    let c = db.classify(&[], Some(&filename), mime.as_deref());
    let c2 = if c.type_id == "unknown" {
        db.classify(&[], Some(url), mime.as_deref())
    } else {
        c
    };
    if c2.kind == FileKind::Other && !is_attachment {
        return None;
    }
    Some(DownloadCandidate {
        url: url.to_string(),
        filename,
        mime,
        type_id: c2.type_id,
        kind: c2.kind,
        size: resp.content_length,
        from_disposition: disposition_name.is_some(),
    })
}

/// Combine a parsed request + response into a candidate (absolute URL resolved
/// against the request's Host header).
pub fn observe_exchange(
    db: &FileTypeDb,
    request: &HttpRequestInfo,
    response: &HttpResponseInfo,
    scheme: &str,
) -> Option<DownloadCandidate> {
    let url = request.absolute_url(scheme);
    detect_download(db, &url, response)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn(local_port: u16, remote_port: u16, state: &str) -> TcpConnection {
        TcpConnection {
            local_ip: Ipv4Addr::new(192, 168, 1, 5),
            local_port,
            remote_ip: Ipv4Addr::new(93, 184, 216, 34),
            remote_port,
            state: state.into(),
            pid: 1234,
            process: Some("chrome.exe".into()),
        }
    }

    #[test]
    fn diff_reports_opened_and_closed() {
        let a = conn(50000, 443, "ESTABLISHED");
        let b = conn(50001, 80, "ESTABLISHED");
        let c = conn(50002, 443, "SYN_SENT");
        let prev = vec![a.clone(), b.clone()];
        let curr = vec![b.clone(), c.clone()];
        let events = diff_connections(&prev, &curr);
        assert!(events.contains(&FlowEvent::Opened(c)));
        assert!(events.contains(&FlowEvent::Closed(a)));
        assert_eq!(events.len(), 2);
        assert!(diff_connections(&curr, &curr).is_empty());
    }

    #[test]
    fn parse_request_and_response_headers() {
        let req = b"GET /files/movie.mp4?token=abc HTTP/1.1\r\nHost: cdn.example.test\r\nUser-Agent: x\r\nRange: bytes=0-\r\n\r\n";
        let r = parse_http_request(req).unwrap().unwrap();
        assert_eq!(r.method, "GET");
        assert_eq!(r.headers.len(), 3);
        assert_eq!(r.host.as_deref(), Some("cdn.example.test"));
        assert_eq!(r.absolute_url("http"), "http://cdn.example.test/files/movie.mp4?token=abc");
        assert!(parse_http_request(b"GET / HTTP/1.1\r\nHost: a").unwrap().is_none());

        let resp = b"HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nContent-Length: 12345\r\n\r\nbody";
        let s = parse_http_response(resp).unwrap().unwrap();
        assert_eq!(s.status, 200);
        assert_eq!(s.reason, "OK");
        assert_eq!(s.mime(), Some("video/mp4"));
        assert_eq!(s.content_length, Some(12345));
        assert!(parse_http_response(b"NOPE\r\n\r\n").is_err());
    }

    #[test]
    fn content_disposition_variants() {
        assert_eq!(parse_content_disposition("attachment; filename=\"my report.pdf\"").as_deref(), Some("my report.pdf"));
        assert_eq!(parse_content_disposition("attachment; filename=setup.exe").as_deref(), Some("setup.exe"));
        assert_eq!(
            parse_content_disposition("attachment; filename*=UTF-8''na%C3%AFve%20clip.mp4").as_deref(),
            Some("na\u{ef}ve clip.mp4")
        );
        assert!(parse_content_disposition("inline").is_none());
        assert!(parse_content_disposition("attachment; filename=\"\"").is_none());
    }

    #[test]
    fn detect_download_prefers_disposition_and_skips_html() {
        let db = FileTypeDb::builtin();
        let mut h = b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"setup.exe\"\r\nContent-Length: 999\r\n\r\n".to_vec();
        h.extend_from_slice(b"");
        let resp = parse_http_response(&h).unwrap().unwrap();
        let cand = detect_download(&db, "http://x.test/get?id=1", &resp).unwrap();
        assert_eq!(cand.filename, "setup.exe");
        assert_eq!(cand.kind, FileKind::Program);
        assert_eq!(cand.size, Some(999));
        assert!(cand.from_disposition);

        let page = parse_http_response(b"HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n\r\n").unwrap().unwrap();
        assert!(detect_download(&db, "http://x.test/index.html", &page).is_none());

        let video = parse_http_response(b"HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nContent-Length: 10\r\n\r\n").unwrap().unwrap();
        let cand2 = detect_download(&db, "http://x.test/clip.mp4", &video).unwrap();
        assert_eq!(cand2.kind, FileKind::Video);
        assert!(!cand2.from_disposition);

        let req = parse_http_request(b"GET /song.mp3 HTTP/1.1\r\nHost: m.test\r\n\r\n").unwrap().unwrap();
        let audio = parse_http_response(b"HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nContent-Length: 500\r\n\r\n").unwrap().unwrap();
        let cand3 = observe_exchange(&db, &req, &audio, "http").unwrap();
        assert_eq!(cand3.url, "http://m.test/song.mp3");
        assert_eq!(cand3.kind, FileKind::Audio);
        assert_eq!(cand3.filename, "song.mp3");
    }

    #[cfg(windows)]
    #[test]
    fn tcp_snapshot_returns_well_formed_rows() {
        let conns = snapshot_tcp().unwrap();
        for c in &conns {
            assert!(c.local_port != 0 || c.state == "LISTEN" || c.state == "CLOSED", "odd row: {c:?}");
            assert!(!c.state.is_empty());
        }
    }
}
