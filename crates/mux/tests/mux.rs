use mydlm_media::{parse_mp4, parse_mp4_bytes, Handler, ParsedTrack};
use mydlm_mux::{mux_mp4, MuxInput};

// ---------- tiny raw MP4 builders (test fixtures only) ----------

fn bx(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let size = 8u32 + payload.len() as u32;
    let mut v = Vec::with_capacity(size as usize);
    v.extend_from_slice(&size.to_be_bytes());
    v.extend_from_slice(kind);
    v.extend_from_slice(payload);
    v
}
fn full(kind: &[u8; 4], version: u8, flags: u32, body: &[u8]) -> Vec<u8> {
    let mut p = Vec::with_capacity(4 + body.len());
    p.push(version);
    p.push((flags >> 16) as u8);
    p.push((flags >> 8) as u8);
    p.push(flags as u8);
    p.extend_from_slice(body);
    bx(kind, &p)
}
fn cat(parts: &[Vec<u8>]) -> Vec<u8> {
    let mut v = Vec::new();
    for p in parts {
        v.extend_from_slice(p);
    }
    v
}
fn ftyp() -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(b"isom");
    p.extend_from_slice(&512u32.to_be_bytes());
    for b in [b"isom", b"iso2", b"avc1", b"mp41"] {
        p.extend_from_slice(b);
    }
    bx(b"ftyp", &p)
}
fn mvhd_simple() -> Vec<u8> {
    full(b"mvhd", 0, 0, &[0u8; 96])
}
fn tkhd_raw(track_id: u32, w: u16, h: u16) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&0u32.to_be_bytes()); // creation
    b.extend_from_slice(&0u32.to_be_bytes()); // mod
    b.extend_from_slice(&track_id.to_be_bytes());
    b.extend_from_slice(&0u32.to_be_bytes()); // reserved
    b.extend_from_slice(&0u32.to_be_bytes()); // duration
    b.extend_from_slice(&[0u8; 8]);
    b.extend_from_slice(&0i16.to_be_bytes());
    b.extend_from_slice(&0i16.to_be_bytes());
    b.extend_from_slice(&0u16.to_be_bytes());
    b.extend_from_slice(&0u16.to_be_bytes());
    b.extend_from_slice(&[0u8; 36]);
    b.extend_from_slice(&((w as u32) << 16).to_be_bytes());
    b.extend_from_slice(&((h as u32) << 16).to_be_bytes());
    full(b"tkhd", 0, 7, &b)
}
fn mdhd_raw(timescale: u32, duration: u32) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&0u32.to_be_bytes());
    b.extend_from_slice(&0u32.to_be_bytes());
    b.extend_from_slice(&timescale.to_be_bytes());
    b.extend_from_slice(&duration.to_be_bytes());
    b.extend_from_slice(&0x55C4u16.to_be_bytes());
    b.extend_from_slice(&0u16.to_be_bytes());
    full(b"mdhd", 0, 0, &b)
}
fn hdlr_raw(kind: &[u8; 4]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&0u32.to_be_bytes());
    b.extend_from_slice(kind);
    b.extend_from_slice(&[0u8; 12]);
    b.extend_from_slice(b"Test\0");
    full(b"hdlr", 0, 0, &b)
}
fn stsd_raw(entry_type: &[u8; 4]) -> Vec<u8> {
    let entry = bx(entry_type, &[0u8; 32]);
    let mut b = Vec::new();
    b.extend_from_slice(&1u32.to_be_bytes());
    b.extend_from_slice(&entry);
    full(b"stsd", 0, 0, &b)
}
fn stts_raw(durations: &[u32]) -> Vec<u8> {
    let mut entries: Vec<(u32, u32)> = Vec::new();
    for d in durations {
        match entries.last_mut() {
            Some((c, v)) if *v == *d => *c += 1,
            _ => entries.push((1, *d)),
        }
    }
    let mut b = Vec::new();
    b.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    for (c, d) in entries {
        b.extend_from_slice(&c.to_be_bytes());
        b.extend_from_slice(&d.to_be_bytes());
    }
    full(b"stts", 0, 0, &b)
}
fn stsc_raw(n: u32) -> Vec<u8> {
    let mut b = Vec::new();
    if n > 0 {
        b.extend_from_slice(&1u32.to_be_bytes());
        b.extend_from_slice(&1u32.to_be_bytes());
        b.extend_from_slice(&n.to_be_bytes());
        b.extend_from_slice(&1u32.to_be_bytes());
    } else {
        b.extend_from_slice(&0u32.to_be_bytes());
    }
    full(b"stsc", 0, 0, &b)
}
fn stsz_raw(sizes: &[u32]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&0u32.to_be_bytes());
    b.extend_from_slice(&(sizes.len() as u32).to_be_bytes());
    for s in sizes {
        b.extend_from_slice(&s.to_be_bytes());
    }
    full(b"stsz", 0, 0, &b)
}
fn stco_raw(off: u32) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&1u32.to_be_bytes());
    b.extend_from_slice(&off.to_be_bytes());
    full(b"stco", 0, 0, &b)
}
fn stss_raw(list: &[u32]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&(list.len() as u32).to_be_bytes());
    for n in list {
        b.extend_from_slice(&n.to_be_bytes());
    }
    full(b"stss", 0, 0, &b)
}
fn ctts_raw(vals: &[i32]) -> Vec<u8> {
    let mut entries: Vec<(u32, i32)> = Vec::new();
    for v in vals {
        match entries.last_mut() {
            Some((c, x)) if *x == *v => *c += 1,
            _ => entries.push((1, *v)),
        }
    }
    let b_neg = entries.iter().any(|(_, v)| *v < 0);
    let ver = if b_neg { 1u8 } else { 0u8 };
    let mut b = Vec::new();
    b.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    for (c, v) in entries {
        b.extend_from_slice(&c.to_be_bytes());
        if b_neg {
            b.extend_from_slice(&v.to_be_bytes());
        } else {
            b.extend_from_slice(&(v as u32).to_be_bytes());
        }
    }
    full(b"ctts", ver, 0, &b)
}

