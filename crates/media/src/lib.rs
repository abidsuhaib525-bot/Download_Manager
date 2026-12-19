//! Media container parsing: MP4 (regular + fragmented DASH/fMP4) sample extraction.
//! No decoding, no ffmpeg: walks ISO-BMFF boxes and assembles a sample list per track.

use std::collections::{HashMap, HashSet};
use std::path::Path;

pub mod webm;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum MediaError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid mp4: {0}")]
    Invalid(String),
}

/// One media sample as stored in the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sample {
    /// Absolute byte offset of the sample payload in the source file.
    pub offset: u64,
    pub size: u32,
    /// Duration in track timescale units.
    pub duration: u32,
    /// Composition time offset (ctts / trun), signed.
    pub cts_offset: i32,
    pub is_sync: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handler {
    Video,
    Audio,
    Other,
}

#[derive(Debug, Clone)]
pub struct ParsedTrack {
    pub track_id: u32,
    pub handler: Handler,
    pub timescale: u32,
    pub width: u16,
    pub height: u16,
    /// Full `stsd` box bytes exactly as stored (codec config preserved verbatim).
    pub stsd: Vec<u8>,
    pub samples: Vec<Sample>,
}

impl ParsedTrack {
    /// Sum of sample durations in track timescale units.
    pub fn duration(&self) -> u64 {
        self.samples.iter().map(|s| s.duration as u64).sum()
    }
}

/// Parse a regular or fragmented MP4 file from disk.
pub fn parse_mp4(path: &Path) -> Result<Vec<ParsedTrack>, MediaError> {
    let data = std::fs::read(path)?;
    parse_mp4_bytes(&data)
}

#[derive(Debug, Clone, Copy)]
struct BoxRef {
    kind: [u8; 4],
    start: usize,
    payload: usize,
    end: usize,
}

fn be16(d: &[u8], o: usize) -> Option<u16> {
    d.get(o..o + 2).map(|s| u16::from_be_bytes([s[0], s[1]]))
}
fn be32(d: &[u8], o: usize) -> Option<u32> {
    d.get(o..o + 4).map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}
fn be64(d: &[u8], o: usize) -> Option<u64> {
    let s = d.get(o..o + 8)?;
    Some(u64::from_be_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
}

fn invalid(msg: impl Into<String>) -> MediaError {
    MediaError::Invalid(msg.into())
}

fn need32(d: &[u8], o: usize, what: &str) -> Result<u32, MediaError> {
    be32(d, o).ok_or_else(|| invalid(format!("truncated {what} at {o}")))
}
fn need64(d: &[u8], o: usize, what: &str) -> Result<u64, MediaError> {
    be64(d, o).ok_or_else(|| invalid(format!("truncated {what} at {o}")))
}

fn walk(data: &[u8], start: usize, end: usize) -> Vec<BoxRef> {
    let mut out = Vec::new();
    let mut p = start;
    while p + 8 <= end {
        let Some(size32) = be32(data, p) else { break };
        let kind = [data[p + 4], data[p + 5], data[p + 6], data[p + 7]];
        let (hdr, size) = if size32 == 1 {
            match be64(data, p + 8) {
                Some(s) => (16usize, s),
                None => break,
            }
        } else if size32 == 0 {
            (8usize, (end - p) as u64)
        } else {
            (8usize, size32 as u64)
        };
        if size < hdr as u64 {
            break;
        }
        let box_end = (p as u64).checked_add(size);
        let Some(box_end) = box_end else { break };
        if box_end > end as u64 {
            break;
        }
        let end = box_end as usize;
        out.push(BoxRef { kind, start: p, payload: p + hdr, end });
        p = end;
    }
    out
}

fn child<'a>(boxes: &'a [BoxRef], kind: &[u8; 4]) -> Option<&'a BoxRef> {
    boxes.iter().find(|b| &b.kind == kind)
}

