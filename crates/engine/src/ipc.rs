use serde_json::{json, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

use crate::{Engine, EngineError};

pub const DEFAULT_PIPE: &str = r"\\.\pipe\mydlm-engine";
const MAX_REQUEST_LINE_BYTES: usize = 1024 * 1024;

/// Read one newline-delimited request without allowing an unbounded allocation.
async fn read_request_line<R: AsyncBufRead + Unpin>(reader: &mut R) -> std::io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return if line.is_empty() { Ok(None) } else { Ok(Some(line)) };
        }
        let newline = available.iter().position(|byte| *byte == b'\n');
        let count = newline.map(|index| index + 1).unwrap_or(available.len());
        if line.len().saturating_add(count) > MAX_REQUEST_LINE_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "IPC request line exceeds 1 MiB limit",
            ));
        }
        let done = newline.is_some();
        line.extend_from_slice(&available[..count]);
        reader.consume(count);
        if done {
            if line.last() == Some(&b'\n') {
                line.pop();
            }
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return Ok(Some(line));
        }
    }
}

/// Serve line-delimited JSON on a named pipe (Windows). One request per line,
/// one response per line; `subscribe` streams engine events.
#[cfg(windows)]
pub async fn serve(engine: Engine, pipe_name: &str) -> Result<(), EngineError> {
    use tokio::net::windows::named_pipe::ServerOptions;

    let mut server = ServerOptions::new().first_pipe_instance(true).create(pipe_name)?;
    loop {
        server.connect().await?;
        let connected = server;
        server = ServerOptions::new().create(pipe_name)?;
        let engine = engine.clone();
        tokio::spawn(async move {
            let _ = handle_conn(connected, engine).await;
        });
    }
}

async fn write_value<W: AsyncWrite + Unpin>(w: &mut W, v: &Value) -> Result<(), EngineError> {
    let mut line = serde_json::to_string(v)?;
    line.push('\n');
    w.write_all(line.as_bytes()).await?;
    w.flush().await?;
    Ok(())
}

fn err_value(e: &EngineError) -> Value {
    json!({ "ok": false, "error": e.to_string() })
}