#[allow(clippy::too_many_arguments)]
fn make_regular_mp4(
    handler_kind: &[u8; 4],
    entry_type: &[u8; 4],
    timescale: u32,
    w: u16,
    h: u16,
    track_id: u32,
    durations: &[u32],
    payloads: &[Vec<u8>],
    sync: Option<&[u32]>,
    cts: Option<&[i32]>,
) -> Vec<u8> {
    let ftyp_box = ftyp();
    let sizes: Vec<u32> = payloads.iter().map(|p| p.len() as u32).collect();
    let total: usize = payloads.iter().map(|p| p.len()).sum();
    let mdat_start = ftyp_box.len();
    let mdat_data_start = mdat_start + 8;
    let mut mdat_payload = Vec::with_capacity(total);
    for p in payloads {
        mdat_payload.extend_from_slice(p);
    }
    let mdat_box = bx(b"mdat", &mdat_payload);

    let stsd = stsd_raw(entry_type);
    let mut stbl_parts = vec![
        stsd,
        stts_raw(durations),
        stsc_raw(payloads.len() as u32),
        stsz_raw(&sizes),
        stco_raw(mdat_data_start as u32),
    ];
    if let Some(s) = sync {
        stbl_parts.push(stss_raw(s));
    }
    if let Some(c) = cts {
        stbl_parts.push(ctts_raw(c));
    }
    let stbl_box = bx(b"stbl", &cat(&stbl_parts));
    let media_hdr = if handler_kind == b"vide" {
        full(b"vmhd", 0, 1, &[0u8; 8])
    } else {
        full(b"smhd", 0, 0, &[0u8; 4])
    };
    let minf = bx(b"minf", &cat(&[media_hdr, stbl_box]));
    let mdia = bx(
        b"mdia",
        &cat(&[
            mdhd_raw(timescale, durations.iter().sum()),
            hdlr_raw(handler_kind),
            minf,
        ]),
    );
    let trak = bx(b"trak", &cat(&[tkhd_raw(track_id, w, h), mdia]));
    let moov = bx(b"moov", &cat(&[mvhd_simple(), trak]));
    cat(&[ftyp_box, mdat_box, moov])
}

