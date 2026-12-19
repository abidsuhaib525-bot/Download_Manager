//! mydlm-broker binary: serves the privileged broker named pipe.

use std::sync::Arc;

use mydlm_broker::pipe::{serve, DEFAULT_BROKER_PIPE};
use mydlm_broker::Broker;

const VERSION: &str = "1.0.0";

fn main() {
    let mut pipe = std::env::var("MYDLM_BROKER_PIPE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_BROKER_PIPE.to_string());
    let mut allowed_dir: Option<std::path::PathBuf> = None;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--version" | "-V" => {
                println!("mydlm-broker {VERSION}");
                return;
            }
            "--pipe" => {
                i += 1;
                match args.get(i) {
                    Some(v) => pipe = v.clone(),
                    None => {
                        eprintln!("mydlm-broker: missing value for --pipe");
                        std::process::exit(2);
                    }
                }
            }
            "--allowed-dir" => {
                i += 1;
                match args.get(i) {
                    Some(v) => allowed_dir = Some(std::path::PathBuf::from(v)),
                    None => {
                        eprintln!("mydlm-broker: missing value for --allowed-dir");
                        std::process::exit(2);
                    }
                }
            }
            other => {
                eprintln!("mydlm-broker: unknown argument: {other}");
                std::process::exit(2);
            }
        }
        i += 1;
    }
    let mut broker = Broker::new();
    if let Some(dir) = allowed_dir {
        broker = broker.with_allowed_dir(dir);
    }
    let rt = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("mydlm-broker: runtime failed: {e}");
            std::process::exit(1);
        }
    };
    println!("mydlm-broker {VERSION} listening on {pipe}");
    let _ = std::io::Write::flush(&mut std::io::stdout());
    if let Err(e) = rt.block_on(serve(&pipe, Arc::new(broker), None)) {
        eprintln!("mydlm-broker: serve failed: {e}");
        std::process::exit(1);
    }
}
