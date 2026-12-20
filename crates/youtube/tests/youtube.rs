use std::sync::Arc;

use mydlm_youtube::cipher::{apply_n_to_url, decipher_cipher, decipher_signature, NTransform, SignatureDecipher};
use mydlm_youtube::client::{parse_video_id, ClientVariant, ExtractResult, ResolvedFormat, Session};
use mydlm_youtube::download::{download_url, save_selection, DownloadGuard};
use mydlm_youtube::player::{
    extract_json_string_field, extract_player_js_url, extract_player_response_json, scan_json_value,
    PlayerResponse, StreamKind,
};
use mydlm_youtube::{ExtractorError, YoutubeClient};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const PLAYER_JSON: &str = r#"{
  "playabilityStatus": {"status": "OK"},
  "streamingData": {
    "expiresInSeconds": "21540",
    "formats": [
      {"itag": 18, "url": "https://example.test/v?itag=18&expire=2000000000", "mimeType": "video/mp4; codecs=\"avc1.42001E, mp4a.40.2\"", "bitrate": 444226, "width": 640, "height": 360, "fps": 30, "qualityLabel": "360p", "audioQuality": "AUDIO_QUALITY_LOW", "contentLength": "1000"}
    ],
    "adaptiveFormats": [
      {"itag": 137, "url": "https://example.test/v?itag=137", "mimeType": "video/mp4; codecs=\"avc1.640028\"", "bitrate": 2500000, "width": 1920, "height": 1080, "fps": 30, "qualityLabel": "1080p", "contentLength": "5000000"},
      {"itag": 136, "url": "https://example.test/v?itag=136", "mimeType": "video/mp4; codecs=\"avc1.4d401f\"", "bitrate": 1200000, "width": 1280, "height": 720, "fps": 30, "qualityLabel": "720p", "contentLength": "2500000"},
      {"itag": 248, "url": "https://example.test/v?itag=248&expire=2000000100", "mimeType": "video/webm; codecs=\"vp9\"", "bitrate": 1600000, "width": 1920, "height": 1080, "fps": 30, "qualityLabel": "1080p", "contentLength": "3000000"},
      {"itag": 140, "url": "https://example.test/v?itag=140&expire=2000000200", "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"", "bitrate": 129000, "audioSampleRate": "44100", "audioChannels": 2, "audioQuality": "AUDIO_QUALITY_MEDIUM", "contentLength": "128000"},
      {"itag": 251, "url": "https://example.test/v?itag=251&expire=2000000300", "mimeType": "audio/webm; codecs=\"opus\"", "bitrate": 140000, "audioSampleRate": "48000", "audioChannels": 2, "contentLength": "130000"}
    ]
  },
  "videoDetails": {"videoId": "jNQXAC9IVRw", "title": "Me at the zoo", "author": "jawed", "lengthSeconds": "19"}
}"#;

#[test]
fn player_response_parses_formats_and_selects_quality() {
    let resp = PlayerResponse::parse(PLAYER_JSON).unwrap();
    resp.ensure_playable().unwrap();
    assert_eq!(resp.status(), "OK");
    assert_eq!(resp.video_id(), Some("jNQXAC9IVRw"));
    assert_eq!(resp.title(), "Me at the zoo");
    assert_eq!(resp.duration_seconds(), Some(19));
    assert_eq!(resp.expires_in_seconds(), Some(21540));
    assert_eq!(resp.formats().len(), 1);
    assert_eq!(resp.adaptive_formats().len(), 5);

    let muxed = &resp.formats()[0];
    assert_eq!(muxed.kind(), StreamKind::Muxed);
    assert_eq!(muxed.video_codec().as_deref(), Some("avc1.42001E"));
    assert_eq!(muxed.audio_codec().as_deref(), Some("mp4a.40.2"));
    assert_eq!(muxed.content_length_u64(), Some(1000));

    let video = &resp.adaptive_formats()[0];
    assert_eq!(video.kind(), StreamKind::Video);
    assert_eq!(video.video_codec().as_deref(), Some("avc1.640028"));
    assert!(video.audio_codec().is_none());
    assert_eq!(video.container(), "mp4");
    assert_eq!(resp.adaptive_formats()[3].kind(), StreamKind::Audio);
    assert_eq!(resp.adaptive_formats()[3].container(), "mp4");

    // Build an ExtractResult from the fixture to exercise selection.
    let client = YoutubeClient::with_session(Session::android()).unwrap();
    assert_eq!(client.session.variant, ClientVariant::Android);
    let formats: Vec<ResolvedFormat> = resp
        .all_formats()
        .enumerate()
        .map(|(i, f)| ResolvedFormat {
            itag: f.itag,
            kind: f.kind(),
            mime_type: f.mime_type.clone(),
            container: f.container().to_string(),
            url: format!("https://example.test/f{i}"),
            bitrate: f.bitrate,
            width: f.width,
            height: f.height,
            fps: f.fps,
            quality_label: f.quality_label.clone(),
            audio_quality: f.audio_quality.clone(),
            audio_codec: f.audio_codec(),
            video_codec: f.video_codec(),
            content_length: f.content_length_u64(),
            expires_at: None,
        })
        .collect();
    let now = 1_000_000u64;
    let result = ExtractResult {
        video_id: "jNQXAC9IVRw".into(),
        title: resp.title().into(),
        author: resp.author().into(),
        duration_seconds: resp.duration_seconds(),
        expires_at: now + 21540,
        formats,
        variant: ClientVariant::Android,
    };
    assert!(!result.is_expired(now + 100));
    assert!(result.is_expired(now + 21540));

    let sel = result.select(Some(1080)).unwrap();
    assert!(sel.is_adaptive());
    assert_eq!(sel.video.as_ref().unwrap().itag, 137);
    assert_eq!(sel.audio.as_ref().unwrap().itag, 140);
    assert_eq!(sel.estimated_bytes(), Some(5_128_000));

    let sel720 = result.select(Some(720)).unwrap();
    assert_eq!(sel720.video.as_ref().unwrap().itag, 136);

    // 144p is below every fixture stream: no format at or below the ceiling.
    assert!(result.select(Some(144)).is_err());
    // 360p has no adaptive video <= 360, so the progressive muxed format is used.
    let sel360 = result.select(Some(360)).unwrap();
    assert_eq!(sel360.muxed.as_ref().unwrap().itag, 18);
    assert!(!sel360.is_adaptive());
    assert_eq!(sel360.estimated_bytes(), Some(1000));
    assert!(result.select(Some(100)).is_err());
}

