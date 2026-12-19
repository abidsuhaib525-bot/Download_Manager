use std::collections::BTreeMap;
use std::path::Path;

use mydlm_bridge::handler;
use mydlm_bridge::hook::{
    ffi_handle_response_with, ffi_handle_url_with, MyDlmBridge_HandleResponse,
    MyDlmBridge_HandleUrl, FFI_ERR_ARGS, FFI_ERR_BAD_URL, FFI_ERR_STRING,
};
use mydlm_bridge::registry;
use mydlm_bridge::request::BridgeRequest;
use mydlm_bridge::router::{self, UriOutcome};
use mydlm_bridge::toolbar::{self, ToolbarCommand};
use mydlm_bridge::uri::{self, MydlmUri, UriAction};
use mydlm_bridge::BridgeError;
use mydlm_classify::FileTypeDb;
use mydlm_host::handler::EngineLink;
use mydlm_netmon::HttpResponseInfo;
use serde_json::{json, Value};

struct MockEngine {
    seen: Vec<Value>,
    reply: Value,
}

impl MockEngine {
    fn new() -> Self {
        Self { seen: Vec::new(), reply: json!({ "ok": true, "id": "job-mock-1" }) }
    }

    fn with_reply(reply: Value) -> Self {
        Self { seen: Vec::new(), reply }
    }
}

impl EngineLink for MockEngine {
    fn request(&mut self, req: &Value) -> Result<Value, String> {
        self.seen.push(req.clone());
        Ok(self.reply.clone())
    }
}

fn resp(status: u16, headers: &[(&str, &str)], len: Option<u64>) -> HttpResponseInfo {
    HttpResponseInfo {
        status,
        reason: "OK".into(),
        headers: headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        content_length: len,
    }
}

fn has_header(req: &Value, name: &str, value: &str) -> bool {
    req.get("headers")
        .and_then(|h| h.get(name))
        .and_then(Value::as_str)
        .map(|v| v == value)
        .unwrap_or(false)
}

#[test]
fn uri_parse_download_and_roundtrip() {
    let raw = "mydlm://download?url=https%3A%2F%2Fcdn.test%2Fvideo.mp4%3Fa%3D1%26b%3D2&referer=https%3A%2F%2Fsite.test%2Fpage&destination=C%3A%5CUsers%5Cme%5CDownloads%5Cv.mp4&cookie=SID%3Dabc&userAgent=TestUA%2F1&h.x-custom=hello%20world";
    let parsed = MydlmUri::parse(raw).unwrap();
    assert_eq!(parsed.action, UriAction::Download);
    assert_eq!(parsed.params.get("url").unwrap(), "https://cdn.test/video.mp4?a=1&b=2");
    assert_eq!(parsed.params.get("referer").unwrap(), "https://site.test/page");
    assert_eq!(parsed.params.get("destination").unwrap(), r"C:\Users\me\Downloads\v.mp4");
    assert_eq!(parsed.params.get("cookie").unwrap(), "SID=abc");
    assert_eq!(parsed.params.get("useragent").unwrap(), "TestUA/1");
    assert_eq!(parsed.params.get("h.x-custom").unwrap(), "hello world");

    let formatted = parsed.format();
    assert!(formatted.starts_with("mydlm://download?"));
    let reparsed = MydlmUri::parse(&formatted).unwrap();
    assert_eq!(reparsed, parsed);

    // Case-insensitive scheme/action, optional slashes, fragment ignored.
    let alt = MydlmUri::parse("MyDlm://Download?URL=https://cdn.test/x.mp4#frag").unwrap();
    assert_eq!(alt.action, UriAction::Download);
    assert_eq!(alt.params.get("url").unwrap(), "https://cdn.test/x.mp4");

    // Literal plus in a URL is not a space; last duplicate wins.
    let plus = MydlmUri::parse("mydlm://download?url=https://cdn.test/a+b.mp4").unwrap();
    assert_eq!(plus.params.get("url").unwrap(), "https://cdn.test/a+b.mp4");
    let dup = MydlmUri::parse("mydlm://download?url=https://a.test/1&url=https://b.test/2").unwrap();
    assert_eq!(dup.params.get("url").unwrap(), "https://b.test/2");

    let ping = MydlmUri::parse("mydlm://ping").unwrap();
    assert_eq!(ping.action, UriAction::Ping);
    assert!(ping.params.is_empty());
    assert_eq!(ping.format(), "mydlm://ping");
}

