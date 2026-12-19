//! mydlm-bridge-ie: Internet Explorer integration layer (Phase 7).
//!
//! - MenuExt context menu ("Download with MyDLM") + companion script
//! - Toolbar button (Extensions key, Exec -> mydlm-protocol.exe)
//! - FileDownload / context-menu / toolbar dispatch routed to the engine
//!   through mydlm-bridge

pub mod error;
pub mod events;
pub mod install;
pub mod menuext;
pub mod toolbar;

pub use error::IeError;
pub use events::{
    dispatch_file_download, dispatch_menu_selection, dispatch_toolbar_click, resolve_ie_target,
    FileDownloadEvent,
};
pub use install::{
    install_all, install_all_at, uninstall_all, uninstall_all_at, IeInstallPaths, IeRegistryRoots,
};
pub use menuext::{
    menu_ext_registered_at, menu_script_html, register_menu_ext, register_menu_ext_at,
    unregister_menu_ext, unregister_menu_ext_at, write_menu_script, MENU_CONTEXTS_DEFAULT,
    MENU_KEY, MENU_TITLE,
};
pub use toolbar::{
    register_toolbar, register_toolbar_at, toolbar_exec_command, toolbar_registered_at,
    unregister_toolbar, unregister_toolbar_at, TOOLBAR_GUID, TOOLBAR_KEY,
};
