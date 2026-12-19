//! IE toolbar button registration (Extensions key with Exec).
//!
//! IE launches Exec when the button is clicked and hands it the current page
//! URL as an argument; the handler exe routes that URL to the engine.

use std::path::Path;

use mydlm_bridge::registry::{
    reg_delete_tree, reg_get_string, reg_set_string, HIVE_CURRENT_USER,
};

use crate::error::IeError;

pub const TOOLBAR_GUID: &str = "{7C4E2B9A-3D51-4F0E-9A6B-2E8D1C5F4A70}";
pub const TOOLBAR_KEY: &str =
    r"Software\Microsoft\Internet Explorer\Extensions\{7C4E2B9A-3D51-4F0E-9A6B-2E8D1C5F4A70}";

pub fn toolbar_exec_command(exe: &Path) -> Result<String, IeError> {
    let s = exe
        .to_str()
        .ok_or_else(|| IeError::Invalid("toolbar handler path is not valid UTF-8".into()))?;
    if s.contains('"') {
        return Err(IeError::Invalid("toolbar handler path contains a quote".into()));
    }
    Ok(format!("\"{s}\""))
}

/// Register the toolbar key under an explicit key path (scratch key in tests).
pub fn register_toolbar_at(key: &str, exe: &Path, icon: Option<&Path>) -> Result<(), IeError> {
    reg_set_string(HIVE_CURRENT_USER, key, Some("ButtonText"), "MyDLM")?;
    reg_set_string(HIVE_CURRENT_USER, key, Some("MenuText"), "Download with MyDLM")?;
    reg_set_string(
        HIVE_CURRENT_USER,
        key,
        Some("MenuStatusBar"),
        "Download the current page with MyDLM",
    )?;
    reg_set_string(HIVE_CURRENT_USER, key, Some("Default Visible"), "Yes")?;
    reg_set_string(HIVE_CURRENT_USER, key, Some("Exec"), &toolbar_exec_command(exe)?)?;
    if let Some(icon) = icon {
        let ip = icon
            .to_str()
            .ok_or_else(|| IeError::Invalid("icon path is not valid UTF-8".into()))?;
        reg_set_string(HIVE_CURRENT_USER, key, Some("Icon"), ip)?;
        reg_set_string(HIVE_CURRENT_USER, key, Some("HotIcon"), ip)?;
    }
    Ok(())
}

pub fn toolbar_registered_at(key: &str) -> Result<bool, IeError> {
    Ok(reg_get_string(HIVE_CURRENT_USER, key, Some("Exec"))?.is_some())
}

pub fn unregister_toolbar_at(key: &str) -> Result<(), IeError> {
    reg_delete_tree(HIVE_CURRENT_USER, key)?;
    Ok(())
}

pub fn register_toolbar(exe: &Path, icon: Option<&Path>) -> Result<(), IeError> {
    register_toolbar_at(TOOLBAR_KEY, exe, icon)
}

pub fn unregister_toolbar() -> Result<(), IeError> {
    unregister_toolbar_at(TOOLBAR_KEY)
}