fn payloads_of(data: &[u8], track: &ParsedTrack) -> Vec<Vec<u8>> {
    track
        .samples
        .iter()
        .map(|s| data[s.offset as usize..(s.offset as usize + s.size as usize)].to_vec())
        .collect()
}

fn blob(seed: u8, n: usize) -> Vec<u8> {
    (0..n).map(|i| seed.wrapping_add((i * 7) as u8)).collect()
}

// ---------- tests ----------

#[test]
fn regular_roundtrip_preserves_payloads_codec_and_timing() {
    let tmp = tempfile::tempdir().unwrap();

    let v_payloads = vec![blob(1, 40), blob(2, 90), blob(3, 55), blob(4, 130)];
    let v_durs = [3000u32, 3000, 3000, 3000];
    let v_sync = [1u32, 3];
    let v_cts = [0i32, 3000, 0, -1500];
    let v_bytes = make_regular_mp4(
        b"vide",
        b"avc1",
        90_000,
        640,
        360,
        1,
        &v_durs,
        &v_payloads,
        Some(&v_sync),
        Some(&v_cts),
    );
    let v_path = tmp.path().join("video.mp4");
    std::fs::write(&v_path, &v_bytes).unwrap();

    let a_payloads = vec![blob(10, 200), blob(11, 150), blob(12, 175), blob(13, 160), blob(14, 190)];
    let a_durs = [1024u32, 1024, 1024, 1024, 1024];
    let a_bytes = make_regular_mp4(
        b"soun",
        b"mp4a",
        44_100,
        0,
        0,
        2,
        &a_durs,
        &a_payloads,
        None,
        None,
    );
    let a_path = tmp.path().join("audio.m4a");
    std::fs::write(&a_path, &a_bytes).unwrap();

    // --- parse inputs ---
    let v_tracks = parse_mp4(&v_path).unwrap();
    assert_eq!(v_tracks.len(), 1);
    let vt = &v_tracks[0];
    assert_eq!(vt.handler, Handler::Video);
    assert_eq!(vt.timescale, 90_000);
    assert_eq!((vt.width, vt.height), (640, 360));
    assert_eq!(vt.samples.len(), 4);
    assert_eq!(vt.samples.iter().map(|s| s.duration).collect::<Vec<_>>(), v_durs);
    assert_eq!(vt.samples.iter().map(|s| s.cts_offset).collect::<Vec<_>>(), v_cts);
    assert_eq!(vt.samples.iter().map(|s| s.is_sync).collect::<Vec<_>>(), vec![true, false, true, false]);
    assert_eq!(vt.stsd[4..8], *b"stsd");
    assert_eq!(payloads_of(&v_bytes, vt), v_payloads);

    let a_tracks = parse_mp4(&a_path).unwrap();
    let at = &a_tracks[0];
    assert_eq!(at.handler, Handler::Audio);
    assert_eq!(at.timescale, 44_100);
    assert_eq!(at.samples.len(), 5);
    assert!(at.samples.iter().all(|s| s.is_sync));
    assert_eq!(at.samples.iter().map(|s| s.cts_offset).collect::<Vec<_>>(), vec![0; 5]);
    assert_eq!(payloads_of(&a_bytes, at), a_payloads);

    // --- mux ---
    let out_path = tmp.path().join("out").join("merged.mp4");
    let summary = mux_mp4(
        &[
            MuxInput { path: v_path.clone(), track: v_tracks[0].clone() },
            MuxInput { path: a_path.clone(), track: a_tracks[0].clone() },
        ],
        &out_path,
    )
    .unwrap();
    let out_bytes = std::fs::read(&out_path).unwrap();
    assert_eq!(summary.bytes_written, out_bytes.len() as u64);
    assert_eq!(summary.tracks, 2);
    assert_eq!(summary.samples, 9);

    // --- parse the muxed output from bytes ---
    let merged = parse_mp4_bytes(&out_bytes).unwrap();
    assert_eq!(merged.len(), 2);
    let mv = &merged[0];
    let ma = &merged[1];
    assert_eq!(mv.handler, Handler::Video);
    assert_eq!(ma.handler, Handler::Audio);
    assert_eq!(mv.stsd, vt.stsd);
    assert_eq!(ma.stsd, at.stsd);
    assert_eq!((mv.width, mv.height), (640, 360));
    assert_eq!(mv.timescale, 90_000);
    assert_eq!(ma.timescale, 44_100);
    assert_eq!(payloads_of(&out_bytes, mv), v_payloads);
    assert_eq!(payloads_of(&out_bytes, ma), a_payloads);
    assert_eq!(mv.samples.iter().map(|s| s.duration).collect::<Vec<_>>(), v_durs);
    assert_eq!(mv.samples.iter().map(|s| s.cts_offset).collect::<Vec<_>>(), v_cts);
    assert_eq!(mv.samples.iter().map(|s| s.is_sync).collect::<Vec<_>>(), vec![true, false, true, false]);
    assert_eq!(ma.samples.iter().map(|s| s.duration).collect::<Vec<_>>(), a_durs);

    // output must be ftyp + mdat + moov in that order
    let mut p = 0usize;
    let mut kinds = Vec::new();
    while p + 8 <= out_bytes.len() {
        let size = u32::from_be_bytes(out_bytes[p..p + 4].try_into().unwrap()) as usize;
        kinds.push(String::from_utf8_lossy(&out_bytes[p + 4..p + 8]).to_string());
        p += size;
    }
    assert_eq!(kinds, vec!["ftyp", "mdat", "moov"]);
    assert_eq!(p, out_bytes.len());
}