fn box_flags(d: &[u8], b: &BoxRef) -> Result<u32, MediaError> {
    let p = b.payload;
    let a = *d.get(p + 1).ok_or_else(|| invalid("truncated flags"))? as u32;
    let bb = *d.get(p + 2).ok_or_else(|| invalid("truncated flags"))? as u32;
    let c = *d.get(p + 3).ok_or_else(|| invalid("truncated flags"))? as u32;
    Ok((a << 16) | (bb << 8) | c)
}

struct Trex {
    duration: u32,
    size: u32,
    flags: u32,
}

struct TrackBuilder {
    track_id: u32,
    handler: Handler,
    timescale: u32,
    width: u16,
    height: u16,
    stsd: Vec<u8>,
    samples: Vec<Sample>,
}

fn parse_stts(data: &[u8], b: &BoxRef) -> Result<Vec<(u32, u32)>, MediaError> {
    let body = b.payload + 4;
    let n = need32(data, body, "stts count")? as usize;
    let mut out = Vec::with_capacity(n.min(1 << 20));
    for i in 0..n {
        let o = body + 4 + i * 8;
        let c = need32(data, o, "stts entry")?;
        let d = need32(data, o + 4, "stts entry")?;
        out.push((c, d));
    }
    Ok(out)
}

fn parse_stsc(data: &[u8], b: &BoxRef) -> Result<Vec<(u32, u32, u32)>, MediaError> {
    let body = b.payload + 4;
    let n = need32(data, body, "stsc count")? as usize;
    let mut out = Vec::with_capacity(n.min(1 << 20));
    for i in 0..n {
        let o = body + 4 + i * 12;
        out.push((
            need32(data, o, "stsc entry")?,
            need32(data, o + 4, "stsc entry")?,
            need32(data, o + 8, "stsc entry")?,
        ));
    }
    Ok(out)
}

fn parse_offsets(data: &[u8], b: &BoxRef, wide: bool) -> Result<Vec<u64>, MediaError> {
    let body = b.payload + 4;
    let n = need32(data, body, "chunk offset count")? as usize;
    let mut out = Vec::with_capacity(n.min(1 << 20));
    for i in 0..n {
        let o = body + 4 + i * if wide { 8 } else { 4 };
        let v = if wide {
            need64(data, o, "co64 entry")?
        } else {
            need32(data, o, "stco entry")? as u64
        };
        out.push(v);
    }
    Ok(out)
}

