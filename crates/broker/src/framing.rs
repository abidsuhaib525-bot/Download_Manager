//! Broker pipe framing: 4-byte little-endian length + JSON payload (1 MiB cap).

use std::io::{Read, Write};

use serde_json::Value;

use crate::BrokerError;

pub const MAX_FRAME_BYTES: usize = 1024 * 1024;

pub fn read_frame<R: Read>(r: &mut R) -> Result<Option<Vec<u8>>, BrokerError> {
    let mut len_buf = [0u8; 4];
    let mut got = 0usize;
    while got < 4 {
        let n = r.read(&mut len_buf[got..])?;
        if n == 0 {
            if got == 0 {
                return Ok(None);
            }
            return Err(BrokerError::Framing("truncated length prefix".into()));
        }
        got += n;
    }
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 {
        return Err(BrokerError::Framing("zero-length frame".into()));
    }
    if len > MAX_FRAME_BYTES {
        return Err(BrokerError::Framing(format!(
            "frame too large: {len} > {MAX_FRAME_BYTES}"
        )));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    Ok(Some(buf))
}

pub fn write_frame<W: Write>(w: &mut W, payload: &[u8]) -> Result<(), BrokerError> {
    if payload.is_empty() {
        return Err(BrokerError::Framing("empty frame".into()));
    }
    if payload.len() > MAX_FRAME_BYTES {
        return Err(BrokerError::Framing(format!(
            "frame too large: {} > {MAX_FRAME_BYTES}",
            payload.len()
        )));
    }
    w.write_all(&(payload.len() as u32).to_le_bytes())?;
    w.write_all(payload)?;
    w.flush()?;
    Ok(())
}

pub fn write_value<W: Write>(w: &mut W, v: &Value) -> Result<(), BrokerError> {
    let payload = serde_json::to_vec(v)?;
    write_frame(w, &payload)
}
