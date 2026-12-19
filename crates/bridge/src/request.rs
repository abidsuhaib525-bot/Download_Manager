//! Validated download request handed to the engine by every bridge entry point.

use std::collections::BTreeMap;

use crate::error::BridgeError;
use crate::uri::{validate_target_url, MydlmUri, UriAction};

pub const MAX_HEADER_NAME_LEN: usize = 64;
pub const MAX_HEADER_VALUE_LEN: usize = 8 * 1024;
pub const MAX_HEADERS: usize = 16;
pub const MAX_DESTINATION_LEN: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeRequest {
    pub url: String,
    pub destination: Option<String>,
    pub headers: BTreeMap<String, String>,
}

pub fn valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_HEADER_NAME_LEN
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_|~".contains(&b))
}

impl BridgeRequest {
    pub fn new(url: &str) -> Result<Self, BridgeError> {
        validate_target_url(url)?;
        Ok(Self { url: url.to_string(), destination: None, headers: BTreeMap::new() })
    }

    pub fn with_referer(mut self, referer: Option<&str>) -> Result<Self, BridgeError> {
        if let Some(r) = referer.map(str::trim).filter(|s| !s.is_empty()) {
            validate_target_url(r)?;
            self.headers.insert("Referer".to_string(), r.to_string());
        }
        Ok(self)
    }

    pub fn with_destination(mut self, destination: Option<&str>) -> Result<Self, BridgeError> {
        if let Some(d) = destination.map(str::trim).filter(|s| !s.is_empty()) {
            if d.len() > MAX_DESTINATION_LEN
                || d.chars()
                    .any(|c| c.is_control() || matches!(c, '"' | '<' | '>' | '|' | '?' | '*'))
            {
                return Err(BridgeError::Uri("invalid destination path".into()));
            }
            self.destination = Some(d.to_string());
        }
        Ok(self)
    }

    pub fn header(mut self, name: &str, value: &str) -> Result<Self, BridgeError> {
        if !valid_header_name(name) {
            return Err(BridgeError::Uri(format!("invalid header name: {name}")));
        }
        if value.len() > MAX_HEADER_VALUE_LEN || value.chars().any(|c| c.is_control()) {
            return Err(BridgeError::Uri(format!("invalid header value for {name}")));
        }
        if self.headers.len() >= MAX_HEADERS && !self.headers.contains_key(name) {
            return Err(BridgeError::Uri("too many request headers".into()));
        }
        self.headers.insert(name.to_string(), value.to_string());
        Ok(self)
    }

    pub fn from_uri(uri: &MydlmUri) -> Result<Self, BridgeError> {
        if uri.action != UriAction::Download {
            return Err(BridgeError::Uri("uri action does not carry a download".into()));
        }
        let url = uri
            .params
            .get("url")
            .map(String::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| BridgeError::Uri("missing url parameter".into()))?;
        let mut req = Self::new(url)?;
        req = req.with_destination(uri.params.get("destination").map(String::as_str))?;
        req = req.with_referer(uri.params.get("referer").map(String::as_str))?;
        if let Some(cookie) = uri.params.get("cookie").filter(|s| !s.is_empty()) {
            req = req.header("Cookie", cookie)?;
        }
        if let Some(ua) = uri.params.get("useragent").filter(|s| !s.is_empty()) {
            req = req.header("User-Agent", ua)?;
        }
        for (k, v) in &uri.params {
            if let Some(name) = k.strip_prefix("h.") {
                let lower = name.to_ascii_lowercase();
                if matches!(
                    lower.as_str(),
                    "host" | "content-length" | "transfer-encoding" | "connection"
                ) {
                    return Err(BridgeError::Uri(format!("header not allowed from uri: {name}")));
                }
                req = req.header(name, v)?;
            }
        }
        Ok(req)
    }
}