fn parse_regular_samples(data: &[u8], sb: &[BoxRef]) -> Result<Vec<Sample>, MediaError> {
    let Some(stsz) = child(sb, b"stsz") else { return Ok(Vec::new()) };
    let body = stsz.payload + 4;
    let sample_size = need32(data, body, "stsz sample_size")?;
    let sample_count = need32(data, body + 4, "stsz sample_count")? as usize;
    if sample_count == 0 {
        return Ok(Vec::new());
    }
    let sizes: Vec<u32> = if sample_size > 0 {
        vec![sample_size; sample_count]
    } else {
        let mut v = Vec::with_capacity(sample_count.min(1 << 22));
        for i in 0..sample_count {
            v.push(need32(data, body + 8 + i * 4, "stsz entry")?);
        }
        v
    };

    let chunk_offsets = if let Some(c) = child(sb, b"stco") {
        parse_offsets(data, c, false)?
    } else if let Some(c) = child(sb, b"co64") {
        parse_offsets(data, c, true)?
    } else {
        return Ok(Vec::new());
    };
    let Some(stsc) = child(sb, b"stsc") else { return Ok(Vec::new()) };
    let stsc_entries = parse_stsc(data, stsc)?;
    let Some(stts) = child(sb, b"stts") else { return Ok(Vec::new()) };
    let stts_entries = parse_stts(data, stts)?;

    let mut durations = Vec::with_capacity(sample_count);
    for (count, delta) in &stts_entries {
        let take = (*count as usize).min(sample_count.saturating_sub(durations.len()));
        for _ in 0..take {
            durations.push(*delta);
        }
        if durations.len() >= sample_count {
            break;
        }
    }
    let last_dur = durations.last().copied().unwrap_or(0);
    durations.resize(sample_count, last_dur);

    let mut cts = vec![0i32; sample_count];
    if let Some(c) = child(sb, b"ctts") {
        let ver = data[c.payload];
        let body = c.payload + 4;
        let n = need32(data, body, "ctts count")? as usize;
        let mut idx = 0usize;
        for i in 0..n {
            let o = body + 4 + i * 8;
            let cnt = need32(data, o, "ctts entry")? as usize;
            let off = need32(data, o + 4, "ctts entry")?;
            let val = if ver == 1 { off as i32 } else { off as i32 };
            for _ in 0..cnt {
                if idx < sample_count {
                    cts[idx] = val;
                    idx += 1;
                }
            }
        }
    }

    let sync_set: Option<HashSet<u32>> = child(sb, b"stss").map(|c| {
        let body = c.payload + 4;
        let n = need32(data, body, "stss count").unwrap_or(0) as usize;
        let mut set = HashSet::with_capacity(n);
        for i in 0..n {
            if let Some(v) = be32(data, body + 4 + i * 4) {
                set.insert(v);
            }
        }
        set
    });

    if stsc_entries.is_empty() {
        return Err(invalid("empty stsc"));
    }

    let mut samples = Vec::with_capacity(sample_count);
    let mut idx = 0usize;
    for (ci, chunk_off) in chunk_offsets.iter().enumerate() {
        let chunk_num = ci as u32 + 1;
        let mut spc = stsc_entries[0].1;
        for e in &stsc_entries {
            if e.0 <= chunk_num {
                spc = e.1;
            } else {
                break;
            }
        }
        let mut off = *chunk_off;
        for _ in 0..spc {
            if idx >= sample_count {
                break;
            }
            let size = sizes[idx];
            let is_sync = sync_set
                .as_ref()
                .map(|s| s.contains(&(idx as u32 + 1)))
                .unwrap_or(true);
            samples.push(Sample {
                offset: off,
                size,
                duration: durations[idx],
                cts_offset: cts[idx],
                is_sync,
            });
            off += size as u64;
            idx += 1;
        }
        if idx >= sample_count {
            break;
        }
    }
    if samples.len() != sample_count {
        return Err(invalid(format!(
            "chunk map produced {} of {} samples",
            samples.len(),
            sample_count
        )));
    }
    Ok(samples)
}

fn parse_trak(data: &[u8], trak: &BoxRef) -> Result<Option<TrackBuilder>, MediaError> {
    let boxes = walk(data, trak.payload, trak.end);
    let Some(tkhd) = child(&boxes, b"tkhd") else { return Ok(None) };
    let ver = *data.get(tkhd.payload).ok_or_else(|| invalid("tkhd truncated"))?;
    let body = tkhd.payload + 4;
    let track_id = if ver == 1 {
        need32(data, body + 16, "tkhd track_id")?
    } else {
        need32(data, body + 8, "tkhd track_id")?
    };
    let width = (be32(data, tkhd.end.saturating_sub(8)).unwrap_or(0) >> 16) as u16;
    let height = (be32(data, tkhd.end.saturating_sub(4)).unwrap_or(0) >> 16) as u16;

    let Some(mdia) = child(&boxes, b"mdia") else { return Ok(None) };
    let mb = walk(data, mdia.payload, mdia.end);
    let Some(mdhd) = child(&mb, b"mdhd") else { return Ok(None) };
    let mver = *data.get(mdhd.payload).ok_or_else(|| invalid("mdhd truncated"))?;
    let mbody = mdhd.payload + 4;
    let timescale = if mver == 1 {
        need32(data, mbody + 16, "mdhd timescale")?
    } else {
        need32(data, mbody + 8, "mdhd timescale")?
    };
    let Some(hdlr) = child(&mb, b"hdlr") else { return Ok(None) };
    let hbody = hdlr.payload + 4;
    let kind = data
        .get(hbody + 4..hbody + 8)
        .ok_or_else(|| invalid("hdlr truncated"))?;
    let handler = match kind {
        b"vide" => Handler::Video,
        b"soun" => Handler::Audio,
        _ => Handler::Other,
    };

    let Some(minf) = child(&mb, b"minf") else { return Ok(None) };
    let nb = walk(data, minf.payload, minf.end);
    let Some(stbl) = child(&nb, b"stbl") else { return Ok(None) };
    let sb = walk(data, stbl.payload, stbl.end);
    let Some(stsd) = child(&sb, b"stsd") else { return Ok(None) };
    let stsd_bytes = data[stsd.start..stsd.end].to_vec();
    let samples = parse_regular_samples(data, &sb)?;

    Ok(Some(TrackBuilder {
        track_id,
        handler,
        timescale,
        width,
        height,
        stsd: stsd_bytes,
        samples,
    }))
}

