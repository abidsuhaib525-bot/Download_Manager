#![cfg(windows)]
use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use mydlm_engine::{ipc, Engine, EngineConfig};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::ClientOptions;

fn test_config(tmp: &std::path::Path) -> EngineConfig {
    EngineConfig {
        download_dir: tmp.join("dl"),
        state_dir: tmp.join("state"),
        concurrency: 1,
        segments: 2,
        proxy: None,
        speed_limit_bps: None,
    }
}

async fn connect_retry(pipe: &str) -> tokio::net::windows::named_pipe::NamedPipeClient {
    let start = std::time::Instant::now();
    loop {
        match ClientOptions::new().open(pipe) {
            Ok(c) => return c,
            Err(_) if start.elapsed() < Duration::from_secs(5) => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(e) => panic!("connect failed: {e}"),
        }
    }
}

#[tokio::test]
async fn named_pipe_protocol_roundtrip() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = Engine::new(test_config(tmp.path())).unwrap();
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let pipe = format!(r"\\.\pipe\mydlm-test-{nanos}");

    let srv_engine = engine.clone();
    let srv_pipe = pipe.clone();
    let server = tokio::spawn(async move {
        let _ = ipc::serve(srv_engine, &srv_pipe).await;
    });

    let client = connect_retry(&pipe).await;
    let (r, mut w) = tokio::io::split(client);
    let mut lines = BufReader::new(r).lines();

    async fn call(w: &mut (impl AsyncWriteExt + Unpin), lines: &mut tokio::io::Lines<BufReader<impl tokio::io::AsyncRead + Unpin>>, req: Value) -> Value {
        let mut s = serde_json::to_string(&req).unwrap();
        s.push('\n');
        w.write_all(s.as_bytes()).await.unwrap();
        w.flush().await.unwrap();
        let line = lines.next_line().await.unwrap().expect("response line");
        serde_json::from_str(&line).unwrap()
    }

    // ping
    let v = call(&mut w, &mut lines, json!({"op": "ping"})).await;
    assert_eq!(v["ok"], true);
    assert_eq!(v["pong"], true);

    // list (empty)
    let v = call(&mut w, &mut lines, json!({"op": "list"})).await;
    assert_eq!(v["ok"], true);
    assert!(v["jobs"].as_array().unwrap().is_empty());

    // bad json
    w.write_all(b"not json\n").await.unwrap();
    w.flush().await.unwrap();
    let line = lines.next_line().await.unwrap().unwrap();
    let v: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(v["ok"], false);

    // unknown op
    let v = call(&mut w, &mut lines, json!({"op": "nope"})).await;
    assert_eq!(v["ok"], false);

    // enqueue against an unreachable URL still creates a job entry via engine
    let v = call(&mut w, &mut lines, json!({"op": "enqueue", "url": "http://127.0.0.1:1/x"})).await;
    assert_eq!(v["ok"], true);
    let id = v["id"].as_str().unwrap().to_string();

    // pause unknown job -> error
    let v = call(&mut w, &mut lines, json!({"op": "pause", "id": "nope"})).await;
    assert_eq!(v["ok"], false);

    // pause/resume/cancel paths on real job: cancel should clean up
    let _ = call(&mut w, &mut lines, json!({"op": "cancel", "id": &id})).await;
    // engine finishes fast because probe fails; state may be Failed or gone -> cancel either way
    let jobs = engine.list().unwrap();
    assert!(!jobs.iter().any(|j| j.id == id));

    let _ = HashMap::<String, String>::new();
    server.abort();
}
