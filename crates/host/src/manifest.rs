//! Chrome/Edge/Firefox native messaging host manifests + per-user registry
//! registration (HKCU, no elevation required).
//!
//! Machine-wide registration (HKLM) is the privileged broker's job.

use std::path::Path;

use serde_json::{json, Value};

use crate::HostError;

pub const HOST_NAME: &str = "com.mydlm.host";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Browser {
    Chrome,
    Edge,
    Firefox,
}

impl Browser {
    fn registry_subkey(self, host_name: &str) -> String {
        match self {
            Browser::Chrome => format!(r"Software\Google\Chrome\NativeMessagingHosts\{host_name}"),
            Browser::Edge => format!(r"Software\Microsoft\Edge\NativeMessagingHosts\{host_name}"),
            Browser::Firefox => format!(r"Software\Mozilla\NativeMessagingHosts\{host_name}"),
        }
    }
}

fn path_str(host_exe: &Path) -> Result<String, HostError> {
    host_exe
        .to_str()
        .map(|s| s.to_string())
        .ok_or_else(|| HostError::Manifest("host path is not valid UTF-8".into()))
}

/// Chrome/Edge manifest: allowed_origins entries are chrome-extension://ID/.
pub fn chrome_manifest(host_exe: &Path, extension_ids: &[String]) -> Result<Value, HostError> {
    let origins: Vec<String> = extension_ids
        .iter()
        .filter(|id| !id.trim().is_empty())
        .map(|id| {
            if id.starts_with("chrome-extension://") {
                id.clone()
            } else {
                format!("chrome-extension://{id}/")
            }
        })
        .collect();
    Ok(json!({
        "name": HOST_NAME,
        "description": "MyDLM native messaging host",
        "path": path_str(host_exe)?,
        "type": "stdio",
        "allowed_origins": origins,
    }))
}

/// Firefox manifest: allowed_extensions entries are bare add-on IDs.
pub fn firefox_manifest(host_exe: &Path, extension_ids: &[String]) -> Result<Value, HostError> {
    let allowed: Vec<String> = extension_ids
        .iter()
        .map(|id| id.trim().trim_start_matches("chrome-extension://").trim_end_matches('/'))
        .filter(|id| !id.is_empty())
        .map(|id| id.to_string())
        .collect();
    Ok(json!({
        "name": HOST_NAME,
        "description": "MyDLM native messaging host",
        "path": path_str(host_exe)?,
        "type": "stdio",
        "allowed_extensions": allowed,
    }))
}

/// Write Chrome and Firefox manifest files into dir, returning their paths.
pub fn write_manifests(
    dir: &Path,
    host_exe: &Path,
    extension_ids: &[String],
) -> Result<(std::path::PathBuf, std::path::PathBuf), HostError> {
    std::fs::create_dir_all(dir)?;
    let chrome = chrome_manifest(host_exe, extension_ids)?;
    let firefox = firefox_manifest(host_exe, extension_ids)?;
    let chrome_path = dir.join(format!("{HOST_NAME}.chrome.json"));
    let firefox_path = dir.join(format!("{HOST_NAME}.firefox.json"));
    std::fs::write(&chrome_path, serde_json::to_vec_pretty(&chrome)?)?;
    std::fs::write(&firefox_path, serde_json::to_vec_pretty(&firefox)?)?;
    Ok((chrome_path, firefox_path))
}

/// Register the Chrome and Firefox manifests under HKCU for the current user.
/// Chrome and Edge share the chrome manifest; Firefox gets its own.
pub fn register_host(
    manifest_for_browser: impl Fn(Browser) -> std::path::PathBuf,
    host_name: &str,
) -> Result<(), HostError> {
    for b in [Browser::Chrome, Browser::Edge, Browser::Firefox] {
        let key = b.registry_subkey(host_name);
        let p = manifest_for_browser(b);
        let val = p
            .to_str()
            .ok_or_else(|| HostError::Manifest("manifest path is not valid UTF-8".into()))?;
        reg::set_default_value(reg::HIVE_CURRENT_USER, &key, val)?;
    }
    Ok(())
}

