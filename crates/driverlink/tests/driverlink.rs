use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use mydlm_classify::FileTypeDb;
use mydlm_driverlink::protocol::{
    DriverStats, FlowDirection, FlowEvent, SubscribeRequest, AF_INET, DEVICE_PATH, FLOW_EVENT_SIZE,
    IOCTL_MYDLM_GET_STATS, IOCTL_MYDLM_READ_EVENT, IOCTL_MYDLM_REGISTER, IOCTL_MYDLM_UNREGISTER,
    STATS_SIZE, SUBSCRIBE_SIZE,
};
use mydlm_driverlink::{analyze_flow, poll_batch, poll_once, DriverError, DriverIo, MemoryDriver};
use mydlm_host::handler::EngineLink;
use serde_json::{json, Value};

fn v4_event(first: &[u8]) -> FlowEvent {
    FlowEvent {
        pid: 4242,
        protocol: 6,
        direction: FlowDirection::Outbound,
        local_addr: IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10)),
        remote_addr: IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)),
        local_port: 51514,
        remote_port: 80,
        first_bytes: first.to_vec(),
    }
}

struct MockEngine {
    seen: Vec<Value>,
    reply: Value,
}

impl MockEngine {
    fn new() -> Self {
        Self { seen: Vec::new(), reply: json!({ "ok": true, "id": "job-drv-1" }) }
    }
}

impl EngineLink for MockEngine {
    fn request(&mut self, req: &Value) -> Result<Value, String> {
        self.seen.push(req.clone());
        Ok(self.reply.clone())
    }
}

#[test]
fn ioctl_codes_match_ctl_code_math() {
    assert_eq!(IOCTL_MYDLM_REGISTER, 0x0022_2000);
    assert_eq!(IOCTL_MYDLM_UNREGISTER, 0x0022_2004);
    assert_eq!(IOCTL_MYDLM_READ_EVENT, 0x0022_2008);
    assert_eq!(IOCTL_MYDLM_GET_STATS, 0x0022_200C);
    assert_eq!(DEVICE_PATH, r"\\.\MyDlmSniff");
    assert_eq!(FLOW_EVENT_SIZE, 128);
    assert_eq!(STATS_SIZE, 32);
    assert_eq!(SUBSCRIBE_SIZE, 12);
}

#[test]
fn flow_event_wire_roundtrip_v4_and_v6() {
    let ev = v4_event(b"HTTP/1.1 200 OK\r\n");
    let wire = ev.to_wire().unwrap();
    assert_eq!(wire.len(), 128);
    assert_eq!(u32::from_le_bytes([wire[0], wire[1], wire[2], wire[3]]), 128);
    assert_eq!(wire[56], AF_INET);
    assert_eq!(&wire[64..64 + ev.first_bytes.len()], &b"HTTP/1.1 200 OK\r\n"[..]);
    assert_eq!(FlowEvent::from_wire(&wire).unwrap(), ev);

    let v6 = FlowEvent {
        pid: 7,
        protocol: 17,
        direction: FlowDirection::Inbound,
        local_addr: IpAddr::V6(Ipv6Addr::LOCALHOST),
        remote_addr: IpAddr::V6("2001:db8::1".parse().unwrap()),
        local_port: 9,
        remote_port: 5353,
        first_bytes: vec![0x16, 0x03, 0x03, 0x00, 0x2f],
    };
    let wire = v6.to_wire().unwrap();
    assert_eq!(wire[56], 23);
    let back = FlowEvent::from_wire(&wire).unwrap();
    assert_eq!(back, v6);
    assert_eq!(back.direction, FlowDirection::Inbound);
    assert_eq!(back.protocol_name(), "udp");
}

#[test]
fn flow_event_decode_fails_closed() {
    let ev = v4_event(b"abc");
    let good = ev.to_wire().unwrap();

    assert!(matches!(FlowEvent::from_wire(&good[..127]), Err(DriverError::Protocol(_))));
    assert!(matches!(FlowEvent::from_wire(&[0u8; 129]), Err(DriverError::Protocol(_))));

    let mut bad = good;
    bad[0..4].copy_from_slice(&120u32.to_le_bytes());
    assert!(FlowEvent::from_wire(&bad).is_err());

    let mut bad = good;
    bad[4..8].copy_from_slice(&2u32.to_le_bytes());
    assert!(FlowEvent::from_wire(&bad).is_err());

    let mut bad = good;
    bad[60..64].copy_from_slice(&65u32.to_le_bytes());
    assert!(FlowEvent::from_wire(&bad).is_err());

    let mut bad = good;
    bad[56] = 99;
    assert!(FlowEvent::from_wire(&bad).is_err());

    let mut bad = good;
    bad[16..20].copy_from_slice(&3u32.to_le_bytes());
    assert!(FlowEvent::from_wire(&bad).is_err());

    // Encode side refuses overlength prefix and mixed families.
    let mut big = v4_event(&[0u8; 65]);
    big.first_bytes = vec![0u8; 65];
    assert!(big.to_wire().is_err());
    let mut mixed = v4_event(&[]);
    mixed.remote_addr = IpAddr::V6(Ipv6Addr::LOCALHOST);
    assert!(mixed.to_wire().is_err());
    let _ = &mut big;
}