#[test]
fn uri_rejects_malformed_input() {
    assert!(matches!(MydlmUri::parse("https://cdn.test/x.mp4"), Err(BridgeError::Uri(_))));
    assert!(matches!(MydlmUri::parse("mydlm://nope"), Err(BridgeError::Uri(_))));
    assert!(MydlmUri::parse("").is_err());
    assert!(MydlmUri::parse("mydlm://download?url=https://x.test/%zz").is_err());
    assert!(MydlmUri::parse("mydlm://download?url=https://x.test/%2").is_err());
    assert!(MydlmUri::parse("mydlm://download?url=https://x.test/a%0d%0aX:1").is_err());
    assert!(MydlmUri::parse("mydlm://download?=value").is_err());
    let too_many: String = (0..40).map(|i| format!("k{i}=v")).collect::<Vec<_>>().join("&");
    assert!(MydlmUri::parse(&format!("mydlm://download?{too_many}")).is_err());
    let huge = format!("mydlm://download?url=https://x.test/{}", "a".repeat(9000));
    assert!(MydlmUri::parse(&huge).is_err());

    // Parses fine but conversion rejects bad target URLs / missing url.
    for raw in [
        "mydlm://download?url=ftp%3A%2F%2Fx.test%2Fa.mp4",
        "mydlm://download?url=javascript%3Aalert(1)",
        "mydlm://download?url=",
        "mydlm://download",
        "mydlm://download?destination=C%3A%5Cx.mp4",
        "mydlm://ping?url=https%3A%2F%2Fcdn.test%2Fa.mp4",
    ] {
        let parsed = MydlmUri::parse(raw).unwrap();
        assert!(BridgeRequest::from_uri(&parsed).is_err(), "should reject {raw}");
    }
}

#[test]
fn request_from_uri_builds_headers_and_rejects_bad_ones() {
    let raw = "mydlm://download?url=https%3A%2F%2Fcdn.test%2Fmovie.mp4&referer=https%3A%2F%2Fsite.test%2Fpage&destination=C%3A%5CUsers%5Cme%5CDownloads%5Cmovie.mp4&cookie=SID%3Dabc%3B+HSID%3Ddef&userAgent=Mozilla%2F5.0&h.x-token=abc";
    // '%3B+' decodes to '; ' because '+' is a literal plus: use %20 instead here.
    let raw = raw.replace("%3B+", "%3B%20");
    let parsed = MydlmUri::parse(&raw).unwrap();
    let req = BridgeRequest::from_uri(&parsed).unwrap();
    assert_eq!(req.url, "https://cdn.test/movie.mp4");
    assert_eq!(req.destination.as_deref(), Some(r"C:\Users\me\Downloads\movie.mp4"));
    assert_eq!(req.headers.get("Referer").map(String::as_str), Some("https://site.test/page"));
    assert_eq!(req.headers.get("Cookie").map(String::as_str), Some("SID=abc; HSID=def"));
    assert_eq!(req.headers.get("User-Agent").map(String::as_str), Some("Mozilla/5.0"));
    assert_eq!(req.headers.get("x-token").map(String::as_str), Some("abc"));

    for bad in [
        "mydlm://download?url=https%3A%2F%2Fcdn.test%2Fa.mp4&h.host=evil.test",
        "mydlm://download?url=https%3A%2F%2Fcdn.test%2Fa.mp4&h.content-length=5",
        "mydlm://download?url=https%3A%2F%2Fcdn.test%2Fa.mp4&h.bad%20name=x",
        "mydlm://download?url=https%3A%2F%2Fcdn.test%2Fa.mp4&referer=not-a-url",
        "mydlm://download?url=https%3A%2F%2Fcdn.test%2Fa.mp4&destination=C%3A%5Ca%22b.mp4",
    ] {
        let parsed = MydlmUri::parse(bad).unwrap();
        assert!(BridgeRequest::from_uri(&parsed).is_err(), "should reject {bad}");
    }

    assert!(BridgeRequest::new("file:///c:/x.exe").is_err());
    assert!(BridgeRequest::new("https://").is_err());
    assert!(BridgeRequest::new("https://cdn.test/a.mp4").unwrap().with_referer(Some("chrome://x")).is_err());
}