fn parse_trex(data: &[u8], b: &BoxRef) -> Result<(u32, Trex), MediaError> {
    let body = b.payload + 4;
    let track_id = need32(data, body, "trex track_id")?;
    // body+4: default_sample_description_index
    let duration = need32(data, body + 8, "trex duration")?;
    let size = need32(data, body + 12, "trex size")?;
    let flags = need32(data, body + 16, "trex flags")?;
    Ok((track_id, Trex { duration, size, flags }))
}

fn parse_fragments(
    data: &[u8],
    top: &[BoxRef],
    tracks: &mut [TrackBuilder],
    trex: &HashMap<u32, Trex>,
) -> Result<(), MediaError> {
    for moof in top.iter().filter(|b| &b.kind == b"moof") {
        let moof_start = moof.start as u64;
        let kids = walk(data, moof.payload, moof.end);
        for traf in kids.iter().filter(|b| &b.kind == b"traf") {
            let tk = walk(data, traf.payload, traf.end);
            let Some(tfhd) = child(&tk, b"tfhd") else { continue };
            let flags = box_flags(data, tfhd)?;
            let mut o = tfhd.payload + 4;
            let track_id = need32(data, o, "tfhd track_id")?;
            o += 4;
            let mut base_data_offset: Option<u64> = None;
            let mut def_dur: Option<u32> = None;
            let mut def_size: Option<u32> = None;
            let mut def_flags: Option<u32> = None;
            if flags & 0x000001 != 0 {
                base_data_offset = Some(need64(data, o, "tfhd base_data_offset")?);
                o += 8;
            }
            if flags & 0x000002 != 0 {
                o += 4;
            }
            if flags & 0x000008 != 0 {
                def_dur = Some(need32(data, o, "tfhd default duration")?);
                o += 4;
            }
            if flags & 0x000010 != 0 {
                def_size = Some(need32(data, o, "tfhd default size")?);
                o += 4;
            }
            if flags & 0x000020 != 0 {
                def_flags = Some(need32(data, o, "tfhd default flags")?);
            }
            let tr = trex.get(&track_id);
            let dur = def_dur.unwrap_or_else(|| tr.map(|t| t.duration).unwrap_or(0));
            let size_def = def_size.unwrap_or_else(|| tr.map(|t| t.size).unwrap_or(0));
            let sflags_def = def_flags.unwrap_or_else(|| tr.map(|t| t.flags).unwrap_or(0));
            let base = base_data_offset.unwrap_or(moof_start);
            let Some(tr_idx) = tracks.iter().position(|t| t.track_id == track_id) else {
                continue;
            };
            let mut cursor: Option<u64> = None;

            for trun in tk.iter().filter(|b| &b.kind == b"trun") {
                let tflags = box_flags(data, trun)?;
                let mut o = trun.payload + 4;
                let sample_count = need32(data, o, "trun sample_count")?;
                o += 4;
                let mut data_offset: Option<i32> = None;
                let mut first_flags: Option<u32> = None;
                if tflags & 0x000001 != 0 {
                    data_offset = Some(need32(data, o, "trun data_offset")? as i32);
                    o += 4;
                }
                if tflags & 0x000004 != 0 {
                    first_flags = Some(need32(data, o, "trun first_sample_flags")?);
                    o += 4;
                }
                let mut pos: u64 = if let Some(d) = data_offset {
                    (base as i64 + d as i64) as u64
                } else {
                    cursor.unwrap_or(base)
                };
                for si in 0..sample_count {
                    let d = if tflags & 0x100 != 0 {
                        let v = need32(data, o, "trun duration")?;
                        o += 4;
                        v
                    } else {
                        dur
                    };
                    let s = if tflags & 0x200 != 0 {
                        let v = need32(data, o, "trun size")?;
                        o += 4;
                        v
                    } else {
                        size_def
                    };
                    let f = if tflags & 0x400 != 0 {
                        let v = need32(data, o, "trun flags")?;
                        o += 4;
                        v
                    } else if si == 0 {
                        first_flags.unwrap_or(sflags_def)
                    } else {
                        sflags_def
                    };
                    let c = if tflags & 0x800 != 0 {
                        let v = need32(data, o, "trun cts")?;
                        o += 4;
                        v as i32
                    } else {
                        0
                    };
                    tracks[tr_idx].samples.push(Sample {
                        offset: pos,
                        size: s,
                        duration: d,
                        cts_offset: c,
                        is_sync: (f & 0x0001_0000) == 0,
                    });
                    pos += s as u64;
                }
                cursor = Some(pos);
            }
        }
    }
    Ok(())
}

