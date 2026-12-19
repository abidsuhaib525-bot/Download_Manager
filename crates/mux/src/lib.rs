//! Own MP4 muxer: remuxes parsed video/audio tracks into one regular, playable MP4.
//! No ffmpeg, no transcoding: samples are copied verbatim, codec config (`stsd`) preserved.

use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub mod ts;
pub mod webm;

use mydlm_media::{Handler, ParsedTrack};

pub use ts::mux_ts;
pub use webm::mux_webm;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum MuxError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("media: {0}")]
    Media(#[from] mydlm_media::MediaError),
    #[error("invalid: {0}")]
    Invalid(String),
}

/// One source track: samples live inside `path`, at offsets recorded in `track`.
pub struct MuxInput {
    pub path: PathBuf,
    pub track: ParsedTrack,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MuxSummary {
    pub bytes_written: u64,
    pub tracks: usize,
    pub samples: usize,
}

const MOVIE_TIMESCALE: u32 = 1000;
const MATRIX: [u32; 9] = [
    0x0001_0000, 0, 0,
    0, 0x0001_0000, 0,
    0, 0, 0x4000_0000,
];

fn bx(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let size = 8u32 + payload.len() as u32;
    let mut v = Vec::with_capacity(size as usize);
    v.extend_from_slice(&size.to_be_bytes());
    v.extend_from_slice(kind);
    v.extend_from_slice(payload);
    v
}

fn full(kind: &[u8; 4], version: u8, flags: u32, body: &[u8]) -> Vec<u8> {
    let mut payload = Vec::with_capacity(4 + body.len());
    payload.push(version);
    payload.push((flags >> 16) as u8);
    payload.push((flags >> 8) as u8);
    payload.push(flags as u8);
    payload.extend_from_slice(body);
    bx(kind, &payload)
}

fn concat(parts: &[Vec<u8>]) -> Vec<u8> {
    let total: usize = parts.iter().map(|p| p.len()).sum();
    let mut out = Vec::with_capacity(total);
    for p in parts {
        out.extend_from_slice(p);
    }
    out
}

fn ftyp() -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(b"isom");
    p.extend_from_slice(&512u32.to_be_bytes());
    for brand in [b"isom", b"iso2", b"avc1", b"mp41"] {
        p.extend_from_slice(brand);
    }
    bx(b"ftyp", &p)
}

fn mvhd(duration: u64, next_track_id: u32) -> Vec<u8> {
    let mut body = Vec::new();
    let ver = if duration <= u32::MAX as u64 {
        body.extend_from_slice(&0u32.to_be_bytes());
        body.extend_from_slice(&0u32.to_be_bytes());
        body.extend_from_slice(&MOVIE_TIMESCALE.to_be_bytes());
        body.extend_from_slice(&(duration as u32).to_be_bytes());
        0u8
    } else {
        body.extend_from_slice(&0u64.to_be_bytes());
        body.extend_from_slice(&0u64.to_be_bytes());
        body.extend_from_slice(&MOVIE_TIMESCALE.to_be_bytes());
        body.extend_from_slice(&duration.to_be_bytes());
        1u8
    };
    body.extend_from_slice(&0x0001_0000u32.to_be_bytes()); // rate 1.0
    body.extend_from_slice(&0x0100u16.to_be_bytes()); // volume 1.0
    body.extend_from_slice(&[0u8; 10]);
    for m in MATRIX {
        body.extend_from_slice(&m.to_be_bytes());
    }
    body.extend_from_slice(&[0u8; 24]);
    body.extend_from_slice(&next_track_id.to_be_bytes());
    full(b"mvhd", ver, 0, &body)
}