fn make_fragmented_video() -> (Vec<u8>, Vec<Vec<u8>>, Vec<u32>) {
    // Init: ftyp + moov(trak with empty stbl + mvex/trex) ; two moof+mdat pairs.
    let stsd = stsd_raw(b"avc1");
    let stbl = bx(
        b"stbl",
        &cat(&[stsd, stts_raw(&[]), stsc_raw(0), stsz_raw(&[]), stco_raw(0)]),
    );
    let minf = bx(b"minf", &cat(&[full(b"vmhd", 0, 1, &[0u8; 8]), stbl]));
    let mdia = bx(
        b"mdia",
        &cat(&[mdhd_raw(30_000, 0), hdlr_raw(b"vide"), minf]),
    );
    let trak = bx(b"trak", &cat(&[tkhd_raw(1, 320, 240), mdia]));
    // trex: track 1, desc 1, default duration 1000, default size 0, default flags 0x00010000 (non-sync)
    let mut trex_body = Vec::new();
    trex_body.extend_from_slice(&1u32.to_be_bytes());
    trex_body.extend_from_slice(&1u32.to_be_bytes());
    trex_body.extend_from_slice(&1000u32.to_be_bytes());
    trex_body.extend_from_slice(&0u32.to_be_bytes());
    trex_body.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    let mvex = bx(b"mvex", &full(b"trex", 0, 0, &trex_body));
    let moov = bx(b"moov", &cat(&[mvhd_simple(), trak, mvex]));
    let init = cat(&[ftyp(), moov]);

    // Fragment 1: 2 samples, sizes explicit, first sample marked sync via first_sample_flags.
    let p1 = vec![blob(21, 64), blob(22, 48)];
    let p2 = vec![blob(23, 77)];

    let build_fragment = |payloads: &[Vec<u8>], first_sync: bool| -> Vec<u8> {
        let tfhd = {
            let mut b = Vec::new();
            b.extend_from_slice(&1u32.to_be_bytes()); // track_id
            full(b"tfhd", 0, 0x020000, &b) // default-base-is-moof
        };
        let tfdt = full(b"tfdt", 0, 0, &0u64.to_be_bytes());
        let build_trun = |data_offset: i32| -> Vec<u8> {
            let mut b = Vec::new();
            b.extend_from_slice(&(payloads.len() as u32).to_be_bytes());
            b.extend_from_slice(&data_offset.to_be_bytes());
            if first_sync {
                b.extend_from_slice(&0u32.to_be_bytes()); // first_sample_flags = sync
            }
            for p in payloads {
                b.extend_from_slice(&(p.len() as u32).to_be_bytes());
            }
            let flags = 0x000001 | 0x000200 | if first_sync { 0x000004 } else { 0 };
            full(b"trun", 0, flags, &b)
        };
        let traf_with = |doff: i32| -> Vec<u8> {
            let traf = bx(b"traf", &cat(&[tfhd.clone(), tfdt.clone(), build_trun(doff)]));
            let mfhd = full(b"mfhd", 0, 0, &1u32.to_be_bytes());
            let moof = bx(b"moof", &cat(&[mfhd, traf]));
            moof
        };
        let probe = traf_with(0);
        let data_offset = (probe.len() + 8) as i32; // moof size + mdat header
        let moof = traf_with(data_offset);
        assert_eq!(moof.len(), probe.len());
        let mut payload = Vec::new();
        for p in payloads {
            payload.extend_from_slice(p);
        }
        let mdat = bx(b"mdat", &payload);
        cat(&[moof, mdat])
    };

    let frag1 = build_fragment(&p1, true);
    let frag2 = build_fragment(&p2, false);
    let file = cat(&[init, frag1, frag2]);
    let all_payloads = vec![p1[0].clone(), p1[1].clone(), p2[0].clone()];
    let durs = vec![1000u32, 1000, 1000];
    (file, all_payloads, durs)
}

