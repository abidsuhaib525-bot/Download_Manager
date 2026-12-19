//! Protocol handler command line: mydlm-protocol <mydlm://... | http(s)://...>
//! Connects to the engine pipe and routes the request, printing one JSON line.

use mydlm_host::{EngineLink, EnginePipe, DEFAULT_ENGINE_PIPE};
use serde_json::{json, Value};

use crate::error::BridgeError;
use crate::router::{self, UriOutcome};

pub struct HandlerOutcome {
    pub exit_code: i32,
    pub output: String,
}

fn err_json(msg: &str) -> String {
    json!({ "ok": false, "error": msg }).to_string()
}

/// Run one handler invocation against any engine link (mock in tests).
pub fn run_args_with(engine: &mut dyn EngineLink, args: &[String]) -> HandlerOutcome {
    let Some(raw) = args
        .iter()
        .map(|s| s.trim())
        .find(|s| !s.is_empty() && !s.starts_with('-'))
    else {
        return HandlerOutcome {
            exit_code: 2,
            output: err_json("usage: mydlm-protocol <mydlm://... | https://...>"),
        };
    };

    let lower = raw.to_ascii_lowercase();
    let result: Result<Value, BridgeError> = if lower.starts_with("mydlm:") {
        router::route_uri(engine, raw).map(|outcome| match outcome {
            UriOutcome::Queued(id) => json!({ "ok": true, "jobId": id }),
            UriOutcome::Pong => json!({ "ok": true, "pong": true }),
        })
    } else {
        router::handle_url(engine, raw, None).map(|id| json!({ "ok": true, "jobId": id }))
    };

    match result {
        Ok(v) => HandlerOutcome { exit_code: 0, output: v.to_string() },
        Err(e) => HandlerOutcome { exit_code: 1, output: err_json(&e.to_string()) },
    }
}

/// CLI entry: connect with bounded retry, route, print the JSON line.
pub fn run_cli(args: &[String]) -> i32 {
    let mut pipe = match EnginePipe::connect_with_retry(
        DEFAULT_ENGINE_PIPE,
        10,
        std::time::Duration::from_millis(100),
    ) {
        Ok(p) => p,
        Err(e) => {
            println!("{}", err_json(&format!("engine unavailable: {e}")));
            return 1;
        }
    };
    let outcome = run_args_with(&mut pipe, args);
    println!("{}", outcome.output);
    outcome.exit_code
}
