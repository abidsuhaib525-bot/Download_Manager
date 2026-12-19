//! In-proc COM server entry points hosted by mydlm_shellext.dll.
//!
//! Serves both CLSID_CONTEXT_MENU (IShellExtInit + IContextMenu) and
//! CLSID_AUTOMATION (IDispatch via mydlm-com) from one DLL.

use std::ffi::c_void;

use mydlm_com::dispatch::create_automation;
use mydlm_com::factory::create_class_factory;
use mydlm_com::guid::*;

use crate::com_menu::context_menu_creator;
use crate::registry;

/// DllGetClassObject implementation.
pub unsafe fn get_class_object(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> Hresult {
    if rclsid.is_null() || riid.is_null() || ppv.is_null() {
        return E_INVALIDARG;
    }
    *ppv = std::ptr::null_mut();
    let clsid = *rclsid;
    let creator = if clsid == CLSID_CONTEXT_MENU {
        context_menu_creator as mydlm_com::Creator
    } else if clsid == CLSID_AUTOMATION {
        automation_creator as mydlm_com::Creator
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let riid = *riid;
    if riid != IID_IUNKNOWN && riid != IID_ICLASSFACTORY {
        return E_NOINTERFACE;
    }
    let factory = create_class_factory(clsid, creator);
    if factory.is_null() {
        return E_FAIL;
    }
    *ppv = factory;
    S_OK
}

fn automation_creator(riid: &Guid, ppv: *mut *mut c_void) -> Hresult {
    if ppv.is_null() {
        return E_POINTER;
    }
    unsafe {
        if *riid != IID_IUNKNOWN && *riid != IID_IDISPATCH {
            *ppv = std::ptr::null_mut();
            return E_NOINTERFACE;
        }
        let obj = create_automation(None);
        if obj.is_null() {
            return E_FAIL;
        }
        *ppv = obj;
        S_OK
    }
}

/// Server currently has no live objects beyond those the caller holds.
pub fn can_unload_now() -> bool {
    mydlm_com::dispatch_live_objects() == 0 && crate::com_menu::live_objects() == 0
}

/// Locate the DLL's own path (used for InprocServer32 registration).
#[cfg(windows)]
fn module_path() -> Option<String> {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleFileNameW(module: isize, filename: *mut u16, size: u32) -> u32;
    }
    let mut buf = vec![0u16; 32_768];
    let n = unsafe { GetModuleFileNameW(0, buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if n == 0 || n >= buf.len() {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..n]))
}

/// Registration root used by DllRegisterServer / DllUnregisterServer.
/// MYDLM_REG_ROOT overrides it for tests (HKCU-relative).
fn reg_root() -> String {
    if let Ok(root) = std::env::var("MYDLM_REG_ROOT") {
        if !root.trim().is_empty() {
            return root;
        }
    }
    mydlm_com::registry::PROD_CLASSES_ROOT.to_string()
}

/// DllRegisterServer implementation: register shell handler + automation.
pub fn register_server() -> Hresult {
    let Some(dll) = module_path() else { return E_FAIL };
    let tlb = std::path::Path::new(&dll)
        .parent()
        .map(|p| p.join("mydlm_com.tlb"))
        .filter(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned());
    match registry::register_at(&reg_root(), &dll, tlb.as_deref()) {
        Ok(()) => S_OK,
        Err(_) => E_FAIL,
    }
}

/// DllUnregisterServer implementation.
pub fn unregister_server() -> Hresult {
    match registry::unregister_at(&reg_root()) {
        Ok(()) => S_OK,
        Err(_) => E_FAIL,
    }
}