/// Parse MP4 bytes (regular or fragmented) into per-track sample lists.
pub fn parse_mp4_bytes(data: &[u8]) -> Result<Vec<ParsedTrack>, MediaError> {
    let top = walk(data, 0, data.len());
    let Some(moov) = child(&top, b"moov") else {
        return Err(invalid("no moov box"));
    };
    let mb = walk(data, moov.payload, moov.end);

    let mut trex: HashMap<u32, Trex> = HashMap::new();
    if let Some(mvex) = child(&mb, b"mvex") {
        for b in walk(data, mvex.payload, mvex.end) {
            if &b.kind == b"trex" {
                let (id, t) = parse_trex(data, &b)?;
                trex.insert(id, t);
            }
        }
    }

    let mut tracks: Vec<TrackBuilder> = Vec::new();
    for b in &mb {
        if &b.kind == b"trak" {
            if let Some(t) = parse_trak(data, b)? {
                tracks.push(t);
            }
        }
    }
    if tracks.is_empty() {
        return Err(invalid("no tracks in moov"));
    }

    if top.iter().any(|b| &b.kind == b"moof") {
        parse_fragments(data, &top, &mut tracks, &trex)?;
    }

    // Validate sample ranges against file length.
    let file_len = data.len() as u64;
    for t in &tracks {
        for s in &t.samples {
            let end = s.offset.saturating_add(s.size as u64);
            if end > file_len {
                return Err(invalid(format!(
                    "track {} sample at {}..{} exceeds file size {}",
                    t.track_id, s.offset, end, file_len
                )));
            }
        }
    }

    Ok(tracks
        .into_iter()
        .map(|t| ParsedTrack {
            track_id: t.track_id,
            handler: t.handler,
            timescale: t.timescale,
            width: t.width,
            height: t.height,
            stsd: t.stsd,
            samples: t.samples,
        })
        .collect())
}

#[allow(dead_code)]
fn unused_helpers(d: &[u8], o: usize) -> Option<u16> {
    be16(d, o)
}