async fn handle_conn<S>(stream: S, engine: Engine) -> Result<(), EngineError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (reader, mut writer) = tokio::io::split(stream);
    let mut reader = BufReader::new(reader);
    while let Some(line) = read_request_line(&mut reader).await? {
        let line = std::str::from_utf8(&line)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                write_value(&mut writer, &json!({ "ok": false, "error": format!("bad json: {e}") })).await?;
                continue;
            }
        };
        let op = req.get("op").and_then(|v| v.as_str()).unwrap_or("");
        match op {
            "ping" => {
                write_value(&mut writer, &json!({ "ok": true, "pong": true })).await?;
            }
            "list" => match engine.list() {
                Ok(jobs) => write_value(&mut writer, &json!({ "ok": true, "jobs": jobs })).await?,
                Err(e) => write_value(&mut writer, &err_value(&e)).await?,
            },
            "enqueue" => {
                let url = req.get("url").and_then(|v| v.as_str()).unwrap_or("");
                let destination = req
                    .get("destination")
                    .and_then(|v| v.as_str())
                    .map(std::path::PathBuf::from);
                let mut headers = std::collections::HashMap::new();
                if let Some(obj) = req.get("headers").and_then(|v| v.as_object()) {
                    for (k, v) in obj {
                        if let Some(s) = v.as_str() {
                            headers.insert(k.clone(), s.to_string());
                        }
                    }
                }
                match engine.enqueue(url, destination, headers) {
                    Ok(id) => write_value(&mut writer, &json!({ "ok": true, "id": id })).await?,
                    Err(e) => write_value(&mut writer, &err_value(&e)).await?,
                }
            }
            "pause" | "resume" | "cancel" => {
                let id = req.get("id").and_then(|v| v.as_str()).unwrap_or("");
                let res = match op {
                    "pause" => engine.pause(id).await,
                    "cancel" => engine.cancel(id).await,
                    _ => engine.resume(id),
                };
                match res {
                    Ok(()) => write_value(&mut writer, &json!({ "ok": true })).await?,
                    Err(e) => write_value(&mut writer, &err_value(&e)).await?,
                }
            }
            "configure" => {
                let concurrency = match req.get("concurrency") {
                    None => None,
                    Some(v) => match v.as_u64().and_then(|n| usize::try_from(n).ok()) {
                        Some(n) => Some(n),
                        None => {
                            write_value(&mut writer, &json!({ "ok": false, "error": "concurrency must be an integer" })).await?;
                            continue;
                        }
                    },
                };
                let segments = match req.get("segments") {
                    None => None,
                    Some(v) => match v.as_u64().and_then(|n| u32::try_from(n).ok()) {
                        Some(n) => Some(n),
                        None => {
                            write_value(&mut writer, &json!({ "ok": false, "error": "segments must be an integer" })).await?;
                            continue;
                        }
                    },
                };
                let download_dir = match req.get("download_dir") {
                    None => None,
                    Some(v) => match v.as_str().filter(|path| !path.trim().is_empty()) {
                        Some(path) => Some(std::path::PathBuf::from(path)),
                        None => {
                            write_value(&mut writer, &json!({ "ok": false, "error": "download_dir must be a non-empty path" })).await?;
                            continue;
                        }
                    },
                };
                let speed = match req.get("speed_limit_bps") {
                    None => None,
                    Some(Value::Null) => Some(None),
                    Some(v) => match v.as_u64() {
                        Some(b) => Some(Some(b)),
                        None => {
                            write_value(
                                &mut writer,
                                &json!({ "ok": false, "error": "speed_limit_bps must be a number or null" }),
                            )
                            .await?;
                            continue;
                        }
                    },
                };
                match engine.configure(concurrency, segments, speed, download_dir) {
                    Ok(live) => {
                        write_value(
                            &mut writer,
                            &json!({
                                "ok": true,
                                "concurrency": live.concurrency,
                                "segments": live.segments,
                                "speed_limit_bps": live.speed_limit_bps,
                            }),
                        )
                        .await?
                    }
                    Err(e) => write_value(&mut writer, &err_value(&e)).await?,
                }
            }
            "subscribe" => {
                write_value(&mut writer, &json!({ "ok": true, "subscribed": true })).await?;
                let mut rx = engine.subscribe();
                loop {
                    match rx.recv().await {
                        Ok(ev) => {
                            let v = serde_json::to_value(&ev)?;
                            if write_value(&mut writer, &v).await.is_err() {
                                break;
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
            other => {
                write_value(&mut writer, &json!({ "ok": false, "error": format!("unknown op: {other}") })).await?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{read_request_line, MAX_REQUEST_LINE_BYTES};
    use tokio::io::BufReader;

    #[tokio::test]
    async fn bounded_line_reader_handles_crlf_and_final_unterminated_line() {
        let input = std::io::Cursor::new(b"ping\r\nlist".to_vec());
        let mut reader = BufReader::new(input);
        assert_eq!(read_request_line(&mut reader).await.unwrap(), Some(b"ping".to_vec()));
        assert_eq!(read_request_line(&mut reader).await.unwrap(), Some(b"list".to_vec()));
        assert_eq!(read_request_line(&mut reader).await.unwrap(), None);
    }

    #[tokio::test]
    async fn bounded_line_reader_accepts_a_line_at_the_size_limit() {
        let mut input = vec![b'x'; MAX_REQUEST_LINE_BYTES - 1];
        input.push(b'\n');
        let mut reader = BufReader::new(std::io::Cursor::new(input));
        let line = read_request_line(&mut reader).await.unwrap().unwrap();
        assert_eq!(line.len(), MAX_REQUEST_LINE_BYTES - 1);
    }

    #[tokio::test]
    async fn bounded_line_reader_rejects_oversized_request() {
        let input = std::io::Cursor::new(vec![b'x'; MAX_REQUEST_LINE_BYTES + 1]);
        let mut reader = BufReader::new(input);
        let error = read_request_line(&mut reader).await.unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }
}