#[test]
fn route_uri_download_forwards_enqueue_request() {
    let mut engine = MockEngine::new();
    let raw = "mydlm://download?url=https%3A%2F%2Fcdn.test%2Fmovie.mp4&referer=https%3A%2F%2Fsite.test%2F&destination=C%3A%5Ctmp%5Cmovie.mp4&cookie=SID%3D1&h.x-token=abc";
    let out = router::route_uri(&mut engine, raw).unwrap();
    assert_eq!(out, UriOutcome::Queued("job-mock-1".into()));
    assert_eq!(engine.seen.len(), 1);
    let sent = &engine.seen[0];
    assert_eq!(sent["op"], "enqueue");
    assert_eq!(sent["url"], "https://cdn.test/movie.mp4");
    assert_eq!(sent["destination"], r"C:\tmp\movie.mp4");
    assert!(has_header(sent, "Referer", "https://site.test/"));
    assert!(has_header(sent, "Cookie", "SID=1"));
    assert!(has_header(sent, "x-token", "abc"));
}

#[test]
fn route_uri_ping_and_engine_rejection() {
    let mut ok = MockEngine::new();
    assert_eq!(router::route_uri(&mut ok, "mydlm://ping").unwrap(), UriOutcome::Pong);
    assert_eq!(ok.seen[0], json!({ "op": "ping" }));

    let mut refusing = MockEngine::with_reply(json!({ "ok": false, "error": "disk full" }));
    let err = router::route_uri(&mut refusing, "mydlm://download?url=https%3A%2F%2Fcdn.test%2Fa.bin").unwrap_err();
    assert!(matches!(&err, BridgeError::Engine(m) if m == "disk full"));

    let mut dead = MockEngine::with_reply(json!({ "ok": false, "error": "dead" }));
    assert!(matches!(router::ping(&mut dead), Err(BridgeError::Engine(m)) if m == "dead"));

    let mut bad_id = MockEngine::with_reply(json!({ "ok": true }));
    assert!(matches!(router::handle_url(&mut bad_id, "https://cdn.test/a.mp4", None), Err(BridgeError::Engine(_))));
}

#[test]
fn handle_url_validates_and_forwards_referer() {
    let mut engine = MockEngine::new();
    assert!(router::handle_url(&mut engine, "javascript:alert(1)", None).is_err());
    assert!(router::handle_url(&mut engine, "ftp://cdn.test/a.mp4", None).is_err());
    assert!(engine.seen.is_empty());

    let id = router::handle_url(&mut engine, "https://cdn.test/a.mp4", Some("https://site.test/p")).unwrap();
    assert_eq!(id, "job-mock-1");
    assert_eq!(engine.seen[0]["op"], "enqueue");
    assert_eq!(engine.seen[0]["url"], "https://cdn.test/a.mp4");
    assert!(has_header(&engine.seen[0], "Referer", "https://site.test/p"));
    assert!(engine.seen[0].get("destination").is_none());
}

