use mydlm_media::webm::{parse_webm_bytes, WebmTrackType};
use mydlm_mux::webm::mux_webm;

// ---- tiny EBML writer for fixtures (test only) ----
fn vint_size(mut n: u64, out: &mut Vec<u8>) {
    let mut width = 1usize;
    while width < 8 && n >= ((1u64 << (7 * width)) - 1) {
        width += 1;
    }
    let value = (1u64 << (7 * width)) | n;
    let bytes = value.to_be_bytes();
    out.extend_from_slice(&bytes[8 - width..]);
    n = 0;
    let _ = n;
}
fn el(id: &[u8], payload: &[u8]) -> Vec<u8> {
    let mut v = id.to_vec();
    vint_size(payload.len() as u64, &mut v);
    v.extend_from_slice(payload);
    v
}
fn u(id: &[u8], v: u64) -> Vec<u8> {
    let b = v.to_be_bytes();
    let nz = b.iter().position(|x| *x != 0).unwrap_or(7);
    el(id, &b[nz..])
}
fn s(id: &[u8], v: &str) -> Vec<u8> {
    el(id, v.as_bytes())
}
fn cat(parts: &[Vec<u8>]) -> Vec<u8> {
    parts.iter().flat_map(|p| p.clone()).collect()
}
fn simple_block(track: u64, rel: i16, key: bool, payload: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    // track number encoded as 1-byte vint 0x80|track
    body.push(0x80 | track as u8);
    body.extend_from_slice(&rel.to_be_bytes());
    body.push(if key { 0x80 } else { 0x00 });
    body.extend_from_slice(payload);
    el(&[0xA3], &body)
}

fn make_webm(track_id: u64, kind: u64, codec: &str, w: u64, h: u64, freq: u64, ch: u64, codec_delay: u64, blocks: &[(i64, bool, Vec<u8>)]) -> Vec<u8> {
    let header = cat(&[
        el(&[0x1A, 0x45, 0xDF, 0xA3], &cat(&[
            u(&[0x42, 0x86], 1),
            u(&[0x42, 0xF7], 1),
            u(&[0x42, 0xF2], 4),
            u(&[0x42, 0xF3], 8),
            s(&[0x42, 0x82], "webm"),
            u(&[0x42, 0x87], 4),
            u(&[0x42, 0x85], 2),
        ])),
    ]);
    let info = el(&[0x15, 0x49, 0xA9, 0x66], &cat(&[
        u(&[0x2A, 0xD7, 0xB1], 1_000_000),
        el(&[0x44, 0x89], &4.0f32.to_be_bytes()),
    ]));
    let mut te = vec![
        u(&[0xD7], track_id),
        u(&[0x73, 0xC5], track_id),
        u(&[0x83], kind),
        s(&[0x86], codec),
    ];
    if codec_delay > 0 {
        te.push(u(&[0x56, 0xAA], codec_delay));
        te.push(u(&[0x56, 0xBB], 80_000_000));
    }
    if kind == 1 {
        te.push(el(&[0xE0], &cat(&[u(&[0xB0], w), u(&[0xBA], h)])));
    } else {
        te.push(el(&[0xE1], &cat(&[el(&[0xB5], &(freq as f64).to_be_bytes()), u(&[0x9F], ch)])));
    }
    let tracks = el(&[0x16, 0x54, 0xAE, 0x6B], &el(&[0xAE], &cat(&te)));
    let mut cluster_body;
    let mut cluster_ts;
    // simpler: one cluster per block group with cluster timestamp in ms
    let mut clusters: Vec<Vec<u8>> = Vec::new();
    for (ts, key, payload) in blocks {
        let rel = 0i16;
        cluster_ts = *ts;
        cluster_body = cat(&[
            u(&[0xE7], cluster_ts as u64),
            simple_block(track_id, rel, *key, payload),
        ]);
        clusters.push(el(&[0x1F, 0x43, 0xB6, 0x75], &cluster_body));
    }
    let mut seg_body = vec![info, tracks];
    seg_body.extend(clusters);
    let seg = el(&[0x18, 0x53, 0x80, 0x67], &cat(&seg_body));
    cat(&[header, seg])
}

