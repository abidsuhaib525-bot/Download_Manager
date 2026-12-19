//! Error type for the kernel<->user driver link.

#[derive(Debug, thiserror::Error)]
pub enum DriverError {
    #[error("win32 error {code}: {op}")]
    Win32 { code: u32, op: &'static str },
    #[error("protocol: {0}")]
    Protocol(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("engine: {0}")]
    Engine(String),
}