fn tkhd(track_id: u32, movie_duration: u64, width: u16, height: u16, is_audio: bool) -> Vec<u8> {
    let mut body = Vec::new();
    let ver = if movie_duration <= u32::MAX as u64 {
        body.extend_from_slice(&0u32.to_be_bytes());
        body.extend_from_slice(&0u32.to_be_bytes());
        body.extend_from_slice(&track_id.to_be_bytes());
        body.extend_from_slice(&0u32.to_be_bytes());
        body.extend_from_slice(&(movie_duration as u32).to_be_bytes());
        0u8
    } else {
        body.extend_from_slice(&0u64.to_be_bytes());
        body.extend_from_slice(&0u64.to_be_bytes());
        body.extend_from_slice(&track_id.to_be_bytes());
        body.extend_from_slice(&0u32.to_be_bytes());
        body.extend_from_slice(&movie_duration.to_be_bytes());
        1u8
    };
    body.extend_from_slice(&[0u8; 8]); // reserved
    body.extend_from_slice(&0i16.to_be_bytes()); // layer
    body.extend_from_slice(&(if is_audio { 1i16 } else { 0i16 }).to_be_bytes()); // alternate group
    body.extend_from_slice(&(if is_audio { 0x0100u16 } else { 0u16 }).to_be_bytes()); // volume
    body.extend_from_slice(&0u16.to_be_bytes()); // reserved
    for m in MATRIX {
        body.extend_from_slice(&m.to_be_bytes());
    }
    body.extend_from_slice(&((width as u32) << 16).to_be_bytes());
    body.extend_from_slice(&((height as u32) << 16).to_be_bytes());
    full(b"tkhd", ver, 0x000007, &body)
}

fn mdhd(timescale: u32, duration: u64) -> Vec<u8> {
    let mut body = Vec::new();
    let ver = if duration <= u32::MAX as u64 {
        body.extend_from_slice(&0u32.to_be_bytes());
        body.extend_from_slice(&0u32.to_be_bytes());
        body.extend_from_slice(&timescale.to_be_bytes());
        body.extend_from_slice(&(duration as u32).to_be_bytes());
        0u8
    } else {
        body.extend_from_slice(&0u64.to_be_bytes());
        body.extend_from_slice(&0u64.to_be_bytes());
        body.extend_from_slice(&timescale.to_be_bytes());
        body.extend_from_slice(&duration.to_be_bytes());
        1u8
    };
    body.extend_from_slice(&0x55C4u16.to_be_bytes()); // language: und
    body.extend_from_slice(&0u16.to_be_bytes()); // pre_defined
    full(b"mdhd", ver, 0, &body)
}

fn hdlr(kind: &[u8; 4]) -> Vec<u8> {
    let name: &[u8] = match kind {
        b"vide" => b"VideoHandler\0",
        b"soun" => b"SoundHandler\0",
        _ => b"MediaHandler\0",
    };
    let mut body = Vec::new();
    body.extend_from_slice(&0u32.to_be_bytes()); // pre_defined
    body.extend_from_slice(kind);
    body.extend_from_slice(&[0u8; 12]); // reserved
    body.extend_from_slice(name);
    full(b"hdlr", 0, 0, &body)
}

fn dinf() -> Vec<u8> {
    let url = full(b"url ", 0, 1, &[]); // self-contained flag
    let mut dref_body = Vec::new();
    dref_body.extend_from_slice(&1u32.to_be_bytes());
    dref_body.extend_from_slice(&url);
    bx(b"dinf", &full(b"dref", 0, 0, &dref_body))
}

fn stts(samples: &[mydlm_media::Sample]) -> Vec<u8> {
    let mut entries: Vec<(u32, u32)> = Vec::new();
    for s in samples {
        match entries.last_mut() {
            Some((c, d)) if *d == s.duration => *c += 1,
            _ => entries.push((1, s.duration)),
        }
    }
    let mut body = Vec::new();
    body.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    for (c, d) in &entries {
        body.extend_from_slice(&c.to_be_bytes());
        body.extend_from_slice(&d.to_be_bytes());
    }
    full(b"stts", 0, 0, &body)
}

fn stsc(sample_count: u32) -> Vec<u8> {
    let mut body = Vec::new();
    if sample_count > 0 {
        body.extend_from_slice(&1u32.to_be_bytes());
        body.extend_from_slice(&1u32.to_be_bytes()); // first_chunk
        body.extend_from_slice(&sample_count.to_be_bytes()); // samples_per_chunk
        body.extend_from_slice(&1u32.to_be_bytes()); // sample_description_index
    } else {
        body.extend_from_slice(&0u32.to_be_bytes());
    }
    full(b"stsc", 0, 0, &body)
}

fn stsz(samples: &[mydlm_media::Sample]) -> Vec<u8> {
    let first = samples.first().map(|s| s.size).unwrap_or(0);
    let all_same = first > 0 && samples.iter().all(|s| s.size == first);
    let mut body = Vec::new();
    if all_same {
        body.extend_from_slice(&first.to_be_bytes());
    } else {
        body.extend_from_slice(&0u32.to_be_bytes());
    }
    body.extend_from_slice(&(samples.len() as u32).to_be_bytes());
    if !all_same {
        for s in samples {
            body.extend_from_slice(&s.size.to_be_bytes());
        }
    }
    full(b"stsz", 0, 0, &body)
}

