//! mydlm-host binary: browser native-messaging host over stdin/stdout.

use std::path::PathBuf;

use mydlm_host::{run_stdio, NativeHost, DEFAULT_ENGINE_PIPE};

const VERSION: &str = "1.0.0";

fn usage() -> &'static str {
    "mydlm-host [--download-dir <dir>] [--pipe <name>] [--version]"
}

fn main() {
    let mut download_dir = std::env::var("MYDLM_DOWNLOAD_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var("USERPROFILE").unwrap_or_else(|_| ".".into());
            PathBuf::from(home).join("Downloads").join("MyDLM")
        });
    let mut pipe = std::env::var("MYDLM_ENGINE_PIPE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_ENGINE_PIPE.to_string());
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--version" | "-V" => {
                println!("mydlm-host {VERSION}");
                return;
            }
            "--help" | "-h" => {
                println!("{}", usage());
                return;
            }
            "--download-dir" => {
                i += 1;
                match args.get(i) {
                    Some(v) => download_dir = PathBuf::from(v),
                    None => {
                        eprintln!("mydlm-host: missing value for --download-dir");
                        std::process::exit(2);
                    }
                }
            }
            "--pipe" => {
                i += 1;
                match args.get(i) {
                    Some(v) => pipe = v.clone(),
                    None => {
                        eprintln!("mydlm-host: missing value for --pipe");
                        std::process::exit(2);
                    }
                }
            }
            // Browsers pass the calling extension origin as a positional
            // argument (chrome-extension://... or moz-extension://...).
            // Accept it; only reject unknown flags.
            other if other.starts_with('-') => {
                eprintln!("mydlm-host: unknown argument: {other}");
                std::process::exit(2);
            }
            _ => {}
        }
        i += 1;
    }
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("mydlm-host: runtime failed: {e}");
            std::process::exit(1);
        }
    };
    if let Err(e) = rt.block_on(run_stdio(NativeHost::new(download_dir), &pipe)) {
        eprintln!("mydlm-host: {e}");
        std::process::exit(1);
    }
}