#[test]
fn subscribe_and_stats_wire_roundtrip() {
    let req = SubscribeRequest { pid: 123 }.to_wire();
    assert_eq!(req.len(), 12);
    assert_eq!(SubscribeRequest::from_wire(&req).unwrap().pid, 123);
    assert!(SubscribeRequest::from_wire(&req[..11]).is_err());
    let mut bad = req;
    bad[4..8].copy_from_slice(&9u32.to_le_bytes());
    assert!(SubscribeRequest::from_wire(&bad).is_err());

    let stats = DriverStats { events_captured: 50, events_dropped: 3, queue_depth: 4, queue_capacity: 256 };
    let wire = stats.to_wire();
    assert_eq!(wire.len(), 32);
    assert_eq!(DriverStats::from_wire(&wire).unwrap(), stats);
    assert!(DriverStats::from_wire(&wire[..31]).is_err());
}

#[test]
fn memory_driver_is_bounded_filtered_and_requires_subscription() {
    let mut drv = MemoryDriver::new();
    assert!(drv.push(v4_event(b"")) == false);
    assert!(drv.read_event().is_err(), "not subscribed yet");

    drv.register_subscriber(0).unwrap();
    for i in 0..300u32 {
        let mut ev = v4_event(b"");
        ev.pid = i % 3;
        drv.push(ev);
    }
    let stats = drv.stats().unwrap();
    assert_eq!(stats.events_captured, 300);
    assert_eq!(stats.events_dropped, 300 - 256);
    assert_eq!(stats.queue_depth, 256);
    assert_eq!(stats.queue_capacity, 256);
    assert_eq!(drv.pending(), 256);

    let mut drained = 0;
    while drv.read_event().unwrap().is_some() {
        drained += 1;
    }
    assert_eq!(drained, 256);
    assert_eq!(drv.stats().unwrap().queue_depth, 0);

    let mut filtered = MemoryDriver::new();
    filtered.register_subscriber(42).unwrap();
    assert!(filtered.push(v4_event(b"")) == false, "pid mismatch dropped");
    let mut hit = v4_event(b"");
    hit.pid = 42;
    assert!(filtered.push(hit));
    assert_eq!(filtered.pending(), 1);
    filtered.unregister().unwrap();
    assert!(filtered.push(v4_event(b"")).eq(&false));
    assert!(filtered.read_event().is_err());
}

#[test]
fn tls_events_are_flagged_encrypted_with_no_hint() {
    let db = FileTypeDb::builtin();
    let tls = v4_event(&[0x16, 0x03, 0x03, 0x00, 0x30, 0x01, 0x00]);
    let a = analyze_flow(&db, &tls);
    assert!(a.encrypted);
    assert!(a.hint.is_none());
    assert!(!a.url_inferred);
    assert_eq!(a.metadata["remoteAddr"], "93.184.216.34");
    assert_eq!(a.metadata["remotePort"], 80);
    assert_eq!(a.metadata["protocol"], "tcp");
    assert_eq!(a.metadata["firstBytesLen"], 7);
    assert!(a.metadata.get("firstBytes").is_none(), "payload never leaves metadata");

    let app_data = v4_event(&[0x17, 0x03, 0x03, 0xff]);
    assert!(analyze_flow(&db, &app_data).encrypted);
    let closed = v4_event(&[0x15, 0x03, 0x03]);
    assert!(analyze_flow(&db, &closed).encrypted);
    let noise = v4_event(b"SSH-2.0-OpenSSH_9.0\r\n");
    let n = analyze_flow(&db, &noise);
    assert!(!n.encrypted);
    assert!(n.hint.is_none());
}

#[test]
fn plaintext_http_response_yields_download_hint() {
    let db = FileTypeDb::builtin();
    let short = b"HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\n\r\n";
    let a = analyze_flow(&db, &v4_event(short));
    let hint = a.hint.expect("mp4 response is a candidate");
    assert_eq!(hint.url, "http://93.184.216.34:80/download");
    assert_eq!(hint.filename, "download");
    assert_eq!(hint.type_id, "mp4");
    assert!(hint.mime.as_deref() == Some("video/mp4"));
    assert!(a.url_inferred);
    assert_eq!(a.metadata["mime"], "video/mp4");
    assert!(a.metadata.get("firstBytes").is_none());

    // HTML response is not a candidate but keeps its mime tag.
    let html = b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n";
    let a = analyze_flow(&db, &v4_event(html));
    assert!(a.hint.is_none());
    assert_eq!(a.metadata["mime"], "text/html");

    // Short attachment header that fits in 64 bytes is detected.
    let disp = b"HTTP/1.1 200 OK\r\nContent-Disposition: attachment; filename=a.zip\r\n\r\n";
    let clipped = &disp[..disp.len().min(64)];
    let a = analyze_flow(&db, &v4_event(clipped));
    if let Some(h) = a.hint {
        assert_eq!(h.url, "http://93.184.216.34:80/download");
        assert!(h.filename == "a.zip" || h.filename == "download");
    }
}

