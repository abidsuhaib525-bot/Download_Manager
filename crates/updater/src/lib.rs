//! MyDLM update checker: feed parsing, version comparison, SHA-256 verify.

pub mod checker;
pub mod manifest;
pub mod sha256;
pub mod version;

pub use checker::{check_feed, evaluate, fetch_feed, verify_download, UpdateCheck, UpdateError};
pub use manifest::{parse_manifest, UpdateManifest};
pub use sha256::{sha256, sha256_hex};
pub use version::{Version, VERSION};
