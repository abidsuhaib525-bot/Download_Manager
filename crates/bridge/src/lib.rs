//! mydlm-bridge: Browser/native bridge layer (Phase 7).
//!
//! Every browser entry point routes to the engine pipe:
//! - protocol: mydlm:// URIs (protocol handler exe + registry registration)
//! - hook DLL: C ABI exports (MyDlmBridge_*) for the injected browser hook
//! - content/cache handler: HTTP response header heuristic before enqueue
//! - toolbar: download current URL or grab media links from page HTML
//! - IE: context-menu script, toolbar button, FileDownload event dispatch
//!   live in the mydlm-bridge-ie crate.

pub mod error;
pub mod handler;
pub mod hook;
pub mod registry;
pub mod request;
pub mod router;
pub mod toolbar;
pub mod uri;

pub use error::BridgeError;
pub use request::BridgeRequest;
pub use router::{
    enqueue, handle_url, ping, route_headers, route_response, route_uri, UriOutcome,
};
pub use uri::{MydlmUri, UriAction, SCHEME};
