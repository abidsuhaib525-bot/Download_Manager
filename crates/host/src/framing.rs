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
        let n = match r.read(&mut buf[got..]) {
            Ok(n) => n,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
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

#[cfg(test)]
mod tests {
    use super::{read_payload, write_payload, MAX_MESSAGE_BYTES};
    use std::io::{self, Cursor, Read};

    struct InterruptOnce<R> {
        inner: R,
        interrupted: bool,
    }

    impl<R: Read> Read for InterruptOnce<R> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if !self.interrupted {
                self.interrupted = true;
                return Err(io::ErrorKind::Interrupted.into());
            }
            self.inner.read(buffer)
        }
    }

    #[test]
    fn payload_reader_retries_interrupted_reads() {
        let payload = b"{\"ok\":true}";
        let mut framed = (payload.len() as u32).to_le_bytes().to_vec();
        framed.extend_from_slice(payload);
        let mut reader = InterruptOnce { inner: Cursor::new(framed), interrupted: false };
        assert_eq!(read_payload(&mut reader).unwrap(), Some(payload.to_vec()));
    }

    #[test]
    fn payload_reader_rejects_oversized_frame_before_reading_body() {
        let size = (MAX_MESSAGE_BYTES as u32 + 1).to_le_bytes();
        assert!(read_payload(&mut Cursor::new(size)).is_err());
    }

    #[test]
    fn payload_reader_rejects_truncated_headers_and_bodies() {
        assert!(read_payload(&mut Cursor::new([1, 0])).is_err());
        let mut truncated = 8u32.to_le_bytes().to_vec();
        truncated.extend_from_slice(b"short");
        assert!(read_payload(&mut Cursor::new(truncated)).is_err());
    }

    #[test]
    fn payload_reader_rejects_zero_length_frames() {
        assert!(read_payload(&mut Cursor::new([0, 0, 0, 0])).is_err());
    }

    #[test]
    fn payload_writer_roundtrips_a_valid_frame() {
        let payload = b"{\"op\":\"ping\"}";
        let mut framed = Vec::new();
        write_payload(&mut framed, payload).unwrap();
        assert_eq!(read_payload(&mut Cursor::new(framed)).unwrap(), Some(payload.to_vec()));
    }

    #[test]
    fn payload_writer_accepts_the_limit_and_rejects_one_byte_over() {
        let payload = vec![b'x'; MAX_MESSAGE_BYTES];
        let mut framed = Vec::new();
        write_payload(&mut framed, &payload).unwrap();
        assert_eq!(
            u32::from_le_bytes(framed[..4].try_into().unwrap()) as usize,
            MAX_MESSAGE_BYTES
        );
        let decoded = read_payload(&mut Cursor::new(framed)).unwrap().unwrap();
        assert_eq!(decoded.len(), MAX_MESSAGE_BYTES);

        let too_large = vec![b'x'; MAX_MESSAGE_BYTES + 1];
        let mut untouched = Vec::new();
        assert!(write_payload(&mut untouched, &too_large).is_err());
        assert!(untouched.is_empty());
    }
}
