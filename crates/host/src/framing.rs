//! Native messaging framing: 4-byte little-endian length + JSON UTF-8 payload.
//! Max message 1 MiB (hard reject above), as per the MyDLM IPC protocol.

use std::io::{Read, Write};

use serde_json::Value;

use crate::HostError;

pub const MAX_MESSAGE_BYTES: usize = 1024 * 1024;

/// Read an exact number of bytes; Ok(false) on clean EOF before any byte.
fn read_exact_or_eof<R: Read>(r: &mut R, buf: &mut [u8]) -> std::io::Result<bool> {
    let mut got = 0usize;
    while got < buf.len() {
        let n = r.read(&mut buf[got..])?;
        if n == 0 {
            if got == 0 {
                return Ok(false);
            }
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "truncated frame",
            ));
        }
        got += n;
    }
    Ok(true)
}

pub fn read_payload<R: Read>(r: &mut R) -> Result<Option<Vec<u8>>, HostError> {
    let mut len_buf = [0u8; 4];
    if !read_exact_or_eof(r, &mut len_buf)? {
        return Ok(None);
    }
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 {
        return Err(HostError::Framing("zero-length message".into()));
    }
    if len > MAX_MESSAGE_BYTES {
        return Err(HostError::Framing(format!(
            "message too large: {len} > {MAX_MESSAGE_BYTES}"
        )));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    Ok(Some(buf))
}

pub fn write_payload<W: Write>(w: &mut W, payload: &[u8]) -> Result<(), HostError> {
    if payload.is_empty() {
        return Err(HostError::Framing("empty message".into()));
    }
    if payload.len() > MAX_MESSAGE_BYTES {
        return Err(HostError::Framing(format!(
            "message too large: {} > {MAX_MESSAGE_BYTES}",
            payload.len()
        )));
    }
    w.write_all(&(payload.len() as u32).to_le_bytes())?;
    w.write_all(payload)?;
    w.flush()?;
    Ok(())
}

pub fn read_message<R: Read>(r: &mut R) -> Result<Option<Value>, HostError> {
    match read_payload(r)? {
        None => Ok(None),
        Some(buf) => serde_json::from_slice(&buf)
            .map(Some)
            .map_err(|e| HostError::Framing(format!("bad json: {e}"))),
    }
}

pub fn write_message<W: Write>(w: &mut W, v: &Value) -> Result<(), HostError> {
    let payload = serde_json::to_vec(v).map_err(|e| HostError::Framing(format!("encode: {e}")))?;
    write_payload(w, &payload)
}
