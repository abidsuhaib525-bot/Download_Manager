//! Start Menu + Desktop shortcuts for the per-user install.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::install::SetupError;
use crate::layout::APP_EXE;

const LINK_NAME: &str = "MyDLM.lnk";

fn start_menu_link() -> Option<PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    Some(
        PathBuf::from(appdata)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join(LINK_NAME),
    )
}

fn desktop_link() -> Option<PathBuf> {
    let profile = std::env::var_os("USERPROFILE")?;
    Some(PathBuf::from(profile).join("Desktop").join(LINK_NAME))
}

fn create_one(target: &Path, lnk: &Path) -> Result<(), SetupError> {
    let parent = lnk.parent().ok_or_else(|| SetupError::BadPath(lnk.to_path_buf()))?;
    std::fs::create_dir_all(parent)?;
    let workdir = target.parent().unwrap_or(target);
    let script = concat!(
        "$ErrorActionPreference='Stop';",
        "$ws=New-Object -ComObject WScript.Shell;",
        "$sc=$ws.CreateShortcut($env:MYDLM_LNK);",
        "$sc.TargetPath=$env:MYDLM_TARGET;",
        "$sc.WorkingDirectory=$env:MYDLM_WORKDIR;",
        "$sc.IconLocation=$env:MYDLM_TARGET+',0';",
        "$sc.Description='MyDLM Download Manager';",
        "$sc.Save()"
    );
    let status = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script])
        .env("MYDLM_LNK", lnk)
        .env("MYDLM_TARGET", target)
        .env("MYDLM_WORKDIR", workdir)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(SetupError::Io)?;
    if !status.success() {
        return Err(SetupError::Host(format!("shortcut creation failed: {}", lnk.display())));
    }
    Ok(())
}

/// Create Start Menu and Desktop shortcuts pointing at mydlm-app.exe.
pub fn create_shortcuts(install_dir: &Path) -> Result<usize, SetupError> {
    let target = install_dir.join(APP_EXE);
    let mut made = 0usize;
    for lnk in [start_menu_link(), desktop_link()].into_iter().flatten() {
        create_one(&target, &lnk)?;
        made += 1;
    }
    Ok(made)
}

/// Remove shortcuts created by create_shortcuts; missing links are ignored.
pub fn remove_shortcuts() {
    for lnk in [start_menu_link(), desktop_link()].into_iter().flatten() {
        let _ = std::fs::remove_file(lnk);
    }
}