#[test]
fn fragmented_mp4_samples_are_assembled() {
    let (file, payloads, durs) = make_fragmented_video();
    let tracks = parse_mp4_bytes(&file).unwrap();
    assert_eq!(tracks.len(), 1);
    let t = &tracks[0];
    assert_eq!(t.handler, Handler::Video);
    assert_eq!(t.timescale, 30_000);
    assert_eq!((t.width, t.height), (320, 240));
    assert_eq!(t.samples.len(), 3);
    assert_eq!(payloads_of(&file, t), payloads);
    assert_eq!(t.samples.iter().map(|s| s.duration).collect::<Vec<_>>(), durs);
    // first sample of fragment 1 is sync; defaults were non-sync elsewhere
    assert_eq!(t.samples.iter().map(|s| s.is_sync).collect::<Vec<_>>(), vec![true, false, false]);
}

#[test]
fn fragmented_video_plus_regular_audio_muxes() {
    let tmp = tempfile::tempdir().unwrap();
    let (frag, v_payloads, _) = make_fragmented_video();
    let v_path = tmp.path().join("frag.mp4");
    std::fs::write(&v_path, &frag).unwrap();

    let a_payloads = vec![blob(50, 111), blob(51, 99)];
    let a_bytes = make_regular_mp4(
        b"soun",
        b"mp4a",
        48_000,
        0,
        0,
        2,
        &[1024, 1024],
        &a_payloads,
        None,
        None,
    );
    let a_path = tmp.path().join("audio.m4a");
    std::fs::write(&a_path, &a_bytes).unwrap();

    let vt = parse_mp4(&v_path).unwrap();
    let at = parse_mp4(&a_path).unwrap();
    let out = tmp.path().join("final.mp4");
    mux_mp4(
        &[
            MuxInput { path: v_path.clone(), track: vt[0].clone() },
            MuxInput { path: a_path.clone(), track: at[0].clone() },
        ],
        &out,
    )
    .unwrap();

    let out_bytes = std::fs::read(&out).unwrap();
    let merged = parse_mp4_bytes(&out_bytes).unwrap();
    assert_eq!(merged.len(), 2);
    assert_eq!(payloads_of(&out_bytes, &merged[0]), v_payloads);
    assert_eq!(payloads_of(&out_bytes, &merged[1]), a_payloads);
    assert_eq!(merged[0].stsd, vt[0].stsd);
    assert_eq!(merged[1].stsd, at[0].stsd);
    assert_eq!(merged[0].samples.iter().map(|s| s.is_sync).collect::<Vec<_>>(), vec![true, false, false]);
}

