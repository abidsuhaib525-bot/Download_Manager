//! One-call IE integration install / uninstall.
//! Registers mydlm:// protocol, MenuExt context menu and toolbar button.

use std::path::PathBuf;

use crate::error::IeError;
use crate::menuext::{
    register_menu_ext_at, unregister_menu_ext_at, write_menu_script, MENU_CONTEXTS_DEFAULT,
    MENU_KEY,
};
use crate::toolbar::{register_toolbar_at, unregister_toolbar_at, TOOLBAR_KEY};

#[derive(Debug, Clone)]
pub struct IeInstallPaths {
    /// Protocol handler exe (mydlm-protocol.exe) that mydlm:// and Exec launch.
    pub handler_exe: PathBuf,
    /// Where the MenuExt companion HTML/JS file is written.
    pub menu_script: PathBuf,
    pub icon: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct IeRegistryRoots<'a> {
    pub protocol_root: &'a str,
    pub menu_root: &'a str,
    pub toolbar_root: &'a str,
}

impl IeInstallPaths {
    pub fn new(handler_exe: impl Into<PathBuf>, menu_script: impl Into<PathBuf>) -> Self {
        Self { handler_exe: handler_exe.into(), menu_script: menu_script.into(), icon: None }
    }

    pub fn with_icon(mut self, icon: impl Into<PathBuf>) -> Self {
        self.icon = Some(icon.into());
        self
    }
}

pub fn install_all_at(roots: &IeRegistryRoots<'_>, paths: &IeInstallPaths) -> Result<(), IeError> {
    mydlm_bridge::registry::register_protocol_at(roots.protocol_root, &paths.handler_exe)?;
    write_menu_script(&paths.menu_script)?;
    register_menu_ext_at(roots.menu_root, &paths.menu_script, MENU_CONTEXTS_DEFAULT)?;
    register_toolbar_at(roots.toolbar_root, &paths.handler_exe, paths.icon.as_deref())?;
    Ok(())
}

pub fn install_all(paths: &IeInstallPaths) -> Result<(), IeError> {
    install_all_at(
        &IeRegistryRoots {
            protocol_root: mydlm_bridge::registry::PROTOCOL_KEY,
            menu_root: MENU_KEY,
            toolbar_root: TOOLBAR_KEY,
        },
        paths,
    )
}

pub fn uninstall_all_at(roots: &IeRegistryRoots<'_>) -> Result<(), IeError> {
    let mut first_err: Option<IeError> = None;
    if let Err(e) = mydlm_bridge::registry::unregister_protocol_at(roots.protocol_root) {
        first_err = Some(e.into());
    }
    if let Err(e) = unregister_menu_ext_at(roots.menu_root) {
        if first_err.is_none() {
            first_err = Some(e.into());
        }
    }
    if let Err(e) = unregister_toolbar_at(roots.toolbar_root) {
        if first_err.is_none() {
            first_err = Some(e.into());
        }
    }
    match first_err {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

pub fn uninstall_all() -> Result<(), IeError> {
    uninstall_all_at(&IeRegistryRoots {
        protocol_root: mydlm_bridge::registry::PROTOCOL_KEY,
        menu_root: MENU_KEY,
        toolbar_root: TOOLBAR_KEY,
    })
}