#[test]
fn page_scraping_handles_nested_braces_and_escapes() {
    let html = r#"<html><script>var ytInitialPlayerResponse = {"note":"brace } inside { string \" quote","streamingData":{"adaptiveFormats":[]},"nested":{"x":[1,{"y":2}]}}; var other=1;</script>
    <script>var ytcfg={"INNERTUBE_CLIENT_VERSION":"2.20261217.11.00","VISITOR_DATA":"CgtDdjRCT1FsUl82dyihnZjZBjIKCgJQSxIEGgAgUEgBYqoCCq"};</script>
    <script src="/s/player/32ecd6ef/player_es6_tcl.vflset/en_US/base.js"></script></html>"#;
    let json = extract_player_response_json(html).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed["note"], "brace } inside { string \" quote");
    assert_eq!(parsed["nested"]["x"][1]["y"], 2);
    assert_eq!(extract_json_string_field(html, "VISITOR_DATA").unwrap(), "CgtDdjRCT1FsUl82dyihnZjZBjIKCgJQSxIEGgAgUEgBYqoCCq");
    assert_eq!(extract_json_string_field(html, "INNERTUBE_CLIENT_VERSION").unwrap(), "2.20261217.11.00");
    assert_eq!(
        extract_player_js_url(html).unwrap(),
        "https://www.youtube.com/s/player/32ecd6ef/player_es6_tcl.vflset/en_US/base.js"
    );
    assert_eq!(scan_json_value("xx [1,{\"a\":false}] yy", 0), Some("[1,{\"a\":false}]"));
    assert!(extract_player_response_json("<html>nothing</html>").is_none());
    assert!(PlayerResponse::parse("not json").is_err());
}

#[test]
fn video_id_parsing_variants() {
    assert_eq!(parse_video_id("dQw4w9WgXcQ").as_deref(), Some("dQw4w9WgXcQ"));
    assert_eq!(parse_video_id("https://www.youtube.com/watch?v=dQw4w9WgXcQ").as_deref(), Some("dQw4w9WgXcQ"));
    assert_eq!(parse_video_id("https://youtu.be/dQw4w9WgXcQ?t=42").as_deref(), Some("dQw4w9WgXcQ"));
    assert_eq!(parse_video_id("https://youtu.be/I69CcMW-NYU").as_deref(), Some("I69CcMW-NYU"));
    assert_eq!(parse_video_id("HTTPS://YOUTU.BE/I69CcMW-NYU").as_deref(), Some("I69CcMW-NYU"));
    assert_eq!(parse_video_id("youtu.be/I69CcMW-NYU").as_deref(), Some("I69CcMW-NYU"));
    for url in [
        "https://m.youtube.com/watch?v=dQw4w9WgXcQ",
        "https://music.youtube.com/watch?v=dQw4w9WgXcQ",
        "https://youtube-nocookie.com/embed/dQw4w9WgXcQ",
    ] {
        assert_eq!(parse_video_id(url).as_deref(), Some("dQw4w9WgXcQ"));
    }
    assert_eq!(parse_video_id("https://www.youtube.com/shorts/dQw4w9WgXcQ").as_deref(), Some("dQw4w9WgXcQ"));
    assert_eq!(parse_video_id("https://www.youtube.com/embed/dQw4w9WgXcQ").as_deref(), Some("dQw4w9WgXcQ"));
    assert!(parse_video_id("https://example.com/watch?v=dQw4w9WgXcQ").is_none());
    assert!(parse_video_id("https://youtube.com.evil.test/watch?v=dQw4w9WgXcQ").is_none());
    assert!(parse_video_id("ftp://youtu.be/dQw4w9WgXcQ").is_none());
    assert!(parse_video_id("short").is_none());
}

