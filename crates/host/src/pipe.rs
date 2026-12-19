//! Blocking named-pipe client to the MyDLM engine (\\.\pipe\mydlm-engine).
//! One JSON request per line, one JSON response per line, 1 MiB line cap.

use std::io::{BufRead, BufReader, Read, Write};
use std::time::Duration;

use serde_json::{json, Value};

use crate::HostError;

pub const DEFAULT_ENGINE_PIPE: &str = r"\\.\pipe\mydlm-engine";
pub const MAX_LINE_BYTES: u64 = 1024 * 1024;

pub struct EnginePipe {
    name: String,
    stream: std::fs::File,
    reader: BufReader<std::fs::File>,
}

impl EnginePipe {
    pub fn connect(pipe_name: &str) -> Result<Self, HostError> {
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // GENERIC_READ | GENERIC_WRITE, share read/write
            let stream = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .share_mode(0x3)
                .open(pipe_name)?;
            let reader_file = stream.try_clone()?;
            Ok(Self {
                name: pipe_name.to_string(),
                stream,
                reader: BufReader::new(reader_file),
            })
        }
        #[cfg(not(windows))]
        {
            let _ = pipe_name;
            Err(HostError::Pipe("named pipes are Windows-only".into()))
        }
    }

    /// Connect with bounded retry/backoff (engine may still be starting).
    pub fn connect_with_retry(
        pipe_name: &str,
        attempts: u32,
        delay: Duration,
    ) -> Result<Self, HostError> {
        let total = attempts.max(1);
        let mut last: Option<HostError> = None;
        for i in 0..total {
            match Self::connect(pipe_name) {
                Ok(p) => return Ok(p),
                Err(e) => {
                    last = Some(e);
                    if i + 1 < total {
                        std::thread::sleep(delay.min(Duration::from_secs(2)));
                    }
                }
            }
        }
        Err(last.unwrap_or_else(|| HostError::Pipe("connect failed".into())))
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn request(&mut self, req: &Value) -> Result<Value, HostError> {
        let mut line = serde_json::to_string(req)
            .map_err(|e| HostError::Pipe(format!("encode: {e}")))?;
        line.push('\n');
        if line.len() as u64 > MAX_LINE_BYTES {
            return Err(HostError::Pipe("request too large".into()));
        }
        self.stream.write_all(line.as_bytes())?;
        self.stream.flush()?;

        let mut resp = String::new();
        {
            let mut limited = (&mut self.reader).take(MAX_LINE_BYTES + 1);
            let n = limited.read_line(&mut resp)?;
            if n == 0 {
                return Err(HostError::Pipe("engine closed pipe".into()));
            }
        }
        if resp.len() as u64 > MAX_LINE_BYTES {
            return Err(HostError::Pipe("response line too large".into()));
        }
        serde_json::from_str(resp.trim())
            .map_err(|e| HostError::Pipe(format!("bad engine json: {e}")))
    }

    pub fn ping(&mut self) -> Result<(), HostError> {
        let v = self.request(&json!({ "op": "ping" }))?;
        if v.get("ok").and_then(|b| b.as_bool()) == Some(true) {
            Ok(())
        } else {
            Err(HostError::Pipe(format!("engine ping failed: {v}")))
        }
    }

    pub fn enqueue(
        &mut self,
        url: &str,
        destination: Option<&str>,
        headers: &serde_json::Map<String, Value>,
    ) -> Result<String, HostError> {
        let mut req = json!({ "op": "enqueue", "url": url, "headers": Value::Object(headers.clone()) });
        if let Some(d) = destination {
            req["destination"] = Value::String(d.to_string());
        }
        let resp = self.request(&req)?;
        if resp.get("ok").and_then(|b| b.as_bool()) == Some(true) {
            resp.get("id")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .ok_or_else(|| HostError::Pipe("engine response missing id".into()))
        } else {
            Err(HostError::Pipe(
                resp.get("error")
                    .and_then(|v| v.as_str())
                    .unwrap_or("engine rejected enqueue")
                    .to_string(),
            ))
        }
    }
}