/// Unregister the host for the current user (cleanup helper).
pub fn unregister_host(host_name: &str) -> Result<(), HostError> {
    for b in [Browser::Chrome, Browser::Edge, Browser::Firefox] {
        let key = b.registry_subkey(host_name);
        let _ = reg::delete_tree(reg::HIVE_CURRENT_USER, &key);
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) mod reg {
    use super::HostError;

    #[link(name = "advapi32")]
    extern "system" {
        fn RegCreateKeyExW(
            hkey: isize,
            sub_key: *const u16,
            reserved: u32,
            class: *mut u16,
            options: u32,
            sam: u32,
            security: *const u8,
            result: *mut isize,
            disposition: *mut u32,
        ) -> i32;
        fn RegSetValueExW(
            hkey: isize,
            value_name: *const u16,
            reserved: u32,
            typ: u32,
            data: *const u8,
            cb_data: u32,
        ) -> i32;
        fn RegQueryValueExW(
            hkey: isize,
            value_name: *const u16,
            reserved: *mut u32,
            typ: *mut u32,
            data: *mut u8,
            cb_data: *mut u32,
        ) -> i32;
        fn RegCloseKey(hkey: isize) -> i32;
        fn RegDeleteTreeW(hkey: isize, sub_key: *const u16) -> i32;
    }

    pub const HIVE_CURRENT_USER: isize = 0x80000001u32 as i32 as isize;
    #[allow(dead_code)]
    pub const HIVE_LOCAL_MACHINE: isize = 0x80000002u32 as i32 as isize;
    const KEY_READ: u32 = 0x20019;
    const KEY_WRITE: u32 = 0x20006;
    const REG_SZ: u32 = 1;
    const ERROR_FILE_NOT_FOUND: i32 = 2;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn set_default_value(hive: isize, subkey: &str, value: &str) -> Result<(), HostError> {
        set_string(hive, subkey, None, value)
    }

    pub fn set_string(
        hive: isize,
        subkey: &str,
        value_name: Option<&str>,
        value: &str,
    ) -> Result<(), HostError> {
        let sk = wide(subkey);
        let vn = value_name.map(wide);
        let data: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
        let mut hkey: isize = 0;
        unsafe {
            let rc = RegCreateKeyExW(
                hive,
                sk.as_ptr(),
                0,
                std::ptr::null_mut(),
                0,
                KEY_WRITE,
                std::ptr::null(),
                &mut hkey,
                std::ptr::null_mut(),
            );
            if rc != 0 {
                return Err(HostError::Registry(format!(
                    "RegCreateKeyExW({subkey}) failed: {rc}"
                )));
            }
            let rc = RegSetValueExW(
                hkey,
                vn.as_ref().map(|v| v.as_ptr()).unwrap_or(std::ptr::null()),
                0,
                REG_SZ,
                data.as_ptr() as *const u8,
                (data.len() * 2) as u32,
            );
            RegCloseKey(hkey);
            if rc != 0 {
                return Err(HostError::Registry(format!(
                    "RegSetValueExW({subkey}) failed: {rc}"
                )));
            }
        }
        Ok(())
    }

    pub fn get_default_value(hive: isize, subkey: &str) -> Result<Option<String>, HostError> {
        get_string(hive, subkey, None)
    }

    pub fn get_string(
        hive: isize,
        subkey: &str,
        value_name: Option<&str>,
    ) -> Result<Option<String>, HostError> {
        use std::os::windows::ffi::OsStringExt;
        let sk = wide(subkey);
        let vn = value_name.map(wide);
        let mut hkey: isize = 0;
        unsafe {
            let rc = RegOpenKeyExW(hive, sk.as_ptr(), 0, KEY_READ, &mut hkey);
            if rc == ERROR_FILE_NOT_FOUND {
                return Ok(None);
            }
            if rc != 0 {
                return Err(HostError::Registry(format!(
                    "RegOpenKeyExW({subkey}) failed: {rc}"
                )));
            }
            let mut typ: u32 = 0;
            let mut cb: u32 = 0;
            let rc = RegQueryValueExW(
                hkey,
                vn.as_ref().map(|v| v.as_ptr()).unwrap_or(std::ptr::null()),
                std::ptr::null_mut(),
                &mut typ,
                std::ptr::null_mut(),
                &mut cb,
            );
            if rc == ERROR_FILE_NOT_FOUND {
                RegCloseKey(hkey);
                return Ok(None);
            }
            if rc != 0 {
                RegCloseKey(hkey);
                return Err(HostError::Registry(format!(
                    "RegQueryValueExW(size, {subkey}) failed: {rc}"
                )));
            }
            let mut buf = vec![0u16; (cb as usize + 1) / 2 + 1];
            let mut cb2 = (buf.len() * 2) as u32;
            let rc = RegQueryValueExW(
                hkey,
                vn.as_ref().map(|v| v.as_ptr()).unwrap_or(std::ptr::null()),
                std::ptr::null_mut(),
                &mut typ,
                buf.as_mut_ptr() as *mut u8,
                &mut cb2,
            );
            RegCloseKey(hkey);
            if rc != 0 {
                return Err(HostError::Registry(format!(
                    "RegQueryValueExW(data, {subkey}) failed: {rc}"
                )));
            }
            let units = (cb2 as usize / 2).min(buf.len());
            let mut slice = &buf[..units];
            while slice.last() == Some(&0) {
                slice = &slice[..slice.len() - 1];
            }
            let os = std::ffi::OsString::from_wide(slice);
            Ok(Some(os.to_string_lossy().into_owned()))
        }
    }

    pub fn delete_tree(hive: isize, subkey: &str) -> Result<(), HostError> {
        let sk = wide(subkey);
        unsafe {
            let rc = RegDeleteTreeW(hive, sk.as_ptr());
            if rc != 0 && rc != ERROR_FILE_NOT_FOUND {
                return Err(HostError::Registry(format!(
                    "RegDeleteTreeW({subkey}) failed: {rc}"
                )));
            }
        }
        Ok(())
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn RegOpenKeyExW(
            hkey: isize,
            sub_key: *const u16,
            options: u32,
            sam: u32,
            result: *mut isize,
        ) -> i32;
    }
}

#[cfg(not(windows))]
pub(crate) mod reg {
    use super::HostError;
    pub const HIVE_CURRENT_USER: isize = 0;
    #[allow(dead_code)]
    pub const HIVE_LOCAL_MACHINE: isize = 0;

    fn unsupported() -> Result<(), HostError> {
        Err(HostError::Registry("Windows registry is Windows-only".into()))
    }
    pub fn set_default_value(_h: isize, _s: &str, _v: &str) -> Result<(), HostError> {
        unsupported()
    }
    pub fn set_string(_h: isize, _s: &str, _n: Option<&str>, _v: &str) -> Result<(), HostError> {
        unsupported()
    }
    pub fn get_default_value(_h: isize, _s: &str) -> Result<Option<String>, HostError> {
        unsupported()
    }
    pub fn get_string(_h: isize, _s: &str, _n: Option<&str>) -> Result<Option<String>, HostError> {
        unsupported()
    }
    pub fn delete_tree(_h: isize, _s: &str) -> Result<(), HostError> {
        unsupported()
    }
}

/// Expose registry helpers for the broker / tests (HKCU, HKLM constants).
pub use reg::{get_default_value, set_default_value};

/// Machine hive handle, used by the privileged broker for all-users registration.
pub const HIVE_CURRENT_USER: isize = reg::HIVE_CURRENT_USER;
pub const HIVE_LOCAL_MACHINE: isize = reg::HIVE_LOCAL_MACHINE;

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn manifests_have_required_shape() {
        let exe = PathBuf::from(r"C:\Program Files\MyDLM\mydlm-host.exe");
        let ids = vec!["abcdefghijklmnop".to_string(), "chrome-extension://zzzzzzzzzzzzzzzz/".into()];
        let chrome = chrome_manifest(&exe, &ids).unwrap();
        assert_eq!(chrome["name"], HOST_NAME);
        assert_eq!(chrome["type"], "stdio");
        assert_eq!(chrome["path"], exe.to_string_lossy().as_ref());
        assert_eq!(chrome["allowed_origins"][0], "chrome-extension://abcdefghijklmnop/");
        assert_eq!(chrome["allowed_origins"][1], "chrome-extension://zzzzzzzzzzzzzzzz/");
        let firefox = firefox_manifest(&exe, &ids).unwrap();
        assert_eq!(firefox["allowed_extensions"][0], "abcdefghijklmnop");
        assert_eq!(firefox["allowed_extensions"][1], "zzzzzzzzzzzzzzzz");
        assert!(firefox.get("allowed_origins").is_none());
    }

    #[test]
    fn write_manifests_creates_parsable_files() {
        let dir = tempfile::tempdir().unwrap();
        let exe = PathBuf::from(r"C:\MyDLM\mydlm-host.exe");
        let (c, f) = write_manifests(dir.path(), &exe, &["extid123".into()]).unwrap();
        let cv: Value = serde_json::from_slice(&std::fs::read(&c).unwrap()).unwrap();
        let fv: Value = serde_json::from_slice(&std::fs::read(&f).unwrap()).unwrap();
        assert_eq!(cv["name"], HOST_NAME);
        assert_eq!(fv["type"], "stdio");
    }

    #[cfg(windows)]
    #[test]
    fn registry_roundtrip_under_test_key() {
        let subkey = format!(r"Software\MyDLM\HostTest\{}", std::process::id());
        let _ = reg::delete_tree(reg::HIVE_CURRENT_USER, &subkey);
        assert!(reg::get_default_value(reg::HIVE_CURRENT_USER, &subkey).unwrap().is_none());
        reg::set_default_value(reg::HIVE_CURRENT_USER, &subkey, r"C:\x\com.mydlm.host.json").unwrap();
        assert_eq!(
            reg::get_default_value(reg::HIVE_CURRENT_USER, &subkey).unwrap().as_deref(),
            Some(r"C:\x\com.mydlm.host.json")
        );
        reg::set_string(reg::HIVE_CURRENT_USER, &subkey, Some("Named"), "value-2").unwrap();
        assert_eq!(
            reg::get_string(reg::HIVE_CURRENT_USER, &subkey, Some("Named")).unwrap().as_deref(),
            Some("value-2")
        );
        reg::delete_tree(reg::HIVE_CURRENT_USER, &subkey).unwrap();
        assert!(reg::get_default_value(reg::HIVE_CURRENT_USER, &subkey).unwrap().is_none());
    }
}
