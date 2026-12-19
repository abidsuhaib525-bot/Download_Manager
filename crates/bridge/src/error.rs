//! Error type shared by every bridge entry point.

#[derive(Debug, thiserror::Error)]
pub enum BridgeError {
    #[error("uri: {0}")]
    Uri(String),
    #[error("url: {0}")]
    Url(String),
    #[error("engine: {0}")]
    Engine(String),
    #[error("registry: {0}")]
    Registry(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
}