fn chunk_offset(offset: u64) -> Vec<u8> {
    if offset <= u32::MAX as u64 {
        let mut body = Vec::new();
        body.extend_from_slice(&1u32.to_be_bytes());
        body.extend_from_slice(&(offset as u32).to_be_bytes());
        full(b"stco", 0, 0, &body)
    } else {
        let mut body = Vec::new();
        body.extend_from_slice(&1u32.to_be_bytes());
        body.extend_from_slice(&offset.to_be_bytes());
        full(b"co64", 0, 0, &body)
    }
}

fn stss(samples: &[mydlm_media::Sample]) -> Option<Vec<u8>> {
    let sync: Vec<u32> = samples
        .iter()
        .enumerate()
        .filter(|(_, s)| s.is_sync)
        .map(|(i, _)| i as u32 + 1)
        .collect();
    if samples.is_empty() || sync.len() == samples.len() {
        return None;
    }
    let mut body = Vec::new();
    body.extend_from_slice(&(sync.len() as u32).to_be_bytes());
    for n in sync {
        body.extend_from_slice(&n.to_be_bytes());
    }
    Some(full(b"stss", 0, 0, &body))
}

fn ctts(samples: &[mydlm_media::Sample]) -> Option<Vec<u8>> {
    if samples.iter().all(|s| s.cts_offset == 0) {
        return None;
    }
    let mut entries: Vec<(u32, i32)> = Vec::new();
    for s in samples {
        match entries.last_mut() {
            Some((c, v)) if *v == s.cts_offset => *c += 1,
            _ => entries.push((1, s.cts_offset)),
        }
    }
    let all_non_neg = entries.iter().all(|(_, v)| *v >= 0);
    let ver = if all_non_neg { 0u8 } else { 1u8 };
    let mut body = Vec::new();
    body.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    for (c, v) in entries {
        body.extend_from_slice(&c.to_be_bytes());
        if ver == 0 {
            body.extend_from_slice(&(v as u32).to_be_bytes());
        } else {
            body.extend_from_slice(&v.to_be_bytes());
        }
    }
    Some(full(b"ctts", ver, 0, &body))
}

fn stbl(track: &ParsedTrack, chunk_off: u64) -> Result<Vec<u8>, MuxError> {
    if track.stsd.len() < 8 || &track.stsd[4..8] != b"stsd" {
        return Err(MuxError::Invalid("track has no valid stsd box".into()));
    }
    let samples = &track.samples;
    let mut parts: Vec<Vec<u8>> = Vec::new();
    parts.push(track.stsd.clone());
    parts.push(stts(samples));
    parts.push(stsc(samples.len() as u32));
    parts.push(stsz(samples));
    parts.push(chunk_offset(chunk_off));
    if let Some(v) = stss(samples) {
        parts.push(v);
    }
    if let Some(v) = ctts(samples) {
        parts.push(v);
    }
    Ok(bx(b"stbl", &concat(&parts)))
}

fn minf(track: &ParsedTrack, chunk_off: u64) -> Result<Vec<u8>, MuxError> {
    let media_header = match track.handler {
        Handler::Video => full(b"vmhd", 0, 1, &[0u8; 8]),
        _ => full(b"smhd", 0, 0, &[0u8; 4]),
    };
    let stbl_box = stbl(track, chunk_off)?;
    Ok(bx(b"minf", &concat(&[media_header, dinf(), stbl_box])))
}

fn trak(
    track: &ParsedTrack,
    track_id: u32,
    movie_duration: u64,
    chunk_off: u64,
) -> Result<Vec<u8>, MuxError> {
    if track.timescale == 0 {
        return Err(MuxError::Invalid("track timescale is zero".into()));
    }
    let is_audio = matches!(track.handler, Handler::Audio);
    let kind: &[u8; 4] = match track.handler {
        Handler::Video => b"vide",
        Handler::Audio => b"soun",
        Handler::Other => b"meta",
    };
    let tkhd_box = tkhd(
        track_id,
        movie_duration,
        track.width,
        track.height,
        is_audio,
    );
    let mdhd_box = mdhd(track.timescale, track.duration());
    let hdlr_box = hdlr(kind);
    let minf_box = minf(track, chunk_off)?;
    let mdia = bx(b"mdia", &concat(&[mdhd_box, hdlr_box, minf_box]));
    Ok(bx(b"trak", &concat(&[tkhd_box, mdia])))
}

