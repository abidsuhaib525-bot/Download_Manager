//! mydlm-com: COM automation + type library glue (Phase 9).
//!
//! - `dispatch`: `MyDLM.Automation` IDispatch object (Ping / AddDownload /
//!   GetVersion) driving the engine named pipe through `mydlm-bridge`.
//! - `factory`: raw `IClassFactory` usable by any in-proc COM server.
//! - `registry`: per-HKCU ProgID / CLSID / InprocServer32 / TypeLib install.
//! - `idl/mydlm_com.idl`: type library source (MIDL-built `mydlm_com.tlb`).
//!
//! The in-proc DLL entry points live in `mydlm-shellext`, which hosts both
//! CLSID_CONTEXT_MENU and CLSID_AUTOMATION.

pub mod dispatch;
pub mod error;
pub mod factory;
pub mod guid;
pub mod registry;

pub use dispatch::{
    add_download, build_request, bstr_to_string, connect_engine, create_automation, free_bstr, get_version,
    ping, resolve_engine_pipe, dispatch_live_objects, set_engine_pipe_override, string_to_bstr, Automation,
    DispParams, ExcepInfo, IDispatchVtbl, Variant, AUTOMATION_VERSION, DISPID_ADD_DOWNLOAD,
    DISPID_GET_VERSION, DISPID_PING, DISPID_UNKNOWN,
};
pub use error::{ComError, ComResult};
pub use factory::{create_class_factory, Creator, IClassFactoryVtbl};
pub use guid::*;
pub use registry::{
    automation_registered_at, delete_tree, get_string, register_automation_at, set_string,
    unregister_automation_at, AUTOMATION_DESCRIPTION, AUTOMATION_PROGID, PROD_CLASSES_ROOT,
    TYPELIB_DESCRIPTION, TYPELIB_VERSION,
};
