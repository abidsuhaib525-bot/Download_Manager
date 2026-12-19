//! mydlm-updater: CLI update checker.

use mydlm_updater::manifest::{parse_manifest, UpdateManifest};
use mydlm_updater::{check_feed, verify_download, VERSION};

fn usage() -> &'static str {
    "mydlm-updater --check --feed <url> [--current <x.y.z>]\n\
     mydlm-updater --verify <manifest.json> <file>\n\
     mydlm-updater --version"
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut feed: Option<String> = None;
    let mut current = VERSION.to_string();
    let mut check = false;
    let mut verify: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--version" | "-V" => {
                println!("mydlm-updater {VERSION}");
                return;
            }
            "--help" | "-h" => {
                println!("{}", usage());
                return;
            }
            "--check" => check = true,
            "--feed" => {
                i += 1;
                match args.get(i) {
                    Some(v) => feed = Some(v.clone()),
                    None => {
                        eprintln!("mydlm-updater: missing value for --feed");
                        std::process::exit(2);
                    }
                }
            }
            "--current" => {
                i += 1;
                match args.get(i) {
                    Some(v) => current = v.clone(),
                    None => {
                        eprintln!("mydlm-updater: missing value for --current");
                        std::process::exit(2);
                    }
                }
            }
            "--verify" => {
                verify.push("--verify".into());
            }
            other if !verify.is_empty() && !other.starts_with("--") => {
                verify.push(other.to_string());
            }
            other => {
                eprintln!("mydlm-updater: unknown argument: {other}\n{}", usage());
                std::process::exit(2);
            }
        }
        i += 1;
    }

    if !verify.is_empty() {
        if verify.len() != 3 {
            eprintln!("{}", usage());
            std::process::exit(2);
        }
        let body = match std::fs::read(&verify[1]) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("mydlm-updater: manifest read failed: {e}");
                std::process::exit(1);
            }
        };
        let manifest: UpdateManifest = match parse_manifest(&body) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("mydlm-updater: {e}");
                std::process::exit(1);
            }
        };
        let bytes = match std::fs::read(&verify[2]) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("mydlm-updater: file read failed: {e}");
                std::process::exit(1);
            }
        };
        match verify_download(&manifest, &bytes) {
            Ok(()) => {
                println!("ok");
                return;
            }
            Err(e) => {
                eprintln!("mydlm-updater: {e}");
                std::process::exit(1);
            }
        }
    }

    if !check {
        eprintln!("{}", usage());
        std::process::exit(2);
    }
    let Some(feed_url) = feed else {
        eprintln!("mydlm-updater: --feed is required");
        std::process::exit(2);
    };
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("mydlm-updater: runtime failed: {e}");
            std::process::exit(1);
        }
    };
    match rt.block_on(check_feed(&current, &feed_url)) {
        Ok(result) => {
            match serde_json::to_string_pretty(&result) {
                Ok(text) => println!("{text}"),
                Err(e) => {
                    eprintln!("mydlm-updater: encode failed: {e}");
                    std::process::exit(1);
                }
            }
            if result.available {
                std::process::exit(10);
            }
        }
        Err(e) => {
            eprintln!("mydlm-updater: {e}");
            std::process::exit(1);
        }
    }
}