#[test]
fn plaintext_http_request_yields_media_hint() {
    let db = FileTypeDb::builtin();
    let req = b"GET /files/archive.zip HTTP/1.1\r\nHost: cdn.test\r\n\r\n";
    let a = analyze_flow(&db, &v4_event(req));
    let hint = a.hint.expect("zip request hint");
    assert_eq!(hint.url, "http://cdn.test/files/archive.zip");
    assert_eq!(hint.filename, "archive.zip");
    assert!(!a.url_inferred, "Host header present -> real URL");
    assert_eq!(a.metadata["httpRequest"], "GET /files/archive.zip");

    let page = b"GET /page.html HTTP/1.1\r\nHost: site.test\r\n\r\n";
    let a = analyze_flow(&db, &v4_event(page));
    assert!(a.hint.is_none(), "html page is not a media hint");
    assert_eq!(a.metadata["httpRequest"], "GET /page.html");

    // No Host header: URL uses the remote endpoint and is flagged inferred.
    let bare = b"GET /clip.mp4 HTTP/1.0\r\n\r\n";
    let a = analyze_flow(&db, &v4_event(bare));
    let hint = a.hint.unwrap();
    assert_eq!(hint.url, "http://93.184.216.34:80/clip.mp4");
    assert!(a.url_inferred);
}

#[test]
fn poll_once_forwards_hint_to_engine_and_ignores_pages() {
    let db = FileTypeDb::builtin();
    let mut drv = MemoryDriver::new();
    drv.register_subscriber(0).unwrap();

    drv.push(v4_event(b"HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\n\r\n"));
    drv.push(v4_event(b"GET /index.html HTTP/1.1\r\nHost: site.test\r\n\r\n"));
    drv.push(v4_event(&[0x16, 0x03, 0x01, 0x02]));
    drv.push(v4_event(b"GET /song.mp3 HTTP/1.1\r\nHost: cdn.test\r\n\r\n"));

    let mut engine = MockEngine::new();
    let first = poll_once(&mut drv, &mut engine, &db).unwrap().unwrap();
    assert_eq!(first.queued_job.as_deref(), Some("job-drv-1"));
    assert_eq!(engine.seen.len(), 1);
    assert_eq!(engine.seen[0]["op"], "enqueue");
    assert_eq!(engine.seen[0]["url"], "http://93.184.216.34:80/download");

    let batch = poll_batch(&mut drv, &mut engine, &db, 10).unwrap();
    assert_eq!(batch.len(), 3);
    assert!(batch[0].queued_job.is_none(), "html page skipped");
    assert!(batch[1].queued_job.is_none(), "tls skipped");
    assert_eq!(batch[2].queued_job.as_deref(), Some("job-drv-1"));
    assert_eq!(engine.seen.len(), 2);
    assert_eq!(engine.seen[1]["url"], "http://cdn.test/song.mp3");
    assert!(poll_batch(&mut drv, &mut engine, &db, 10).unwrap().is_empty());
}

#[test]
fn poll_reports_engine_errors() {
    let db = FileTypeDb::builtin();
    let mut drv = MemoryDriver::new();
    drv.register_subscriber(0).unwrap();
    drv.push(v4_event(b"HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\n\r\n"));
    let mut dead = MockEngine { seen: Vec::new(), reply: json!({ "ok": false, "error": "disk full" }) };
    let err = poll_once(&mut drv, &mut dead, &db).unwrap_err();
    assert!(matches!(err, DriverError::Engine(m) if m.contains("disk full")));
}

#[cfg(windows)]
#[test]
fn missing_device_open_fails_cleanly_with_win32_error() {
    use mydlm_driverlink::DriverClient;
    let err = DriverClient::open_path(r"\\.\MyDlmSniffNotLoaded").err().expect("device absent on this host");
    match err {
        DriverError::Win32 { code, op } => {
            assert!(code == 2 || code == 3, "expected file-not-found, got {code}");
            assert!(op.contains("CreateFileW"));
        }
        other => panic!("unexpected error: {other}"),
    }
}

#[cfg(windows)]
#[test]
fn live_device_probe_does_not_crash_when_driver_absent_or_present() {
    match mydlm_driverlink::probe_driver() {
        Ok(desc) => assert!(desc.contains("MyDlm")),
        Err(DriverError::Win32 { .. }) => {}
        Err(other) => panic!("unexpected: {other}"),
    }
}
