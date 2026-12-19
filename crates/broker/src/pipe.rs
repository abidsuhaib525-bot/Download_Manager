//! Broker named-pipe transport: framed JSON server + blocking client.

use std::io::{BufReader, Write};
use std::sync::Arc;

use serde_json::Value;

use crate::framing::read_frame;
use crate::{Broker, BrokerError};

pub const DEFAULT_BROKER_PIPE: &str = r"\\.\pipe\mydlm-broker";

#[cfg(windows)]
pub async fn serve(
    pipe_name: &str,
    broker: Arc<Broker>,
    max_connections: Option<u32>,
) -> Result<(), BrokerError> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::windows::named_pipe::ServerOptions;

    async fn handle<S>(
        mut stream: S,
        broker: Arc<Broker>,
    ) -> Result<(), BrokerError>
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    {
        loop {
            let mut len_buf = [0u8; 4];
            match stream.read_exact(&mut len_buf).await {
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
                Err(e) => return Err(BrokerError::Io(e)),
            }
            let len = u32::from_le_bytes(len_buf) as usize;
            if len == 0 || len > crate::framing::MAX_FRAME_BYTES {
                let _ = stream
                    .write_all(&(0u32).to_le_bytes())
                    .await;
                return Err(BrokerError::Framing(format!("bad frame length: {len}")));
            }
            let mut payload = vec![0u8; len];
            stream.read_exact(&mut payload).await?;
            let req: Value = match serde_json::from_slice(&payload) {
                Ok(v) => v,
                Err(e) => {
                    let reply = serde_json::json!({ "ok": false, "error": format!("bad json: {e}") });
                    write_async(&mut stream, &reply).await?;
                    continue;
                }
            };
            let reply = broker.dispatch(&req);
            write_async(&mut stream, &reply).await?;
        }
    }

    async fn write_async<S>(
        stream: &mut S,
        v: &Value,
    ) -> Result<(), BrokerError>
    where
        S: tokio::io::AsyncWrite + Unpin,
    {
        let payload = serde_json::to_vec(v)?;
        if payload.is_empty() || payload.len() > crate::framing::MAX_FRAME_BYTES {
            return Err(BrokerError::Framing("reply size invalid".into()));
        }
        stream
            .write_all(&(payload.len() as u32).to_le_bytes())
            .await?;
        stream.write_all(&payload).await?;
        stream.flush().await?;
        Ok(())
    }

    let mut server = ServerOptions::new()
        .first_pipe_instance(true)
        .create(pipe_name)?;
    let mut served: u32 = 0;
    loop {
        server.connect().await?;
        let connected = server;
        server = ServerOptions::new().create(pipe_name)?;
        served += 1;
        let last = max_connections.map(|m| served >= m).unwrap_or(false);
        if last {
            return handle(connected, broker).await;
        }
        let broker = broker.clone();
        tokio::spawn(async move {
            let _ = handle(connected, broker).await;
        });
    }
}

/// Blocking broker client (engine/UI side).
pub struct BrokerClient {
    name: String,
    stream: std::fs::File,
    reader: BufReader<std::fs::File>,
}

impl BrokerClient {
    pub fn connect(pipe_name: &str) -> Result<Self, BrokerError> {
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let stream = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .share_mode(0x3)
                .open(pipe_name)?;
            let reader = BufReader::new(stream.try_clone()?);
            Ok(Self {
                name: pipe_name.to_string(),
                stream,
                reader,
            })
        }
        #[cfg(not(windows))]
        {
            let _ = pipe_name;
            Err(BrokerError::Unsupported("named pipes are Windows-only"))
        }
    }

    pub fn connect_with_retry(
        pipe_name: &str,
        attempts: u32,
        delay: std::time::Duration,
    ) -> Result<Self, BrokerError> {
        let total = attempts.max(1);
        let mut last: Option<BrokerError> = None;
        for i in 0..total {
            match Self::connect(pipe_name) {
                Ok(c) => return Ok(c),
                Err(e) => {
                    last = Some(e);
                    if i + 1 < total {
                        std::thread::sleep(delay.min(std::time::Duration::from_secs(2)));
                    }
                }
            }
        }
        Err(last.unwrap_or_else(|| BrokerError::Pipe("connect failed".into())))
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn request(&mut self, req: &Value) -> Result<Value, BrokerError> {
        let payload = serde_json::to_vec(req)?;
        if payload.len() > crate::framing::MAX_FRAME_BYTES {
            return Err(BrokerError::Pipe("request too large".into()));
        }
        self.stream.write_all(&(payload.len() as u32).to_le_bytes())?;
        self.stream.write_all(&payload)?;
        self.stream.flush()?;
        let Some(reply) = read_frame(&mut self.reader)? else {
            return Err(BrokerError::Pipe("broker closed pipe".into()));
        };
        serde_json::from_slice(&reply).map_err(|e| BrokerError::Pipe(format!("bad broker json: {e}")))
    }
}
