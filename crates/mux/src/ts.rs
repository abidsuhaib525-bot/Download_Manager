//! Own MPEG-TS muxer: H.264 (avc1) + AAC (mp4a) from parsed MP4 tracks -> .ts
//! with PAT/PMT, PES PTS/DTS, ADTS audio frames and Annex-B video NALs.

use std::io::{BufWriter, Write};
use std::path::Path;

use mydlm_media::Handler;

use crate::{MuxError, MuxInput, MuxSummary};

const TS_PACKET: usize = 188;
const PID_PAT: u16 = 0x0000;
const PID_PMT: u16 = 0x1000;
const PID_VIDEO: u16 = 0x0100;
const PID_AUDIO: u16 = 0x0101;
const TS_PMT_PID: u16 = 0x1000;
const TS_VIDEO_STREAM_TYPE: u8 = 0x1B; // H.264
const TS_AUDIO_STREAM_TYPE: u8 = 0x0F; // ADTS AAC

fn crc32_mpeg(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc ^= (b as u32) << 24;
        for _ in 0..8 {
            if crc & 0x8000_0000 != 0 {
                crc = (crc << 1) ^ 0x04C1_1DB7;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

fn write_ts(out: &mut Vec<u8>, pid: u16, cc: &mut u16, pusi: bool, payload: &[u8], pcr: Option<u64>) {
    let mut start = 0usize;
    let mut first = true;
    loop {
        let remaining = payload.len() - start;
        let need_pcr = first && pcr.is_some();
        let cap = 184 - if need_pcr { 8 } else { 0 };
        let take = remaining.min(cap);
        let af_len = 183usize.saturating_sub(take);
        let has_af = need_pcr || af_len > 0;
        let mut pkt = [0xFFu8; TS_PACKET];
        pkt[0] = 0x47;
        pkt[1] = (if pusi && first { 0x40 } else { 0x00 }) | (((pid >> 8) as u8) & 0x1F);
        pkt[2] = (pid & 0xFF) as u8;
        let cc_val = (*cc & 0x0F) as u8;
        *cc = (*cc + 1) & 0x0F;
        pkt[3] = (if has_af { 0x30u8 } else { 0x10u8 }) | cc_val;

        let mut p = 4usize;
        if has_af {
            pkt[4] = af_len as u8;
            pkt[5] = if need_pcr { 0x10 } else { 0x00 };
            let mut q = 6usize;
            if need_pcr {
                let pcr_val = (pcr.unwrap_or(0) << 1) & 0x1_FFFF_FFFF;
                for i in 0..6 {
                    pkt[q + i] = (pcr_val >> (8 * (5 - i))) as u8;
                }
                q += 6;
            }
            while q < 5 + af_len {
                pkt[q] = 0xFF;
                q += 1;
            }
            p = 5 + af_len;
        }
        if take > 0 {
            pkt[p..p + take].copy_from_slice(&payload[start..start + take]);
            start += take;
        }
        out.extend_from_slice(&pkt);
        first = false;
        if start >= payload.len() {
            break;
        }
    }
}

fn build_pat(cc: &mut u16) -> Vec<u8> {
    let mut section = Vec::new();
    section.extend_from_slice(&[0x00]); // table_id
    section.extend_from_slice(&[0xB0, 0x0D]); // section_syntax=1, len=13
    section.extend_from_slice(&[0x00, 0x01]); // transport_stream_id 1
    section.extend_from_slice(&[0xC1]); // version 0 current
    section.extend_from_slice(&[0x00, 0x00]); // section num, last
    section.extend_from_slice(&[0x00, 0x01]); // program 1
    section.extend_from_slice(&[0xE0 | ((TS_PMT_PID >> 8) as u8 & 0x1F), (TS_PMT_PID & 0xFF) as u8]);
    let crc = crc32_mpeg(&section);
    section.extend_from_slice(&crc.to_be_bytes());
    let mut payload = vec![0x00]; // pointer field
    payload.extend_from_slice(&section);
    let mut out = Vec::new();
    write_ts(&mut out, PID_PAT, cc, true, &payload, None);
    out
}

fn build_pmt(cc: &mut u16, has_video: bool, has_audio: bool) -> Vec<u8> {
    let mut streams = Vec::new();
    if has_video {
        streams.extend_from_slice(&[TS_VIDEO_STREAM_TYPE, 0xE0 | ((PID_VIDEO >> 8) as u8 & 0x1F), (PID_VIDEO & 0xFF) as u8, 0xF0, 0x00]);
    }
    if has_audio {
        streams.extend_from_slice(&[TS_AUDIO_STREAM_TYPE, 0xE0 | ((PID_AUDIO >> 8) as u8 & 0x1F), (PID_AUDIO & 0xFF) as u8, 0xF0, 0x00]);
    }
    let section_len = 9 + streams.len() + 4; // from after section_length: program_number.. + crc
    let mut section = Vec::new();
    section.push(0x02); // table_id
    section.push(0xB0 | ((section_len >> 8) as u8 & 0x0F));
    section.push((section_len & 0xFF) as u8);
    section.extend_from_slice(&[0x00, 0x01]); // program number 1
    section.push(0xC1);
    section.extend_from_slice(&[0x00, 0x00]);
    section.push(0xE0 | ((PID_VIDEO >> 8) as u8 & 0x1F)); // PCR PID = video
    section.push((PID_VIDEO & 0xFF) as u8);
    section.extend_from_slice(&[0xF0, 0x00]); // program_info_length 0
    section.extend_from_slice(&streams);
    let crc = crc32_mpeg(&section);
    section.extend_from_slice(&crc.to_be_bytes());
    let mut payload = vec![0x00];
    payload.extend_from_slice(&section);
    let mut out = Vec::new();
    write_ts(&mut out, PID_PMT, cc, true, &payload, None);
    out
}

fn encode_pts_dts(ts: u64, marker: u8) -> [u8; 5] {
    let b0 = (marker << 4) | (((ts >> 30) as u8 & 0x07) << 1) | 1;
    let b1 = (ts >> 22) as u8;
    let b2 = (((ts >> 15) as u8 & 0x7F) << 1) | 1;
    let b3 = (ts >> 7) as u8;
    let b4 = ((ts as u8 & 0x7F) << 1) | 1;
    [b0, b1, b2, b3, b4]
}

#[allow(clippy::too_many_arguments)]
fn build_pes(stream_id: u8, pts: u64, dts: Option<u64>, payload: &[u8], pes_len_known: bool) -> Vec<u8> {
    let mut header_data = Vec::new();
    let flags2 = if dts.is_some() { 0xC0 } else { 0x80 };
    let hdr_len = if dts.is_some() { 10 } else { 5 };
    header_data.push(0x80); // '10' + scrambling 00 + priority 0
    header_data.push(flags2);
    header_data.push(hdr_len as u8);
    header_data.extend_from_slice(&encode_pts_dts(pts, if dts.is_some() { 0x03 } else { 0x02 }));
    if let Some(d) = dts {
        header_data.extend_from_slice(&encode_pts_dts(d, 0x01));
    }

    let body_len = header_data.len() + payload.len();
    let pes_len: u16 = if pes_len_known && body_len <= 0xFFFF {
        body_len as u16
    } else {
        0
    };
    let mut out = Vec::with_capacity(6 + body_len);
    out.extend_from_slice(&[0x00, 0x00, 0x01, stream_id]);
    out.extend_from_slice(&pes_len.to_be_bytes());
    out.extend_from_slice(&header_data);
    out.extend_from_slice(payload);
    out
}

/// H.264 avcC -> (nal_length_size, parameter sets with start codes)
fn parse_avcc(stsd: &[u8]) -> Result<(usize, Vec<u8>), MuxError> {
    let entry_start = 8 + 8; // box header + fullbox header of stsd
    if stsd.len() < entry_start {
        return Err(MuxError::Invalid("stsd too short".into()));
    }
    if stsd.len() < entry_start + 4 {
        return Err(MuxError::Invalid("stsd too short".into()));
    }
    let entry_size = u32::from_be_bytes(stsd[entry_start..entry_start + 4].try_into().unwrap()) as usize;
    let entry = &stsd[entry_start..(entry_start + entry_size).min(stsd.len())];
    // sample entry: 8 header + 78 bytes visual sample entry fields
    let mut p = 8 + 78;
    while p + 8 <= entry.len() {
        let sz = u32::from_be_bytes(entry[p..p + 4].try_into().unwrap()) as usize;
        let kind = &entry[p + 4..p + 8];
        if sz < 8 || p + sz > entry.len() {
            break;
        }
        if kind == b"avcC" {
            let body = &entry[p + 8..p + sz];
            if body.len() < 7 {
                return Err(MuxError::Invalid("avcC too short".into()));
            }
            let nal_len = ((body[4] & 0x03) as usize) + 1;
            let mut idx = 5usize;
            let mut param = Vec::new();
            let num_sps = (body[idx] & 0x1F) as usize;
            idx += 1;
            for _ in 0..num_sps {
                if idx + 2 > body.len() {
                    return Err(MuxError::Invalid("avcC sps truncated".into()));
                }
                let len = u16::from_be_bytes(body[idx..idx + 2].try_into().unwrap()) as usize;
                idx += 2;
                if idx + len > body.len() {
                    return Err(MuxError::Invalid("avcC sps truncated".into()));
                }
                param.extend_from_slice(&[0, 0, 0, 1]);
                param.extend_from_slice(&body[idx..idx + len]);
                idx += len;
            }
            if idx >= body.len() {
                return Err(MuxError::Invalid("avcC pps truncated".into()));
            }
            let num_pps = body[idx] as usize;
            idx += 1;
            for _ in 0..num_pps {
                if idx + 2 > body.len() {
                    return Err(MuxError::Invalid("avcC pps truncated".into()));
                }
                let len = u16::from_be_bytes(body[idx..idx + 2].try_into().unwrap()) as usize;
                idx += 2;
                if idx + len > body.len() {
                    return Err(MuxError::Invalid("avcC pps truncated".into()));
                }
                param.extend_from_slice(&[0, 0, 0, 1]);
                param.extend_from_slice(&body[idx..idx + len]);
                idx += len;
            }
            return Ok((nal_len, param));
        }
        p += sz;
    }
    Err(MuxError::Invalid("avcC not found in stsd".into()))
}

/// mp4a AudioSpecificConfig from stsd/esds -> (audio_object_type, sample_rate_index, channel_config)
fn parse_aac_config(stsd: &[u8]) -> Result<(u8, u8, u8), MuxError> {
    let entry_start = 8 + 8;
    if stsd.len() < entry_start {
        return Err(MuxError::Invalid("stsd too short".into()));
    }
    if stsd.len() < entry_start + 4 {
        return Err(MuxError::Invalid("stsd too short".into()));
    }
    let entry_size = u32::from_be_bytes(stsd[entry_start..entry_start + 4].try_into().unwrap()) as usize;
    let entry = &stsd[entry_start..(entry_start + entry_size).min(stsd.len())];
    // audio sample entry: 8 header + 28 bytes fixed fields
    let mut p = 8 + 28;
    while p + 8 <= entry.len() {
        let sz = u32::from_be_bytes(entry[p..p + 4].try_into().unwrap()) as usize;
        let kind = &entry[p + 4..p + 8];
        if sz < 8 || p + sz > entry.len() {
            break;
        }
        if kind == b"esds" {
            let body = &entry[p + 8..p + sz];
            // fullbox 4 bytes then descriptors; find DecoderSpecificInfo tag 0x05
            let mut i = 4usize;
            while i + 2 <= body.len() {
                let tag = body[i];
                i += 1;
                // descriptor length: 7-bit chunks
                let mut len = 0usize;
                let mut consumed = false;
                for _ in 0..4 {
                    if i >= body.len() {
                        break;
                    }
                    let b = body[i];
                    i += 1;
                    len = (len << 7) | (b & 0x7F) as usize;
                    if b & 0x80 == 0 {
                        consumed = true;
                        break;
                    }
                }
                if !consumed {
                    break;
                }
                if tag == 0x05 {
                    if i + 2 > body.len() || i + len > body.len() {
                        return Err(MuxError::Invalid("AudioSpecificConfig truncated".into()));
                    }
                    let asc = &body[i..i + len];
                    let b0 = asc[0];
                    let b1 = asc[1];
                    let mut aot = (b0 >> 3) & 0x1F;
                    let mut sf_idx = ((b0 & 0x07) << 1) | (b1 >> 7);
                    let mut ch = (b1 >> 3) & 0x0F;
                    if aot == 31 && asc.len() >= 3 {
                        aot = 32 + (((b0 & 0x07) as u16) << 3 | (b1 >> 5) as u16 >> 0) as u8 & 0x3F;
                        let _ = aot;
                    }
                    if ch == 0 && asc.len() >= 3 {
                        ch = 2; // default stereo when PCE present, best effort
                    }
                    if sf_idx == 15 {
                        sf_idx = 4; // 44100 fallback when explicit frequency not in table
                    }
                    return Ok((aot.max(1), sf_idx, ch.max(1)));
                }
                // descend into DecoderConfigDescriptor(0x04)/ES_Descriptor(0x03): continue scanning from current offset
                if tag == 0x03 {
                    // ES_Descriptor header: ES_ID(2) + flags(1) [+ optional fields]
                    if i + 3 <= body.len() {
                        let flags = body[i + 2];
                        i += 3;
                        if flags & 0x80 != 0 {
                            i += 2;
                        }
                        if flags & 0x40 != 0 {
                            if i < body.len() {
                                i += 1 + body[i] as usize;
                            }
                        }
                        if flags & 0x20 != 0 {
                            i += 2;
                        }
                    }
                } else if tag == 0x04 {
                    i += 13;
                }
            }
        }
        p += sz;
    }
    Err(MuxError::Invalid("AudioSpecificConfig not found in stsd".into()))
}

fn adts_header(aot: u8, sf_idx: u8, ch: u8, payload_len: usize) -> [u8; 7] {
    let frame_len = payload_len + 7;
    let profile = (aot.saturating_sub(1)) & 0x03;
    [
        0xFF,
        0xF1, // MPEG-4, layer 0, no CRC
        ((profile & 0x03) << 6) | ((sf_idx & 0x0F) << 2) | ((ch >> 2) & 0x01),
        ((((ch & 0x03) as usize) << 6) | ((frame_len >> 11) & 0x03)) as u8,
        ((frame_len >> 3) & 0xFF) as u8,
        (((frame_len & 0x07) << 5) | 0x1F) as u8,
        0xFC,
    ]
}

/// Convert one length-prefixed H.264 sample into Annex-B.
fn sample_to_annexb(sample: &[u8], nal_len: usize, param: &[u8], key: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(sample.len() + param.len() + 16);
    if key {
        out.extend_from_slice(param);
    }
    let mut p = 0usize;
    while p + nal_len <= sample.len() {
        let mut len = 0usize;
        for i in 0..nal_len {
            len = (len << 8) | sample[p + i] as usize;
        }
        p += nal_len;
        if len == 0 || p + len > sample.len() {
            break;
        }
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(&sample[p..p + len]);
        p += len;
    }
    out
}

fn ticks_to_90k(ticks: u64, timescale: u32) -> u64 {
    if timescale == 0 {
        return 0;
    }
    ((ticks as u128) * 90_000 / timescale as u128) as u64
}

/// Remux H.264 video + AAC audio MP4 tracks into an MPEG-TS file.
pub fn mux_ts(inputs: &[MuxInput], out_path: &Path) -> Result<MuxSummary, MuxError> {
    let video = inputs.iter().find(|i| i.track.handler == Handler::Video);
    let audio = inputs.iter().find(|i| i.track.handler == Handler::Audio);
    if video.is_none() && audio.is_none() {
        return Err(MuxError::Invalid("no video or audio tracks".into()));
    }

    let mut v_reader = None;
    if let Some(v) = video {
        let (nal_len, param) = parse_avcc(&v.track.stsd)?;
        let f = std::fs::File::open(&v.path)?;
        v_reader = Some((v, f, nal_len, param));
    }
    let mut a_reader = None;
    if let Some(a) = audio {
        let (aot, sf_idx, ch) = parse_aac_config(&a.track.stsd)?;
        let f = std::fs::File::open(&a.path)?;
        a_reader = Some((a, f, aot, sf_idx, ch));
    }

    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let file = std::fs::File::create(out_path)?;
    let mut w = BufWriter::with_capacity(1024 * 1024, file);

    let mut out_buf: Vec<u8> = Vec::new();
    let mut cc_pat: u16 = 0;
    let mut cc_pmt: u16 = 0;
    let mut cc_video: u16 = 0;
    let mut cc_audio: u16 = 0;

    out_buf.extend_from_slice(&build_pat(&mut cc_pat));
    out_buf.extend_from_slice(&build_pmt(&mut cc_pmt, video.is_some(), audio.is_some()));
    w.write_all(&out_buf)?;

    let mut samples_written = 0usize;
    let mut written_bytes: u64 = out_buf.len() as u64;

    // Build events (time_90k, kind, index) and merge in timestamp order.
    #[derive(Clone, Copy)]
    enum Ev {
        V(usize),
        A(usize),
    }
    let mut events: Vec<(u64, Ev)> = Vec::new();
    if let Some((v, _, _, _)) = &v_reader {
        let mut dts = 0u64;
        for (i, s) in v.track.samples.iter().enumerate() {
            events.push((ticks_to_90k(dts, v.track.timescale), Ev::V(i)));
            dts += s.duration as u64;
        }
    }
    if let Some((a, _, _, _, _)) = &a_reader {
        let mut dts = 0u64;
        for (i, s) in a.track.samples.iter().enumerate() {
            events.push((ticks_to_90k(dts, a.track.timescale), Ev::A(i)));
            dts += s.duration as u64;
        }
    }
    events.sort_by_key(|(t, _)| *t);

    use std::io::{Read, Seek, SeekFrom};
    let mut buf: Vec<u8> = Vec::new();
    let mut first_pcr: Option<u64> = None;

    for (_t, ev) in events {
        match ev {
            Ev::V(i) => {
                let (v, f, nal_len, param) = v_reader.as_mut().unwrap();
                let s = &v.track.samples[i];
                if s.size == 0 {
                    continue;
                }
                buf.resize(s.size as usize, 0);
                f.seek(SeekFrom::Start(s.offset))?;
                f.read_exact(&mut buf)?;
                let annex = sample_to_annexb(&buf, *nal_len, param, s.is_sync);
                if annex.is_empty() {
                    continue;
                }
                // DTS/PTS in 90k: track cumulative decode time computed on the fly
                // Recompute from event ordering: keep running counters per track.
                // (Stored on the reader tuple implicitly via index math below.)
                let _ = i;
                let dts = {
                    // decode time = sum durations before i
                    let ts = v.track.timescale as u128;
                    let ticks: u128 = v.track.samples[..i].iter().map(|x| x.duration as u128).sum();
                    ((ticks * 90_000) / ts) as u64
                };
                let pts = (dts as i64 + ticks_to_90k_signed(s.cts_offset, v.track.timescale)).max(0) as u64;
                let pcr = if first_pcr.is_none() {
                    first_pcr = Some(dts);
                    Some(dts)
                } else {
                    None
                };
                let pes = build_pes(0xE0, pts, Some(dts), &annex, false);
                let mut pkts = Vec::new();
                write_ts(&mut pkts, PID_VIDEO, &mut cc_video, true, &pes, pcr);
                written_bytes += pkts.len() as u64;
                w.write_all(&pkts)?;
                samples_written += 1;
            }
            Ev::A(i) => {
                let (a, f, aot, sf_idx, ch) = a_reader.as_mut().unwrap();
                let s = &a.track.samples[i];
                if s.size == 0 {
                    continue;
                }
                buf.resize(s.size as usize, 0);
                f.seek(SeekFrom::Start(s.offset))?;
                f.read_exact(&mut buf)?;
                let hdr = adts_header(*aot, *sf_idx, *ch, buf.len());
                let mut frame = Vec::with_capacity(buf.len() + 7);
                frame.extend_from_slice(&hdr);
                frame.extend_from_slice(&buf);
                let dts = {
                    let ts = a.track.timescale as u128;
                    let ticks: u128 = a.track.samples[..i].iter().map(|x| x.duration as u128).sum();
                    ((ticks * 90_000) / ts) as u64
                };
                let pes = build_pes(0xC0, dts, None, &frame, true);
                let mut pkts = Vec::new();
                write_ts(&mut pkts, PID_AUDIO, &mut cc_audio, true, &pes, None);
                written_bytes += pkts.len() as u64;
                w.write_all(&pkts)?;
                samples_written += 1;
            }
        }
    }
    w.flush()?;
    let bytes_written = std::fs::metadata(out_path).map(|m| m.len()).unwrap_or(written_bytes);
    Ok(MuxSummary {
        bytes_written,
        tracks: (if video.is_some() { 1 } else { 0 }) + (if audio.is_some() { 1 } else { 0 }),
        samples: samples_written,
    })
}

fn ticks_to_90k_signed(cts: i32, timescale: u32) -> i64 {
    if timescale == 0 {
        return 0;
    }
    ((cts as i128) * 90_000 / timescale as i128) as i64
}