fn movie_duration_1000(track: &ParsedTrack) -> u64 {
    if track.timescale == 0 {
        return 0;
    }
    let d = track.duration();
    let num = d.saturating_mul(MOVIE_TIMESCALE as u64);
    let ts = track.timescale as u64;
    num.div_ceil(ts)
}

/// Remux the given tracks into one regular MP4 at `out_path`.
pub fn mux_mp4(inputs: &[MuxInput], out_path: &Path) -> Result<MuxSummary, MuxError> {
    if inputs.is_empty() {
        return Err(MuxError::Invalid("no input tracks".into()));
    }

    // Payload layout: [ftyp][mdat header][track0 samples][track1 samples]...[moov]
    let ftyp_box = ftyp();
    let payload_total: u64 = inputs
        .iter()
        .flat_map(|i| i.track.samples.iter())
        .map(|s| s.size as u64)
        .sum();
    let mdat_header_len: u64 = if payload_total + 8 > u32::MAX as u64 { 16 } else { 8 };
    let mdat_start = ftyp_box.len() as u64;
    let mdat_data_start = mdat_start + mdat_header_len;

    let mut track_offsets = Vec::with_capacity(inputs.len());
    let mut cursor = mdat_data_start;
    for inp in inputs {
        track_offsets.push(cursor);
        let len: u64 = inp.track.samples.iter().map(|s| s.size as u64).sum();
        cursor += len;
    }

    let mut max_movie_dur = 0u64;
    let mut track_durs = Vec::with_capacity(inputs.len());
    for inp in inputs {
        let d = movie_duration_1000(&inp.track);
        track_durs.push(d);
        if d > max_movie_dur {
            max_movie_dur = d;
        }
    }

    let mut traks = Vec::with_capacity(inputs.len());
    for (i, inp) in inputs.iter().enumerate() {
        traks.push(trak(&inp.track, i as u32 + 1, track_durs[i], track_offsets[i])?);
    }
    let mvhd_box = mvhd(max_movie_dur, inputs.len() as u32 + 1);
    let mut moov_parts = Vec::with_capacity(traks.len() + 1);
    moov_parts.push(mvhd_box);
    moov_parts.extend(traks);
    let moov = bx(b"moov", &concat(&moov_parts));

    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let out_file = File::create(out_path)?;
    let mut w = BufWriter::with_capacity(1024 * 1024, out_file);
    let mut written: u64 = 0;

    w.write_all(&ftyp_box)?;
    written += ftyp_box.len() as u64;

    // mdat header
    if mdat_header_len == 16 {
        w.write_all(&1u32.to_be_bytes())?;
        w.write_all(b"mdat")?;
        w.write_all(&(16u64 + payload_total).to_be_bytes())?;
    } else {
        w.write_all(&((8u64 + payload_total) as u32).to_be_bytes())?;
        w.write_all(b"mdat")?;
    }
    written += mdat_header_len;

    let mut buf: Vec<u8> = Vec::new();
    let mut copied: u64 = 0;
    for inp in inputs {
        let mut f = File::open(&inp.path)?;
        let mut pos: Option<u64> = None;
        for s in &inp.track.samples {
            if pos != Some(s.offset) {
                f.seek(SeekFrom::Start(s.offset))?;
            }
            let size = s.size as usize;
            if size > 0 {
                buf.resize(size, 0);
                f.read_exact(&mut buf[..size])?;
                w.write_all(&buf[..size])?;
                copied += size as u64;
            }
            pos = Some(s.offset + s.size as u64);
        }
    }
    if copied != payload_total {
        return Err(MuxError::Invalid(format!(
            "copied {copied} payload bytes, expected {payload_total}"
        )));
    }
    written += copied;

    w.write_all(&moov)?;
    written += moov.len() as u64;
    w.flush()?;

    Ok(MuxSummary {
        bytes_written: written,
        tracks: inputs.len(),
        samples: inputs.iter().map(|i| i.track.samples.len()).sum(),
    })
}
