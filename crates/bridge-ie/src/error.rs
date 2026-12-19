//! Error type for the IE integration layer.

#[derive(Debug, thiserror::Error)]
pub enum IeError {
    #[error(transparent)]
    Bridge(#[from] mydlm_bridge::BridgeError),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid ie registration: {0}")]
    Invalid(String),
}