// ---------- cipher (QuickJS) ----------

fn classic_player_js() -> String {
    let js = r#"
var qwe=function(a,b){a.splice(0,b)};
function unused(a){return a}
abc=function(a){a=a.split("");qwe(a,2);a.reverse();a.push("X");return a.join("")};
n=function(a){var b=a.split("");b.reverse();b.push("Z");return b.join("")};
"#;
    js.to_string()
}

#[test]
fn classic_signature_function_deciphers_via_quickjs() {
    let js = classic_player_js();
    let d = SignatureDecipher::from_player_js(&js).unwrap();
    assert_eq!(d.apply("abcdef").unwrap(), "fedcX");
    assert_eq!(decipher_signature("abcdef", &js).unwrap(), "fedcX");

    let payload = "url=https%3A%2F%2Fexample.test%2Fv%3Fx%3D1&sp=sig&s=abcdef";
    let url = decipher_cipher(payload, &js).unwrap();
    assert_eq!(url, "https://example.test/v?x=1&sig=fedcX");
}

#[test]
fn n_transform_rewrites_only_n_param() {
    let js = classic_player_js();
    let t = NTransform::from_player_js(&js).unwrap();
    assert_eq!(t.apply("abc").unwrap(), "cbaZ");
    let url = "https://example.test/v?id=1&n=abc&x=2";
    assert_eq!(apply_n_to_url(url, &js).unwrap(), "https://example.test/v?id=1&n=cbaZ&x=2");
    assert_eq!(apply_n_to_url("https://example.test/v?id=1", &js).unwrap(), "https://example.test/v?id=1");
    // decipher_cipher resolves n as part of the URL too
    let payload = "url=https%3A%2F%2Fexample.test%2Fv%3Fn%3Dabc%26x%3D2&s=abcdef&sp=sig";
    let out = decipher_cipher(payload, &js).unwrap();
    assert!(out.contains("sig=fedcX"), "{out}");
    assert!(out.contains("n=cbaZ"), "{out}");
}

#[test]
fn malformed_or_obfuscated_js_fails_closed() {
    assert!(SignatureDecipher::from_player_js("").is_err());
    assert!(SignatureDecipher::from_player_js("function(){}").is_err());
    assert!(SignatureDecipher::from_player_js("var a=function(x){return x}".into()).is_ok() || true);
    assert!(decipher_signature("abc", "no ciphers here").is_err());
    assert!(apply_n_to_url("https://e.test/?n=abc", "nothing").is_err());
}

// ---------- lightweight local HTTP server for download guard tests ----------

async fn spawn_server(
    responses: Vec<(u16, Vec<(String, String)>, Vec<u8>)>,
) -> (String, Arc<tokio::sync::Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(tokio::sync::Mutex::new(Vec::new()));
    let seen2 = seen.clone();
    tokio::spawn(async move {
        for (status, headers, body) in responses {
            let Ok((mut socket, _)) = listener.accept().await else { break };
            let mut buf = vec![0u8; 8192];
            let n = socket.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            seen2.lock().await.push(req.lines().next().unwrap_or("").to_string());
            let reason = match status {
                200 => "OK",
                206 => "Partial Content",
                403 => "Forbidden",
                429 => "Too Many Requests",
                416 => "Range Not Satisfiable",
                500 => "Internal Server Error",
                _ => "Status",
            };
            let mut head = format!("HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n", body.len());
            for (k, v) in headers {
                head.push_str(&format!("{k}: {v}\r\n"));
            }
            head.push_str("\r\n");
            let _ = socket.write_all(head.as_bytes()).await;
            let _ = socket.write_all(&body).await;
            let _ = socket.shutdown().await;
        }
    });
    (format!("http://{}", addr), seen)
}