// ---------- MPEG-TS (Phase 1) ----------

fn stsd_with_children(entry_type: &[u8; 4], fixed: usize, children: &[Vec<u8>]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&1u32.to_be_bytes());
    let mut entry = vec![0u8; fixed];
    for c in children {
        entry.extend_from_slice(c);
    }
    body.extend_from_slice(&bx(entry_type, &entry));
    full(b"stsd", 0, 0, &body)
}

#[allow(clippy::too_many_arguments)]
fn make_mp4_custom(
    handler_kind: &[u8; 4],
    stsd: Vec<u8>,
    timescale: u32,
    w: u16,
    h: u16,
    track_id: u32,
    durations: &[u32],
    payloads: &[Vec<u8>],
    sync: Option<&[u32]>,
) -> Vec<u8> {
    let ftyp_box = ftyp();
    let sizes: Vec<u32> = payloads.iter().map(|p| p.len() as u32).collect();
    let mut mdat_payload = Vec::new();
    for p in payloads {
        mdat_payload.extend_from_slice(p);
    }
    let mdat_box = bx(b"mdat", &mdat_payload);
    let mdat_data_start = ftyp_box.len() + 8;
    let mut stbl_parts = vec![
        stsd,
        stts_raw(durations),
        stsc_raw(payloads.len() as u32),
        stsz_raw(&sizes),
        stco_raw(mdat_data_start as u32),
    ];
    if let Some(s) = sync {
        stbl_parts.push(stss_raw(s));
    }
    let stbl_box = bx(b"stbl", &cat(&stbl_parts));
    let media_hdr = if handler_kind == b"vide" {
        full(b"vmhd", 0, 1, &[0u8; 8])
    } else {
        full(b"smhd", 0, 0, &[0u8; 4])
    };
    let minf = bx(b"minf", &cat(&[media_hdr, stbl_box]));
    let mdia = bx(
        b"mdia",
        &cat(&[
            mdhd_raw(timescale, durations.iter().sum()),
            hdlr_raw(handler_kind),
            minf,
        ]),
    );
    let trak = bx(b"trak", &cat(&[tkhd_raw(track_id, w, h), mdia]));
    let moov = bx(b"moov", &cat(&[mvhd_simple(), trak]));
    cat(&[ftyp_box, mdat_box, moov])
}

fn avcc_box() -> Vec<u8> {
    let body = vec![
        0x01, 0x42, 0x00, 0x1E, 0xFF, 0xE1, 0x00, 0x04, 0x67, 0x42, 0x00, 0x1E, 0x01, 0x00, 0x02,
        0x68, 0xCE,
    ];
    bx(b"avcC", &body)
}

