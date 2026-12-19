use std::io::{Read, Write};
use std::net::TcpListener;

use mydlm_updater::manifest::parse_manifest;
use mydlm_updater::{check_feed, evaluate, sha256_hex, verify_download, UpdateError};

const HASH_ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

fn manifest_json(version: &str, sha: &str) -> String {
    format!(
        "{{\"version\":\"{version}\",\"url\":\"https://example.com/mydlm-setup-{version}.exe\",\"sha256\":\"{sha}\",\"notes\":\"fixes\"}}"
    )
}

#[test]
fn evaluate_higher_available_equal_or_older_not() {
    let up = evaluate("1.0.0", manifest_json("1.1.0", HASH_ABC).as_bytes()).unwrap();
    assert!(up.available);
    assert_eq!(up.latest, "1.1.0");
    assert_eq!(up.notes, "fixes");

    let same = evaluate("1.1.0", manifest_json("1.1.0", HASH_ABC).as_bytes()).unwrap();
    assert!(!same.available);

    let older = evaluate("1.2.0", manifest_json("1.1.9", HASH_ABC).as_bytes()).unwrap();
    assert!(!older.available);

    assert!(matches!(
        evaluate("nope", manifest_json("1.1.0", HASH_ABC).as_bytes()),
        Err(UpdateError::BadCurrent(_))
    ));
}

#[test]
fn manifest_validation_rejects_bad_fields() {
    assert!(parse_manifest(manifest_json("1.1.0", HASH_ABC).as_bytes()).is_ok());
    assert!(parse_manifest(manifest_json("1.1", HASH_ABC).as_bytes()).is_err());
    assert!(parse_manifest(manifest_json("1.1.0", "zz").as_bytes()).is_err());
    let bad_url = format!(
        "{{\"version\":\"1.1.0\",\"url\":\"ftp://example.com/x\",\"sha256\":\"{HASH_ABC}\"}}"
    );
    assert!(parse_manifest(bad_url.as_bytes()).is_err());
    let with_upper = manifest_json("1.1.0", &HASH_ABC.to_uppercase());
    let m = parse_manifest(with_upper.as_bytes()).unwrap();
    assert!(verify_download(&m, b"abc").is_ok());
}

#[test]
fn verify_download_matches_sha256() {
    let m = parse_manifest(manifest_json("1.1.0", HASH_ABC).as_bytes()).unwrap();
    assert!(verify_download(&m, b"abc").is_ok());
    assert!(matches!(verify_download(&m, b"abd"), Err(UpdateError::ChecksumMismatch { .. })));
    assert_eq!(sha256_hex(b"abc"), HASH_ABC);
}

#[test]
fn check_feed_against_local_http_server() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let body = manifest_json("2.0.0", HASH_ABC);
    let server = std::thread::spawn(move || {
        let (mut sock, _) = listener.accept().unwrap();
        let mut req = [0u8; 1024];
        let _ = sock.read(&mut req);
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        sock.write_all(resp.as_bytes()).unwrap();
    });
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let result = rt
        .block_on(check_feed("1.0.0", &format!("http://{addr}/feed.json")))
        .unwrap();
    assert!(result.available);
    assert_eq!(result.latest, "2.0.0");
    server.join().unwrap();
}