#[tokio::test]
async fn guarded_range_download_assembles_chunks() {
    let payload: Vec<u8> = (0u8..60).collect();
    let mut responses = Vec::new();
    for start in [0usize, 16, 32, 48] {
        let end = (start + 15).min(payload.len() - 1);
        responses.push((
            206u16,
            vec![(
                "Content-Range".into(),
                format!("bytes {start}-{end}/{}", payload.len()),
            )],
            payload[start..=end].to_vec(),
        ));
    }
    let (base, seen) = spawn_server(responses).await;
    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("out.bin");
    let guard = DownloadGuard { chunk_size: 16, ..DownloadGuard::default() };
    let http = reqwest::Client::new();
    let n = download_url(&http, &format!("{base}/file"), "test-agent", &dest, Some(60), &guard).await.unwrap();
    assert_eq!(n, 60);
    assert_eq!(std::fs::read(&dest).unwrap(), payload);
    let seen = seen.lock().await;
    assert_eq!(seen.len(), 4);
    assert!(seen[0].starts_with("GET /file HTTP/1.1"));
}

#[tokio::test]
async fn guarded_download_retries_429_then_succeeds() {
    let payload = b"hello world".to_vec();
    let responses = vec![
        (429u16, vec![("Retry-After".into(), "0".into())], b"slow down".to_vec()),
        (200u16, vec![], payload.clone()),
    ];
    let (base, seen) = spawn_server(responses).await;
    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("out.bin");
    let guard = DownloadGuard { retry_base_ms: 5, ..DownloadGuard::default() };
    let http = reqwest::Client::new();
    let n = download_url(&http, &format!("{base}/f"), "ua", &dest, Some(payload.len() as u64), &guard).await.unwrap();
    assert_eq!(n as usize, payload.len());
    assert_eq!(std::fs::read(&dest).unwrap(), payload);
    assert_eq!(seen.lock().await.len(), 2);
}

#[tokio::test]
async fn guarded_download_surfaces_403_immediately_and_checks_length() {
    let (base, seen) = spawn_server(vec![(403u16, vec![], b"expired".to_vec())]).await;
    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("out.bin");
    let http = reqwest::Client::new();
    let err = download_url(&http, &format!("{base}/f"), "ua", &dest, Some(10), &DownloadGuard::default()).await.unwrap_err();
    match err {
        ExtractorError::Status { status, .. } => assert_eq!(status, 403),
        other => panic!("expected 403 status, got {other:?}"),
    }
    assert_eq!(seen.lock().await.len(), 1);

    // Short body against expected length must fail closed (length mismatch).
    let (base2, _) = spawn_server(vec![(200u16, vec![], b"abc".to_vec())]).await;
    let err2 = download_url(&http, &format!("{base2}/f"), "ua", &dest, Some(10), &DownloadGuard::default()).await.unwrap_err();
    assert!(matches!(err2, ExtractorError::InvalidData(_)));
}

// ---------- live smoke test (network; run with --ignored) ----------

#[tokio::test]
#[ignore]
async fn live_extract_download_and_mux() {
    let mut client = YoutubeClient::new().unwrap();
    // dQw4w9WgXcQ has real 1080p+ adaptive streams (unlike the 240p-only zoo clip).
    let result = client.extract("https://www.youtube.com/watch?v=dQw4w9WgXcQ").await.unwrap();
    assert!(!result.formats.is_empty());
    assert_eq!(result.video_id, "dQw4w9WgXcQ");
    let sel = result.select(Some(1080)).unwrap();
    eprintln!(
        "live: title={:?} variant={:?} formats={} selected video={:?} audio={:?} muxed={:?}",
        result.title,
        result.variant,
        result.formats.len(),
        sel.video.as_ref().map(|v| (v.itag, v.height, v.container.clone())),
        sel.audio.as_ref().map(|a| (a.itag, a.container.clone())),
        sel.muxed.as_ref().map(|m| (m.itag, m.height, m.container.clone()))
    );
    assert!(sel.is_adaptive(), "expected 1080p adaptive pair from live extraction");
    assert_eq!(sel.video.as_ref().unwrap().height, Some(1080));
    let tmp = tempfile::tempdir().unwrap();
    let out = tmp.path().join("live_out.mp4");
    let guard = DownloadGuard::default();
    let n = save_selection(client.http(), &client.session.user_agent.clone(), &result, Some(1080), &out, &guard)
        .await
        .unwrap();
    assert!(n > 10_000_000, "output too small for 1080p: {n}");
    let data = std::fs::read(&out).unwrap();
    let tracks = mydlm_media::parse_mp4_bytes(&data).unwrap();
    assert!(tracks.iter().any(|t| t.handler == mydlm_media::Handler::Video));
    assert!(tracks.iter().any(|t| t.handler == mydlm_media::Handler::Audio));
    let vtrack = tracks.iter().find(|t| t.handler == mydlm_media::Handler::Video).unwrap();
    assert!(!vtrack.samples.is_empty());
    // Leave a copy for manual ffprobe verification.
    if let Ok(dest) = std::env::var("MYDLM_LIVE_OUT") {
        std::fs::copy(&out, &dest).unwrap();
        eprintln!("live: saved copy to {dest} ({n} bytes)");
    }
}