#[test]
fn content_response_routes_downloads_only() {
    let db = FileTypeDb::builtin();
    let mut engine = MockEngine::new();

    let mp4 = resp(200, &[("Content-Type", "video/mp4"), ("Content-Length", "4096")], Some(4096));
    let got = router::route_response(&mut engine, &db, "https://cdn.test/movie.mp4", &mp4, Some("https://site.test/")).unwrap();
    assert_eq!(got.as_deref(), Some("job-mock-1"));
    assert_eq!(engine.seen[0]["url"], "https://cdn.test/movie.mp4");
    assert!(has_header(&engine.seen[0], "Referer", "https://site.test/"));

    let html = resp(200, &[("Content-Type", "text/html; charset=utf-8")], None);
    assert_eq!(router::route_response(&mut engine, &db, "https://site.test/page", &html, None).unwrap(), None);
    assert_eq!(engine.seen.len(), 1);

    let attach = resp(
        200,
        &[("Content-Type", "application/octet-stream"), ("Content-Disposition", "attachment; filename=\"report.bin\"")],
        Some(10),
    );
    let got = router::route_response(&mut engine, &db, "https://site.test/get?id=7", &attach, None).unwrap();
    assert!(got.is_some());
    assert_eq!(engine.seen[1]["url"], "https://site.test/get?id=7");

    let missing = resp(404, &[("Content-Type", "video/mp4")], None);
    assert_eq!(router::route_response(&mut engine, &db, "https://cdn.test/movie.mp4", &missing, None).unwrap(), None);

    // Header-flavoured entry used by the hook DLL and IE events.
    let got = router::route_headers(&mut engine, &db, "https://site.test/get?id=8", Some("https://site.test/"), Some("application/octet-stream"), Some("attachment; filename=\"song.mp3\""), Some(123)).unwrap();
    assert!(got.is_some());
    assert_eq!(engine.seen[2]["url"], "https://site.test/get?id=8");
    assert_eq!(router::route_headers(&mut engine, &db, "https://site.test/page", None, Some("text/html"), None, None).unwrap(), None);
    assert_eq!(engine.seen.len(), 3);
}

#[test]
fn toolbar_download_and_grab() {
    let db = FileTypeDb::builtin();
    let mut engine = MockEngine::new();

    let out = toolbar::route_toolbar(
        &mut engine,
        &db,
        &ToolbarCommand::Download {
            url: "https://cdn.test/movie.mp4".into(),
            referer: Some("https://site.test/".into()),
        },
    )
    .unwrap();
    assert_eq!(out.job_ids, vec!["job-mock-1".to_string()]);
    assert_eq!(out.skipped, 0);
    assert_eq!(engine.seen.len(), 1);
    assert_eq!(engine.seen[0]["url"], "https://cdn.test/movie.mp4");
    assert!(has_header(&engine.seen[0], "Referer", "https://site.test/"));

    let html = r#"
        <html><body>
          <a href="/files/song.mp3">song</a>
          <a href="/page.html">page</a>
          <video src="https://cdn.test/movie.mp4"></video>
          <a href="https://site.test/archive.zip">archive</a>
        </body></html>
    "#;
    let mut engine = MockEngine::new();
    let out = toolbar::route_toolbar(
        &mut engine,
        &db,
        &ToolbarCommand::Grab { page_url: "https://site.test/page".into(), html: html.into() },
    )
    .unwrap();
    assert_eq!(out.job_ids.len(), 3, "mp3 + mp4 + zip");
    assert_eq!(out.skipped, 0);
    assert_eq!(engine.seen.len(), 3);
    let urls: Vec<&str> = engine.seen.iter().map(|r| r["url"].as_str().unwrap()).collect();
    assert!(urls.contains(&"https://site.test/files/song.mp3"));
    assert!(urls.contains(&"https://cdn.test/movie.mp4"));
    assert!(urls.contains(&"https://site.test/archive.zip"));
    assert!(engine.seen.iter().all(|r| has_header(r, "Referer", "https://site.test/page")));

    // No media links -> nothing enqueued.
    let mut engine = MockEngine::new();
    let out = toolbar::route_toolbar(
        &mut engine,
        &db,
        &ToolbarCommand::Grab { page_url: "https://site.test/".into(), html: "<html><body><a href=\"/about\">x</a></body></html>".into() },
    )
    .unwrap();
    assert!(out.job_ids.is_empty());
    assert!(engine.seen.is_empty());
}

