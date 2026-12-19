//! Error type shared by the COM automation object and the shell extension.

#[derive(Debug, thiserror::Error)]
pub enum ComError {
    #[error("bridge: {0}")]
    Bridge(#[from] mydlm_bridge::BridgeError),
    #[error("engine pipe: {0}")]
    Pipe(String),
    #[error("registry: {0}")]
    Registry(String),
    #[error("com: {0}")]
    Dispatch(String),
}

impl ComError {
    /// Human-readable text handed to COM clients via EXCEPINFO.
    pub fn description(&self) -> String {
        self.to_string()
    }
}

pub type ComResult<T> = Result<T, ComError>;