fn esds_box() -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&[0, 0, 0, 0]); // fullbox
    body.extend_from_slice(&[0x03, 0x19, 0x00, 0x01, 0x00]);
    body.extend_from_slice(&[0x04, 0x11, 0x40, 0x15, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    body.extend_from_slice(&[0x05, 0x02, 0x12, 0x08]);
    body.extend_from_slice(&[0x06, 0x01, 0x02]);
    bx(b"esds", &body)
}

#[test]
fn ts_mux_emits_188_byte_packets_with_pat_pmt_and_annexb() {
    use mydlm_mux::mux_ts;
    let tmp = tempfile::tempdir().unwrap();
    // two 4-byte length-prefixed NALs per sample: 0x65 (IDR) and 0x41
    let mut nal_sample = Vec::new();
    nal_sample.extend_from_slice(&4u32.to_be_bytes());
    nal_sample.extend_from_slice(&[0x65, 0x88, 0x84, 0x21]);
    nal_sample.extend_from_slice(&3u32.to_be_bytes());
    nal_sample.extend_from_slice(&[0x41, 0x9A, 0x01]);
    let v_payloads = vec![nal_sample.clone(), nal_sample.clone(), nal_sample.clone()];
    let v_bytes = make_mp4_custom(
        b"vide",
        stsd_with_children(b"avc1", 78, &[avcc_box()]),
        90_000,
        320,
        240,
        1,
        &[3000, 3000, 3000],
        &v_payloads,
        Some(&[1]),
    );
    let a_payloads = vec![vec![0x21u8; 20], vec![0x22u8; 24], vec![0x23u8; 18]];
    let a_bytes = make_mp4_custom(
        b"soun",
        stsd_with_children(b"mp4a", 28, &[esds_box()]),
        44_100,
        0,
        0,
        2,
        &[1024, 1024, 1024],
        &a_payloads,
        None,
    );
    let v_path = tmp.path().join("v.mp4");
    let a_path = tmp.path().join("a.mp4");
    std::fs::write(&v_path, &v_bytes).unwrap();
    std::fs::write(&a_path, &a_bytes).unwrap();
    let vt = parse_mp4(&v_path).unwrap().remove(0);
    let at = parse_mp4(&a_path).unwrap().remove(0);

    let out = tmp.path().join("out.ts");
    let sum = mux_ts(
        &[
            MuxInput { path: v_path, track: vt },
            MuxInput { path: a_path, track: at },
        ],
        &out,
    )
    .unwrap();
    assert_eq!(sum.tracks, 2);
    assert_eq!(sum.samples, 6);

    let data = std::fs::read(&out).unwrap();
    assert_eq!(data.len() % 188, 0);
    assert!(data.chunks(188).all(|p| p[0] == 0x47));
    // PAT (PID 0) and PMT (PID 0x1000) present with PUSI set
    let pat = data.chunks(188).find(|p| ((((p[1] & 0x1F) as u16) << 8) | p[2] as u16) == 0).unwrap();
    assert!(pat[1] & 0x40 != 0);
    let pmt = data
        .chunks(188)
        .find(|p| ((((p[1] & 0x1F) as u16) << 8) | p[2] as u16) == 0x1000)
        .unwrap();
    assert!(pmt[1] & 0x40 != 0);
    // video PID and audio PID packets exist
    let has_pid = |pid: u16| {
        data.chunks(188)
            .any(|p| (((p[1] & 0x1F) as u16) << 8 | p[2] as u16) == pid)
    };
    assert!(has_pid(0x100));
    assert!(has_pid(0x101));
    // Annex-B start codes present in the stream
    assert!(data.windows(4).any(|w| w == [0, 0, 0, 1]));
    // ADTS syncword present
    assert!(data.windows(2).any(|w| w == [0xFF, 0xF1]));
}

#[test]
fn ts_mux_rejects_inputs_without_codec_config() {
    use mydlm_mux::{mux_ts, MuxError};
    let tmp = tempfile::tempdir().unwrap();
    let v_bytes = make_regular_mp4(b"vide", b"avc1", 90_000, 320, 240, 1, &[3000], &[vec![1u8; 8]], Some(&[1]), None);
    let v_path = tmp.path().join("v.mp4");
    std::fs::write(&v_path, &v_bytes).unwrap();
    let vt = parse_mp4(&v_path).unwrap().remove(0);
    let out = tmp.path().join("out.ts");
    let err = mux_ts(&[MuxInput { path: v_path, track: vt }], &out).unwrap_err();
    assert!(matches!(err, MuxError::Invalid(_)));
}
