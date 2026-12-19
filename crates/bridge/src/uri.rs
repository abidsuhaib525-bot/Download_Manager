//! mydlm:// URI parsing, validation and formatting.
//!
//! Shape: mydlm://<action>?<param>=<value>&...
//! Actions: download, ping.
//! download params: url (required, http/https), destination, referer, cookie,
//! userAgent, h.<Header-Name> (custom request headers).
//! Every key and value is percent-encoded; '+' is kept as a literal plus.

use std::collections::BTreeMap;

use crate::error::BridgeError;

pub const SCHEME: &str = "mydlm";
pub const MAX_URI_LEN: usize = 16 * 1024;
pub const MAX_URL_LEN: usize = 8 * 1024;
pub const MAX_PARAMS: usize = 32;
pub const MAX_KEY_LEN: usize = 64;
pub const MAX_PARAM_VALUE_LEN: usize = 8 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UriAction {
    Download,
    Ping,
}

impl UriAction {
    pub fn as_str(self) -> &'static str {
        match self {
            UriAction::Download => "download",
            UriAction::Ping => "ping",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "download" => Some(UriAction::Download),
            "ping" => Some(UriAction::Ping),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MydlmUri {
    pub action: UriAction,
    /// Lower-cased parameter names; last duplicate wins.
    pub params: BTreeMap<String, String>,
}

/// Only absolute http/https URLs with a non-empty authority are routed.
pub fn validate_target_url(url: &str) -> Result<(), BridgeError> {
    if url.is_empty() {
        return Err(BridgeError::Url("empty url".into()));
    }
    if url.len() > MAX_URL_LEN {
        return Err(BridgeError::Url(format!("url longer than {MAX_URL_LEN} bytes")));
    }
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(BridgeError::Url("url contains whitespace or control characters".into()));
    }
    let lower = url.to_ascii_lowercase();
    let rest = if let Some(r) = lower.strip_prefix("https://") {
        r
    } else if let Some(r) = lower.strip_prefix("http://") {
        r
    } else {
        return Err(BridgeError::Url("only http/https target urls are routed".into()));
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('\\') || authority.contains('@') && authority.is_empty() {
        return Err(BridgeError::Url("url has no host".into()));
    }
    Ok(())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub fn percent_encode(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len() * 3);
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

pub fn percent_decode(input: &str) -> Result<String, BridgeError> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(BridgeError::Uri("truncated percent escape".into()));
            }
            let hi = hex_val(bytes[i + 1])
                .ok_or_else(|| BridgeError::Uri("invalid percent escape".into()))?;
            let lo = hex_val(bytes[i + 2])
                .ok_or_else(|| BridgeError::Uri("invalid percent escape".into()))?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| BridgeError::Uri("percent-decoded bytes are not utf-8".into()))
}

impl MydlmUri {
    pub fn parse(raw: &str) -> Result<Self, BridgeError> {
        if raw.len() > MAX_URI_LEN {
            return Err(BridgeError::Uri(format!("uri longer than {MAX_URI_LEN} bytes")));
        }
        let trimmed = raw.trim_matches(|c: char| c <= ' ');
        if trimmed.chars().any(|c| c.is_control()) {
            return Err(BridgeError::Uri("uri contains control characters".into()));
        }
        let lower = trimmed.to_ascii_lowercase();
        let rest = if lower.starts_with("mydlm://") {
            &trimmed[8..]
        } else if lower.starts_with("mydlm:") {
            &trimmed[6..]
        } else {
            return Err(BridgeError::Uri("missing mydlm: scheme".into()));
        };
        let rest = rest.trim_start_matches('/');
        let without_fragment = rest.split('#').next().unwrap_or("");
        let (authority, query) = match without_fragment.split_once('?') {
            Some((a, q)) => (a, Some(q)),
            None => (without_fragment, None),
        };
        let action_str = authority.trim_end_matches('/').to_ascii_lowercase();
        let action = UriAction::parse(&action_str)
            .ok_or_else(|| BridgeError::Uri(format!("unknown mydlm action: {action_str}")))?;

        let mut params = BTreeMap::new();
        if let Some(q) = query {
            for pair in q.split('&') {
                if pair.is_empty() {
                    continue;
                }
                let (k, v) = match pair.split_once('=') {
                    Some((k, v)) => (k, v),
                    None => (pair, ""),
                };
                let key = percent_decode(k)?.to_ascii_lowercase();
                let val = percent_decode(v)?;
                if key.is_empty() || key.len() > MAX_KEY_LEN {
                    return Err(BridgeError::Uri("invalid parameter name".into()));
                }
                if val.len() > MAX_PARAM_VALUE_LEN {
                    return Err(BridgeError::Uri(format!("parameter {key} value too long")));
                }
                if key.chars().chain(val.chars()).any(|c| c.is_control()) {
                    return Err(BridgeError::Uri("parameter contains control characters".into()));
                }
                if params.len() >= MAX_PARAMS && !params.contains_key(&key) {
                    return Err(BridgeError::Uri("too many parameters".into()));
                }
                params.insert(key, val);
            }
        }
        Ok(Self { action, params })
    }

    pub fn format(&self) -> String {
        let mut out = format!("{SCHEME}://{}", self.action.as_str());
        let mut first = true;
        for (k, v) in &self.params {
            out.push(if first { '?' } else { '&' });
            first = false;
            out.push_str(&percent_encode(k));
            out.push('=');
            out.push_str(&percent_encode(v));
        }
        out
    }

    pub fn download_uri(url: &str, referer: Option<&str>) -> String {
        let mut params = BTreeMap::new();
        params.insert("url".to_string(), url.to_string());
        if let Some(r) = referer {
            params.insert("referer".to_string(), r.to_string());
        }
        Self { action: UriAction::Download, params }.format()
    }
}
