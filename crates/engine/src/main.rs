//! mydlm-engine binary: serves the engine named pipe.

use mydlm_engine::cli::{apply_settings_defaults, parse_args, usage, VERSION};
use mydlm_engine::ipc;
use mydlm_engine::{Engine, EngineConfig};

fn settings_path() -> Option<std::path::PathBuf> {
    if let Ok(dir) = std::env::var("MYDLM_APP_CONFIG_DIR") {
        if !dir.trim().is_empty() {
            return Some(std::path::PathBuf::from(dir).join("settings.json"));
        }
    }
    let appdata = std::env::var("APPDATA").ok()?;
    Some(std::path::PathBuf::from(appdata).join("MyDLM").join("settings.json"))
}

fn main() {
    let mut config = EngineConfig::default();
    if let Some(path) = settings_path() {
        apply_settings_defaults(&mut config, &path);
    }
    let default_pipe = std::env::var("MYDLM_ENGINE_PIPE")
        .ok()
        .filter(|p| !p.trim().is_empty())
        .unwrap_or_else(|| ipc::DEFAULT_PIPE.to_string());
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cli = match parse_args(&args, config, &default_pipe) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("mydlm-engine: {e}\n{}", usage());
            std::process::exit(2);
        }
    };
    if cli.help {
        println!("{}", usage());
        return;
    }
    if cli.version {
        println!("mydlm-engine {VERSION}");
        return;
    }
    let engine = match Engine::new(cli.config) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("mydlm-engine: init failed: {e}");
            std::process::exit(1);
        }
    };
    let rt = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("mydlm-engine: runtime failed: {e}");
            std::process::exit(1);
        }
    };
    println!("mydlm-engine {VERSION} listening on {}", cli.pipe);
    let _ = std::io::Write::flush(&mut std::io::stdout());
    if let Err(e) = rt.block_on(ipc::serve(engine, &cli.pipe)) {
        eprintln!("mydlm-engine: serve failed: {e}");
        std::process::exit(1);
    }
}