#[test]
fn webm_parse_and_mux_roundtrip() {
    let tmp = tempfile::tempdir().unwrap();
    let v_blocks = vec![
        (0i64, true, vec![1u8; 50]),
        (40, false, vec![2u8; 30]),
        (80, true, vec![3u8; 60]),
    ];
    let v_bytes = make_webm(1, 1, "V_VP9", 640, 360, 0, 0, 0, &v_blocks);
    let a_blocks = vec![
        (0i64, true, vec![9u8; 20]),
        (20, true, vec![8u8; 22]),
        (40, true, vec![7u8; 24]),
        (60, true, vec![6u8; 26]),
    ];
    let a_bytes = make_webm(1, 2, "A_OPUS", 0, 0, 48000, 2, 6_500_000, &a_blocks);

    let vf = parse_webm_bytes(&v_bytes).unwrap();
    assert_eq!(vf.tracks.len(), 1);
    assert_eq!(vf.tracks[0].kind, WebmTrackType::Video);
    assert_eq!(vf.tracks[0].codec_id, "V_VP9");
    assert_eq!((vf.tracks[0].width, vf.tracks[0].height), (640, 360));
    assert_eq!(vf.blocks.len(), 3);
    assert!(vf.blocks[1].keyframe == false);

    let af = parse_webm_bytes(&a_bytes).unwrap();
    assert_eq!(af.tracks[0].kind, WebmTrackType::Audio);
    assert_eq!(af.tracks[0].codec_id, "A_OPUS");
    assert_eq!(af.tracks[0].channels, 2);
    assert_eq!(af.tracks[0].codec_delay_ns, 6_500_000);

    let out = tmp.path().join("merged.webm");
    let sum = mux_webm(&[&vf, &af], &out, "webm").unwrap();
    assert_eq!(sum.tracks, 2);
    assert_eq!(sum.samples, 7);

    let merged = parse_webm_bytes(&std::fs::read(&out).unwrap()).unwrap();
    assert_eq!(merged.doc_type, "webm");
    assert_eq!(merged.tracks.len(), 2);
    assert_eq!(merged.tracks[0].codec_id, "V_VP9");
    assert_eq!(merged.tracks[1].codec_id, "A_OPUS");
    assert_eq!(merged.tracks[1].codec_delay_ns, 6_500_000);
    assert_eq!(merged.tracks[1].seek_preroll_ns, 80_000_000);
    assert_eq!(merged.blocks.len(), 7);
    // sorted by time, video before audio at equal timestamps
    let times: Vec<i64> = merged.blocks.iter().map(|b| b.time_ns).collect();
    let mut sorted = times.clone();
    sorted.sort();
    assert_eq!(times, sorted);
    assert!(times[0] == 0);
    assert_eq!(merged.blocks[0].track, 1);
    assert_eq!(merged.blocks[0].payload, vec![1u8; 50]);
    // audio track renumbered to 2 and payloads preserved
    let audio_payloads: Vec<Vec<u8>> = merged
        .blocks
        .iter()
        .filter(|b| b.track == 2)
        .map(|b| b.payload.clone())
        .collect();
    assert_eq!(audio_payloads, vec![vec![9u8; 20], vec![8u8; 22], vec![7u8; 24], vec![6u8; 26]]);
}

#[test]
fn malformed_inputs_are_errors_not_panics() {
    assert!(parse_webm_bytes(b"").is_err());
    assert!(parse_webm_bytes(&[0x1A, 0x45, 0xDF, 0xA3, 0x80]).is_err());
    // truncated cluster payload inside a valid header+segment
    let ok = make_webm(1, 1, "V_VP9", 320, 240, 0, 0, 0, &[(0, true, vec![1, 2, 3])]);
    let cut = &ok[..ok.len() / 2];
    let _ = parse_webm_bytes(cut);
}
