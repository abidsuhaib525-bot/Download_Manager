//! Explorer context-menu + automation COM registration under a HKCU-relative
//! root (`Software\\Classes` in production, a scratch key in tests).

use mydlm_com::guid::CLSID_CONTEXT_MENU;
use mydlm_com::error::ComResult;
use mydlm_com::registry::{
    delete_tree, get_string, register_automation_at, set_string, unregister_automation_at,
};

pub const HANDLER_NAME: &str = "MyDLM";
pub const CONTEXT_MENU_DESCRIPTION: &str = "MyDLM Shell Extension";

fn join(root: &str, tail: &str) -> String {
    format!("{root}\\{tail}")
}

fn shell_keys(root: &str) -> [String; 2] {
    [
        join(root, &format!("*\\shellex\\ContextMenuHandlers\\{HANDLER_NAME}")),
        join(root, &format!("Directory\\shellex\\ContextMenuHandlers\\{HANDLER_NAME}")),
    ]
}

fn clsid_key(root: &str) -> String {
    join(root, &format!("CLSID\\{}", CLSID_CONTEXT_MENU.to_reg_string()))
}

/// Register the context-menu handler (files `*` and `Directory`) plus the
/// `MyDLM.Automation` COM object, both served by the same DLL.
pub fn register_at(root: &str, dll_path: &str, tlb_path: Option<&str>) -> ComResult<()> {
    let clsid = clsid_key(root);
    set_string(&clsid, None, CONTEXT_MENU_DESCRIPTION)?;
    let inproc = join(&clsid, "InprocServer32");
    set_string(&inproc, None, dll_path)?;
    set_string(&inproc, Some("ThreadingModel"), "Apartment")?;

    let clsid_str = CLSID_CONTEXT_MENU.to_reg_string();
    for key in shell_keys(root) {
        set_string(&key, None, &clsid_str)?;
    }

    register_automation_at(root, dll_path, tlb_path)?;
    Ok(())
}

pub fn unregister_at(root: &str) -> ComResult<()> {
    for key in shell_keys(root) {
        delete_tree(&key)?;
    }
    delete_tree(&clsid_key(root))?;
    unregister_automation_at(root)?;
    Ok(())
}

/// True when both shell handler keys and the automation ProgID exist under `root`.
pub fn registered_at(root: &str, dll_path: &str) -> ComResult<bool> {
    let clsid = CLSID_CONTEXT_MENU.to_reg_string();
    for key in shell_keys(root) {
        if get_string(&key, None)?.as_deref() != Some(clsid.as_str()) {
            return Ok(false);
        }
    }
    mydlm_com::registry::automation_registered_at(root, dll_path)
}
