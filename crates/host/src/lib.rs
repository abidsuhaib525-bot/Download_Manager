//! mydlm-host: Native messaging host.
//!
//! - framing: 4-byte LE length + JSON over stdio (max 1 MiB)
//! - handler: extension action -> engine enqueue (add_generic) or YouTube
//!   extract + own-mux download (add_youtube)
//! - pipe: blocking named-pipe client to the engine
//! - manifest: Chrome/Edge/Firefox host manifests + HKCU registration

pub mod framing;
pub mod handler;
pub mod manifest;
pub mod pipe;

#[derive(Debug, thiserror::Error)]
pub enum HostError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("framing: {0}")]
    Framing(String),
    #[error("pipe: {0}")]
    Pipe(String),
    #[error("manifest: {0}")]
    Manifest(String),
    #[error("registry: {0}")]
    Registry(String),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
}

pub use framing::{
    read_message, read_payload, write_message, write_payload, MAX_MESSAGE_BYTES,
};
pub use handler::{run_stdio, run_stdio_with, EngineLink, NativeHost};
pub use manifest::{
    chrome_manifest, firefox_manifest, get_default_value, register_host, set_default_value,
    unregister_host, write_manifests, Browser, HIVE_CURRENT_USER, HIVE_LOCAL_MACHINE, HOST_NAME,
};
pub use pipe::{EnginePipe, DEFAULT_ENGINE_PIPE, MAX_LINE_BYTES};
