//! WebM / Matroska (EBML) parsing: tracks, codec private data, and blocks.
//! Only what a remuxer needs: Info, Tracks, Clusters (SimpleBlock + BlockGroup).

use std::path::Path;

use crate::MediaError;

fn err(msg: impl Into<String>) -> MediaError {
    MediaError::Invalid(msg.into())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebmTrackType {
    Video,
    Audio,
    Other,
}

#[derive(Debug, Clone)]
pub struct WebmTrack {
    pub number: u64,
    pub kind: WebmTrackType,
    pub codec_id: String,
    pub codec_private: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub sampling_freq: f64,
    pub channels: u64,
    pub default_duration_ns: Option<u64>,
    pub codec_delay_ns: u64,
    pub seek_preroll_ns: u64,
    pub language: String,
}

#[derive(Debug, Clone)]
pub struct WebmBlock {
    pub track: u64,
    /// Absolute timestamp in nanoseconds.
    pub time_ns: i64,
    pub keyframe: bool,
    /// Raw frame data (lacing removed if single-frame; multi-frame lacing is expanded into separate blocks).
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct WebmFile {
    pub doc_type: String,
    pub timestamp_scale: u64,
    pub duration_ns: Option<f64>,
    pub tracks: Vec<WebmTrack>,
    pub blocks: Vec<WebmBlock>,
}

impl WebmFile {
    pub fn track(&self, number: u64) -> Option<&WebmTrack> {
        self.tracks.iter().find(|t| t.number == number)
    }
}

fn vint_width(first: u8) -> Option<usize> {
    if first == 0 {
        return None;
    }
    Some(first.leading_zeros() as usize + 1)
}

struct Cursor<'a> {
    d: &'a [u8],
    p: usize,
    end: usize,
}

impl<'a> Cursor<'a> {
    fn new(d: &'a [u8], start: usize, end: usize) -> Self {
        Self { d, p: start, end }
    }
    fn peek_byte(&self) -> Option<u8> {
        if self.p < self.end {
            Some(self.d[self.p])
        } else {
            None
        }
    }
    /// Read an element ID; returns bytes as u32 (marker preserved).
    fn read_id(&mut self) -> Option<u32> {
        let first = *self.d.get(self.p)?;
        let w = vint_width(first)?;
        if self.p + w > self.end || w > 4 {
            return None;
        }
        let mut v: u32 = 0;
        for i in 0..w {
            v = (v << 8) | self.d[self.p + i] as u32;
        }
        self.p += w;
        Some(v)
    }
    /// Read an element size vint; returns (value, unknown_flag).
    fn read_size(&mut self) -> Option<(u64, bool)> {
        let first = *self.d.get(self.p)?;
        let w = vint_width(first)?;
        if self.p + w > self.end || w > 8 {
            return None;
        }
        let mut v: u64 = (first as u64) & ((1u64 << (8 - w)) - 1);
        let mut all_ones = v == (1u64 << (8 - w)) - 1;
        for i in 1..w {
            let b = self.d[self.p + i] as u64;
            v = (v << 8) | b;
            if b != 0xFF {
                all_ones = false;
            }
        }
        self.p += w;
        let unknown = all_ones;
        Some((v, unknown))
    }
    fn read_uint(&mut self, n: usize) -> Option<u64> {
        if self.p + n > self.end || n > 8 {
            return None;
        }
        let mut v = 0u64;
        for i in 0..n {
            v = (v << 8) | self.d[self.p + i] as u64;
        }
        self.p += n;
        Some(v)
    }
    fn read_float(&mut self, n: usize) -> Option<f64> {
        if self.p + n > self.end {
            return None;
        }
        let f = match n {
            4 => f32::from_be_bytes(self.d[self.p..self.p + 4].try_into().ok()?) as f64,
            8 => f64::from_be_bytes(self.d[self.p..self.p + 8].try_into().ok()?),
            _ => return None,
        };
        self.p += n;
        Some(f)
    }
    fn read_str(&mut self, n: usize) -> Option<String> {
        if self.p + n > self.end {
            return None;
        }
        let s = String::from_utf8_lossy(&self.d[self.p..self.p + n]).into_owned();
        self.p += n;
        Some(s)
    }
    /// Vint-encoded unsigned integer (marker bit stripped).
    fn read_uint_element(&mut self) -> Option<u64> {
        let first = *self.d.get(self.p)?;
        let w = vint_width(first)?;
        if w > 8 || self.p + w > self.end {
            return None;
        }
        let mut v = (first as u64) & ((1u64 << (8 - w)) - 1);
        for i in 1..w {
            v = (v << 8) | self.d[self.p + i] as u64;
        }
        self.p += w;
        Some(v)
    }
}

fn element(data: &[u8], start: usize, end: usize) -> Option<(u32, usize, usize)> {
    let mut c = Cursor::new(data, start, end);
    let id = c.read_id()?;
    let (size, unknown) = c.read_size()?;
    let payload = c.p;
    let box_end = if unknown {
        end
    } else {
        let e = payload.checked_add(size as usize)?;
        if e > end {
            return None;
        }
        e
    };
    Some((id, payload, box_end))
}

fn payload_uint(data: &[u8], s: usize, e: usize) -> u64 {
    let mut v = 0u64;
    for b in &data[s..e.min(s + 8)] {
        v = (v << 8) | *b as u64;
    }
    v
}

fn parse_track_entry(data: &[u8], start: usize, end: usize) -> WebmTrack {
    let mut t = WebmTrack {
        number: 0,
        kind: WebmTrackType::Other,
        codec_id: String::new(),
        codec_private: Vec::new(),
        width: 0,
        height: 0,
        sampling_freq: 8000.0,
        channels: 1,
        default_duration_ns: None,
        codec_delay_ns: 0,
        seek_preroll_ns: 0,
        language: "eng".into(),
    };
    let mut p = start;
    while p < end {
        let Some((id, s, e)) = element(data, p, end) else { break };
        let mut c = Cursor::new(data, s, e);
        match id {
            0xD7 => t.number = payload_uint(data, s, e),
            0x83 => {
                let _ = &mut c;
                t.kind = match payload_uint(data, s, e) {
                    1 => WebmTrackType::Video,
                    2 => WebmTrackType::Audio,
                    _ => WebmTrackType::Other,
                }
            }
            0x86 => t.codec_id = c.read_str(e - s).unwrap_or_default(),
            0x63A2 => t.codec_private = data[s..e].to_vec(),
            0x23E383 => t.default_duration_ns = Some(payload_uint(data, s, e)),
            0x56AA => t.codec_delay_ns = payload_uint(data, s, e),
            0x56BB => t.seek_preroll_ns = payload_uint(data, s, e),
            0x22B59C => t.language = c.read_str(e - s).unwrap_or_else(|| "eng".into()),
            0xE0 => {
                let mut q = s;
                while q < e {
                    let Some((cid, cs, ce)) = element(data, q, e) else { break };
                    match cid {
                        0xB0 => t.width = payload_uint(data, cs, ce) as u32,
                        0xBA => t.height = payload_uint(data, cs, ce) as u32,
                        _ => {}
                    }
                    q = ce;
                }
            }
            0xE1 => {
                let mut q = s;
                while q < e {
                    let Some((cid, cs, ce)) = element(data, q, e) else { break };
                    let mut vc = Cursor::new(data, cs, ce);
                    match cid {
                        0xB5 => t.sampling_freq = vc.read_float(ce - cs).unwrap_or(8000.0),
                        0x9F => t.channels = payload_uint(data, cs, ce).max(1),
                        _ => {}
                    }
                    q = ce;
                }
            }
            _ => {}
        }
        p = e;
    }
    t
}

fn decode_lacing(
    data: &[u8],
    mut p: usize,
    end: usize,
    lacing: u8,
    count_hint: usize,
    base_time_ns: i64,
    track: u64,
    keyframe: bool,
    out: &mut Vec<WebmBlock>,
) -> bool {
    // Lacing modes: 1 = Xiph, 2 = fixed-size, 3 = EBML.
    let encoded = match Cursor::new(data, p, end).read_uint_element() {
        Some(v) if v >= 1 => v as usize,
        _ => return false,
    };
    p = {
        let mut c = Cursor::new(data, p, end);
        let _ = c.read_uint_element();
        c.p
    };
    let frames = encoded + 1;
    let mut sizes: Vec<usize> = Vec::with_capacity(frames);
    match lacing {
        1 => {
            for _ in 0..frames - 1 {
                let mut s = 0usize;
                loop {
                    let Some(&b) = data.get(p) else { return false };
                    p += 1;
                    s += b as usize;
                    if b != 255 {
                        break;
                    }
                }
                sizes.push(s);
            }
        }
        3 => {
            for _ in 0..frames - 1 {
                let c = Cursor::new(data, p, end);
                let Some(first) = c.peek_byte() else { return false };
                let w = match vint_width(first) {
                    Some(w) if w <= 8 => w,
                    _ => return false,
                };
                // unsigned vint: strip marker
                let mut v: u64 = (first as u64) & ((1u64 << (8 - w)) - 1);
                for i in 1..w {
                    v = (v << 8) | *data.get(p + i).unwrap_or(&0) as u64;
                }
                p += w;
                sizes.push((v + 1) as usize);
            }
        }
        2 => {
            let fixed = (end - p) / frames;
            for _ in 0..frames - 1 {
                sizes.push(fixed);
            }
        }
        _ => return false,
    }
    let used: usize = sizes.iter().sum();
    if used > end - p {
        return false;
    }
    sizes.push(end - p - used);
    let _ = count_hint;
    for (i, sz) in sizes.into_iter().enumerate() {
        if p + sz > end {
            return false;
        }
        out.push(WebmBlock {
            track,
            time_ns: base_time_ns,
            keyframe,
            payload: data[p..p + sz].to_vec(),
        });
        p += sz;
        let _ = i;
    }
    true
}

fn parse_block_payload(
    data: &[u8],
    s: usize,
    e: usize,
    cluster_ts: i64,
    scale: u64,
) -> Option<Vec<WebmBlock>> {
    let mut c = Cursor::new(data, s, e);
    let track = c.read_uint_element()?;
    let rel = c.read_uint(2)? as i16;
    let flags = c.read_uint(1)? as u8;
    let keyframe = flags & 0x80 != 0;
    let lacing = (flags >> 1) & 0x03;
    let time_ns = (cluster_ts + rel as i64) * scale as i64;
    let mut out = Vec::new();
    if lacing == 0 {
        out.push(WebmBlock {
            track,
            time_ns,
            keyframe,
            payload: data[c.p..e].to_vec(),
        });
    } else {
        let p = c.p;
        if !decode_lacing(data, p, e, lacing, 1, time_ns, track, keyframe, &mut out) {
            return None;
        }
    }
    Some(out)
}

fn parse_cluster(
    data: &[u8],
    start: usize,
    end: usize,
    scale: u64,
    blocks: &mut Vec<WebmBlock>,
) -> Result<(), MediaError> {
    let mut p = start;
    let mut cluster_ts = 0i64;
    while p < end {
        let Some((id, s, e)) = element(data, p, end) else { break };
        match id {
            0xE7 => {
                let mut c = Cursor::new(data, s, e);
                let _ = &mut c;
                cluster_ts = payload_uint(data, s, e) as i64;
            }
            0xA3 => {
                if let Some(bs) = parse_block_payload(data, s, e, cluster_ts, scale) {
                    blocks.extend(bs);
                }
            }
            0xA0 => {
                // BlockGroup: Block (0xA1) + optional ReferenceBlock (0xFB marks non-key)
                let mut q = s;
                let mut has_ref = false;
                let mut block_range: Option<(usize, usize)> = None;
                while q < e {
                    let Some((cid, cs, ce)) = element(data, q, e) else { break };
                    match cid {
                        0xA1 => block_range = Some((cs, ce)),
                        0xFB => has_ref = true,
                        _ => {}
                    }
                    q = ce;
                }
                if let Some((bs, be)) = block_range {
                    if let Some(mut bs_vec) = parse_block_payload(data, bs, be, cluster_ts, scale) {
                        for b in &mut bs_vec {
                            b.keyframe = !has_ref;
                        }
                        blocks.append(&mut bs_vec);
                    }
                }
            }
            _ => {}
        }
        p = e;
    }
    Ok(())
}

/// Parse a WebM / Matroska file from bytes.
pub fn parse_webm_bytes(data: &[u8]) -> Result<WebmFile, MediaError> {
    let mut doc_type = "matroska".to_string();
    let mut timestamp_scale = 1_000_000u64;
    let mut duration_ns: Option<f64> = None;
    let mut tracks: Vec<WebmTrack> = Vec::new();
    let mut blocks: Vec<WebmBlock> = Vec::new();
    let mut segment: Option<(usize, usize)> = None;

    let mut p = 0usize;
    while p < data.len() {
        let Some((id, s, e)) = element(data, p, data.len()) else { break };
        match id {
            0x1A45DFA3 => {
                let mut q = s;
                while q < e {
                    let Some((cid, cs, ce)) = element(data, q, e) else { break };
                    if cid == 0x4282 {
                        doc_type = String::from_utf8_lossy(&data[cs..ce]).into_owned();
                    }
                    q = ce;
                }
            }
            0x18538067 => {
                segment = Some((s, e));
                break;
            }
            _ => {}
        }
        p = e;
    }
    let Some((seg_s, seg_e)) = segment else {
        return Err(err("no EBML Segment"));
    };

    // First pass: Info + Tracks so timestamp_scale is known before clusters.
    let mut q = seg_s;
    while q < seg_e {
        let Some((id, s, e)) = element(data, q, seg_e) else { break };
        match id {
            0x1549A966 => {
                let mut r = s;
                while r < e {
                    let Some((iid, is, ie)) = element(data, r, e) else { break };
                    let mut c = Cursor::new(data, is, ie);
                    match iid {
                        0x2AD7B1 => timestamp_scale = payload_uint(data, is, ie).max(1),
                        0x4489 => duration_ns = c.read_float(ie - is).map(|d| d * timestamp_scale as f64),
                        _ => {}
                    }
                    r = ie;
                }
            }
            0x1654AE6B => {
                let mut r = s;
                while r < e {
                    let Some((iid, is, ie)) = element(data, r, e) else { break };
                    if iid == 0xAE {
                        tracks.push(parse_track_entry(data, is, ie));
                    }
                    r = ie;
                }
            }
            _ => {}
        }
        q = e;
    }

    // Second pass: top-level clusters.
    let mut q = seg_s;
    while q < seg_e {
        let Some((id, s, e)) = element(data, q, seg_e) else { break };
        if id == 0x1F43B675 {
            parse_cluster(data, s, e, timestamp_scale, &mut blocks)?;
        }
        q = e;
    }

    if tracks.is_empty() {
        return Err(err("no tracks in WebM"));
    }
    Ok(WebmFile {
        doc_type,
        timestamp_scale,
        duration_ns,
        tracks,
        blocks,
    })
}

/// Parse a WebM / Matroska file from disk.
pub fn parse_webm(path: &Path) -> Result<WebmFile, MediaError> {
    let data = std::fs::read(path)?;
    parse_webm_bytes(&data)
}
