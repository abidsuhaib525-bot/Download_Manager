//! mydlm-shellext: Explorer context menu + in-proc COM server (Phase 9).
//!
//! Built as \`mydlm_shellext.dll\` (cdylib) and as an rlib for tests. The DLL
//! exports the standard COM in-proc entry points:
//! - \`DllGetClassObject\`  (CLSID_CONTEXT_MENU and CLSID_AUTOMATION)
//! - \`DllCanUnloadNow\`
//! - \`DllRegisterServer\` / \`DllUnregisterServer\` (HKCU\\Software\\Classes)

pub mod com_menu;
pub mod com_server;
pub mod context_menu;
pub mod registry;
pub mod selection;

use std::ffi::c_void;

use mydlm_com::guid::Hresult;

#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(
    rclsid: *const mydlm_com::Guid,
    riid: *const mydlm_com::Guid,
    ppv: *mut *mut c_void,
) -> Hresult {
    com_server::get_class_object(rclsid, riid, ppv)
}

#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> Hresult {
    if com_server::can_unload_now() {
        mydlm_com::S_OK
    } else {
        mydlm_com::S_FALSE
    }
}

#[no_mangle]
pub extern "system" fn DllRegisterServer() -> Hresult {
    com_server::register_server()
}

#[no_mangle]
pub extern "system" fn DllUnregisterServer() -> Hresult {
    com_server::unregister_server()
}