#[test]
fn protocol_handler_args() {
    let mut engine = MockEngine::new();
    let args = |s: &str| vec![s.to_string()];

    let ping = handler::run_args_with(&mut engine, &args("mydlm://ping"));
    assert_eq!(ping.exit_code, 0);
    let v: Value = serde_json::from_str(&ping.output).unwrap();
    assert_eq!(v, json!({ "ok": true, "pong": true }));

    let dl = handler::run_args_with(&mut engine, &args("mydlm://download?url=https%3A%2F%2Fcdn.test%2Fa.zip"));
    assert_eq!(dl.exit_code, 0);
    let v: Value = serde_json::from_str(&dl.output).unwrap();
    assert_eq!(v, json!({ "ok": true, "jobId": "job-mock-1" }));
    assert_eq!(engine.seen[1]["url"], "https://cdn.test/a.zip");

    let bare = handler::run_args_with(&mut engine, &args("https://cdn.test/b.mp4"));
    assert_eq!(bare.exit_code, 0);
    assert_eq!(engine.seen[2]["url"], "https://cdn.test/b.mp4");

    let empty = handler::run_args_with(&mut engine, &[]);
    assert_eq!(empty.exit_code, 2);
    let v: Value = serde_json::from_str(&empty.output).unwrap();
    assert_eq!(v["ok"], false);

    let bad = handler::run_args_with(&mut engine, &args("mydlm://nope"));
    assert_eq!(bad.exit_code, 1);
    let v: Value = serde_json::from_str(&bad.output).unwrap();
    assert_eq!(v["ok"], false);
    assert!(v["error"].as_str().unwrap().contains("unknown mydlm action"));
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn read_out(buf: &[u16]) -> String {
    let end = buf.iter().position(|&u| u == 0).unwrap_or(buf.len());
    String::from_utf16(&buf[..end]).unwrap()
}

#[test]
fn ffi_exports_reject_bad_arguments_without_touching_the_engine() {
    // Null url -> argument error, no crash.
    let mut out = vec![0u16; 64];
    let code = MyDlmBridge_HandleUrl(std::ptr::null(), std::ptr::null(), out.as_mut_ptr(), out.len() as u32);
    assert_eq!(code, FFI_ERR_ARGS);
    assert_eq!(read_out(&out), "invalid url argument");

    let code = MyDlmBridge_HandleResponse(
        std::ptr::null(),
        std::ptr::null(),
        std::ptr::null(),
        -1,
        std::ptr::null(),
        std::ptr::null_mut(),
        0,
    );
    assert_eq!(code, FFI_ERR_ARGS);

    // Non-http url -> bad url error code, message written as UTF-16.
    let bad = wide("ftp://cdn.test/a.mp4");
    let mut out = vec![0u16; 128];
    let code = MyDlmBridge_HandleUrl(bad.as_ptr(), std::ptr::null(), out.as_mut_ptr(), out.len() as u32);
    assert_eq!(code, FFI_ERR_BAD_URL);
    assert!(read_out(&out).contains("http/https"));

    // Small output buffer truncates cleanly and still NUL-terminates.
    let mut small = vec![0x00AAu16; 8];
    let code = MyDlmBridge_HandleUrl(bad.as_ptr(), std::ptr::null(), small.as_mut_ptr(), small.len() as u32);
    assert_eq!(code, FFI_ERR_BAD_URL);
    assert_eq!(small[7], 0);
    let text = read_out(&small);
    assert_eq!(text.encode_utf16().count(), 7);
    assert!(read_out(&out).starts_with(&text));

    // Unterminated UTF-16 buffer past the internal bound -> string error.
    let unterminated = vec![0x0041u16; 4097];
    let mut out = vec![0u16; 64];
    let code = MyDlmBridge_HandleUrl(unterminated.as_ptr(), std::ptr::null(), out.as_mut_ptr(), out.len() as u32);
    assert_eq!(code, FFI_ERR_STRING);
    assert_eq!(read_out(&out), "invalid url argument");

    // Bad referer is rejected before the pipe is touched.
    let good = wide("https://cdn.test/a.mp4");
    let bad_ref = wide("chrome://settings");
    let code = MyDlmBridge_HandleUrl(good.as_ptr(), bad_ref.as_ptr(), out.as_mut_ptr(), out.len() as u32);
    assert_eq!(code, FFI_ERR_BAD_URL);

    let bad_resp = wide("file:///c:/x.mp4");
    let code = MyDlmBridge_HandleResponse(
        bad_resp.as_ptr(),
        std::ptr::null(),
        std::ptr::null(),
        -1,
        std::ptr::null(),
        out.as_mut_ptr(),
        out.len() as u32,
    );
    assert_eq!(code, FFI_ERR_BAD_URL);
}

#[test]
fn ffi_safe_layer_routes_through_mock_engine() {
    let db = FileTypeDb::builtin();
    let mut engine = MockEngine::new();

    let job = ffi_handle_url_with(&mut engine, "https://cdn.test/movie.mp4", Some("https://site.test/")).unwrap();
    assert_eq!(job, "job-mock-1");
    assert_eq!(engine.seen[0]["op"], "enqueue");
    assert!(has_header(&engine.seen[0], "Referer", "https://site.test/"));
    assert!(ffi_handle_url_with(&mut engine, "ftp://x.test/a", None).is_err());

    let job = ffi_handle_response_with(
        &mut engine,
        &db,
        "https://cdn.test/movie.mp4",
        Some("video/mp4"),
        None,
        Some(2048),
        Some("https://site.test/"),
    )
    .unwrap();
    assert_eq!(job.as_deref(), Some("job-mock-1"));
    assert_eq!(engine.seen[1]["url"], "https://cdn.test/movie.mp4");

    let skipped = ffi_handle_response_with(
        &mut engine,
        &db,
        "https://site.test/page",
        Some("text/html"),
        None,
        None,
        None,
    )
    .unwrap();
    assert_eq!(skipped, None);
    assert_eq!(engine.seen.len(), 2);
}

#[cfg(windows)]
#[test]
fn registry_protocol_helpers_under_scratch_key() {
    let root = format!(r"Software\MyDLM\BridgeTestRegistry-{}", std::process::id());
    let _ = registry::unregister_protocol_at(&root);
    registry::register_protocol_at(&root, Path::new(r"C:\MyDLM\mydlm-protocol.exe")).unwrap();
    assert_eq!(
        registry::query_protocol_command_at(&root).unwrap().as_deref(),
        Some(r#""C:\MyDLM\mydlm-protocol.exe" "%1""#)
    );
    assert!(registry::reg_key_exists(registry::HIVE_CURRENT_USER, &root).unwrap());
    registry::unregister_protocol_at(&root).unwrap();
    assert!(!registry::reg_key_exists(registry::HIVE_CURRENT_USER, &root).unwrap());
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bridge_routes_through_live_engine_named_pipe() {
    use mydlm_engine::{Engine, EngineConfig};

    let tmp = tempfile::tempdir().unwrap();
    let engine = Engine::new(EngineConfig {
        download_dir: tmp.path().join("downloads"),
        state_dir: tmp.path().join("state"),
        concurrency: 1,
        segments: 2,
        proxy: None,
        speed_limit_bps: None,
    })
    .unwrap();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let pipe_name = format!(r"\\.\pipe\mydlm-bridge-test-{nanos}");
    let srv_pipe = pipe_name.clone();
    let server = tokio::spawn(async move {
        let _ = mydlm_engine::ipc::serve(engine, &srv_pipe).await;
    });

    let mut pipe = mydlm_host::EnginePipe::connect_with_retry(
        &pipe_name,
        80,
        std::time::Duration::from_millis(50),
    )
    .unwrap();

    assert_eq!(router::route_uri(&mut pipe, "mydlm://ping").unwrap(), UriOutcome::Pong);

    let dest = tmp.path().join("movie.mp4");
    let dest_str = dest.to_string_lossy().to_string();
    let uri = format!(
        "mydlm://download?url={}&destination={}&referer={}&h.x-token=abc",
        uri::percent_encode("https://cdn.test/movie.mp4"),
        uri::percent_encode(&dest_str),
        uri::percent_encode("https://site.test/page"),
    );
    let out = router::route_uri(&mut pipe, &uri).unwrap();
    let UriOutcome::Queued(job_id) = out else { panic!("expected queued job") };

    let list = pipe.request(&json!({ "op": "list" })).unwrap();
    assert_eq!(list["ok"], true);
    let jobs = list["jobs"].as_array().unwrap();
    let job = jobs.iter().find(|j| j["id"] == job_id).expect("job listed by engine");
    assert_eq!(job["url"], "https://cdn.test/movie.mp4");
    assert_eq!(job["destination"], dest_str.as_str());
    let headers: &BTreeMap<String, String> = &serde_json::from_value(job["headers"].clone()).unwrap();
    assert_eq!(headers.get("Referer").map(String::as_str), Some("https://site.test/page"));
    assert_eq!(headers.get("x-token").map(String::as_str), Some("abc"));

    server.abort();
}
