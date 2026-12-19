//! Per-user registry helpers and mydlm:// protocol registration.
//!
//! mydlm:// lives under HKCU\Software\Classes\mydlm:
//!   (default)          = "URL:MyDLM Protocol"
//!   URL Protocol       = ""
//!   shell\open\command = "<handler exe>" "%1"

use std::path::Path;

use crate::error::BridgeError;

pub const PROTOCOL_NAME: &str = "mydlm";
pub const PROTOCOL_KEY: &str = r"Software\Classes\mydlm";
pub const PROTOCOL_DESCRIPTION: &str = "URL:MyDLM Protocol";

#[cfg(windows)]
mod platform {
    use super::BridgeError;

    pub const HIVE_CURRENT_USER: isize = 0x80000001u32 as i32 as isize;
    pub const HIVE_LOCAL_MACHINE: isize = 0x80000002u32 as i32 as isize;
    const KEY_READ: u32 = 0x20019;
    const KEY_WRITE: u32 = 0x20006;
    const REG_SZ: u32 = 1;
    const REG_DWORD: u32 = 4;
    const ERROR_FILE_NOT_FOUND: i32 = 2;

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
        fn RegOpenKeyExW(
            hkey: isize,
            sub_key: *const u16,
            options: u32,
            sam: u32,
            result: *mut isize,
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
        fn RegDeleteTreeW(hkey: isize, sub_key: *const u16) -> i32;
        fn RegCloseKey(hkey: isize) -> i32;
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn reg_err(op: &str, subkey: &str, rc: i32) -> BridgeError {
        BridgeError::Registry(format!("{op}({subkey}) failed: {rc}"))
    }

    pub fn set_string(
        hive: isize,
        subkey: &str,
        value_name: Option<&str>,
        value: &str,
    ) -> Result<(), BridgeError> {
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
                return Err(reg_err("RegCreateKeyExW", subkey, rc));
            }
            let rc = RegSetValueExW(
                hkey,
                vn.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
                0,
                REG_SZ,
                data.as_ptr() as *const u8,
                (data.len() * 2) as u32,
            );
            RegCloseKey(hkey);
            if rc != 0 {
                return Err(reg_err("RegSetValueExW", subkey, rc));
            }
        }
        Ok(())
    }

    pub fn set_dword(
        hive: isize,
        subkey: &str,
        value_name: Option<&str>,
        value: u32,
    ) -> Result<(), BridgeError> {
        let sk = wide(subkey);
        let vn = value_name.map(wide);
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
                return Err(reg_err("RegCreateKeyExW", subkey, rc));
            }
            let rc = RegSetValueExW(
                hkey,
                vn.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
                0,
                REG_DWORD,
                &value as *const u32 as *const u8,
                4,
            );
            RegCloseKey(hkey);
            if rc != 0 {
                return Err(reg_err("RegSetValueExW", subkey, rc));
            }
        }
        Ok(())
    }

    pub fn get_string(
        hive: isize,
        subkey: &str,
        value_name: Option<&str>,
    ) -> Result<Option<String>, BridgeError> {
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
                return Err(reg_err("RegOpenKeyExW", subkey, rc));
            }
            let vn_ptr = vn.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
            let mut typ: u32 = 0;
            let mut cb: u32 = 0;
            let rc = RegQueryValueExW(
                hkey,
                vn_ptr,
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
                return Err(reg_err("RegQueryValueExW(size)", subkey, rc));
            }
            if typ != REG_SZ {
                RegCloseKey(hkey);
                return Err(BridgeError::Registry(format!(
                    "registry value is not REG_SZ: {subkey}"
                )));
            }
            let mut buf = vec![0u16; (cb as usize + 1) / 2 + 1];
            let mut cb2 = (buf.len() * 2) as u32;
            let rc = RegQueryValueExW(
                hkey,
                vn_ptr,
                std::ptr::null_mut(),
                &mut typ,
                buf.as_mut_ptr() as *mut u8,
                &mut cb2,
            );
            RegCloseKey(hkey);
            if rc != 0 {
                return Err(reg_err("RegQueryValueExW(data)", subkey, rc));
            }
            let units = (cb2 as usize / 2).min(buf.len());
            let mut slice = &buf[..units];
            while slice.last() == Some(&0) {
                slice = &slice[..slice.len() - 1];
            }
            Ok(Some(
                std::ffi::OsString::from_wide(slice).to_string_lossy().into_owned(),
            ))
        }
    }

    pub fn get_dword(
        hive: isize,
        subkey: &str,
        value_name: Option<&str>,
    ) -> Result<Option<u32>, BridgeError> {
        let sk = wide(subkey);
        let vn = value_name.map(wide);
        let mut hkey: isize = 0;
        unsafe {
            let rc = RegOpenKeyExW(hive, sk.as_ptr(), 0, KEY_READ, &mut hkey);
            if rc == ERROR_FILE_NOT_FOUND {
                return Ok(None);
            }
            if rc != 0 {
                return Err(reg_err("RegOpenKeyExW", subkey, rc));
            }
            let mut typ: u32 = 0;
            let mut data = [0u8; 4];
            let mut cb: u32 = 4;
            let rc = RegQueryValueExW(
                hkey,
                vn.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
                std::ptr::null_mut(),
                &mut typ,
                data.as_mut_ptr(),
                &mut cb,
            );
            RegCloseKey(hkey);
            if rc == ERROR_FILE_NOT_FOUND {
                return Ok(None);
            }
            if rc != 0 {
                return Err(reg_err("RegQueryValueExW", subkey, rc));
            }
            if typ != REG_DWORD || cb != 4 {
                return Err(BridgeError::Registry(format!(
                    "registry value is not REG_DWORD: {subkey}"
                )));
            }
            Ok(Some(u32::from_le_bytes(data)))
        }
    }

    pub fn delete_tree(hive: isize, subkey: &str) -> Result<(), BridgeError> {
        let sk = wide(subkey);
        unsafe {
            let rc = RegDeleteTreeW(hive, sk.as_ptr());
            if rc != 0 && rc != ERROR_FILE_NOT_FOUND {
                return Err(reg_err("RegDeleteTreeW", subkey, rc));
            }
        }
        Ok(())
    }

    pub fn key_exists(hive: isize, subkey: &str) -> Result<bool, BridgeError> {
        let sk = wide(subkey);
        let mut hkey: isize = 0;
        unsafe {
            let rc = RegOpenKeyExW(hive, sk.as_ptr(), 0, KEY_READ, &mut hkey);
            if rc == 0 {
                RegCloseKey(hkey);
                Ok(true)
            } else if rc == ERROR_FILE_NOT_FOUND {
                Ok(false)
            } else {
                Err(reg_err("RegOpenKeyExW", subkey, rc))
            }
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use super::BridgeError;

    pub const HIVE_CURRENT_USER: isize = 0;
    pub const HIVE_LOCAL_MACHINE: isize = 0;

    fn unsupported() -> BridgeError {
        BridgeError::Registry("Windows registry is Windows-only".into())
    }

    pub fn set_string(
        _hive: isize,
        _subkey: &str,
        _value_name: Option<&str>,
        _value: &str,
    ) -> Result<(), BridgeError> {
        Err(unsupported())
    }

    pub fn set_dword(
        _hive: isize,
        _subkey: &str,
        _value_name: Option<&str>,
        _value: u32,
    ) -> Result<(), BridgeError> {
        Err(unsupported())
    }

    pub fn get_string(
        _hive: isize,
        _subkey: &str,
        _value_name: Option<&str>,
    ) -> Result<Option<String>, BridgeError> {
        Err(unsupported())
    }

    pub fn get_dword(
        _hive: isize,
        _subkey: &str,
        _value_name: Option<&str>,
    ) -> Result<Option<u32>, BridgeError> {
        Err(unsupported())
    }

    pub fn delete_tree(_hive: isize, _subkey: &str) -> Result<(), BridgeError> {
        Err(unsupported())
    }

    pub fn key_exists(_hive: isize, _subkey: &str) -> Result<bool, BridgeError> {
        Err(unsupported())
    }
}

pub use platform::{
    delete_tree as reg_delete_tree, get_dword as reg_get_dword, get_string as reg_get_string,
    key_exists as reg_key_exists, set_dword as reg_set_dword, set_string as reg_set_string,
    HIVE_CURRENT_USER, HIVE_LOCAL_MACHINE,
};

pub fn protocol_command(exe: &Path) -> Result<String, BridgeError> {
    let s = exe
        .to_str()
        .ok_or_else(|| BridgeError::Registry("protocol handler path is not valid UTF-8".into()))?;
    if s.contains('"') {
        return Err(BridgeError::Registry("protocol handler path contains a quote".into()));
    }
    Ok(format!("\"{s}\" \"%1\""))
}

/// Register the protocol under an explicit root key (tests use a scratch root).
pub fn register_protocol_at(root: &str, exe: &Path) -> Result<(), BridgeError> {
    reg_set_string(HIVE_CURRENT_USER, root, None, PROTOCOL_DESCRIPTION)?;
    reg_set_string(HIVE_CURRENT_USER, root, Some("URL Protocol"), "")?;
    let cmd_key = format!(r"{root}\shell\open\command");
    reg_set_string(HIVE_CURRENT_USER, &cmd_key, None, &protocol_command(exe)?)?;
    Ok(())
}

pub fn query_protocol_command_at(root: &str) -> Result<Option<String>, BridgeError> {
    reg_get_string(
        HIVE_CURRENT_USER,
        &format!(r"{root}\shell\open\command"),
        None,
    )
}

pub fn unregister_protocol_at(root: &str) -> Result<(), BridgeError> {
    reg_delete_tree(HIVE_CURRENT_USER, root)
}

pub fn register_protocol(exe: &Path) -> Result<(), BridgeError> {
    register_protocol_at(PROTOCOL_KEY, exe)
}

pub fn unregister_protocol() -> Result<(), BridgeError> {
    unregister_protocol_at(PROTOCOL_KEY)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn protocol_command_quotes_handler_and_placeholder() {
        let cmd = protocol_command(Path::new(r"C:\Program Files\MyDLM\mydlm-protocol.exe")).unwrap();
        assert_eq!(cmd, r#""C:\Program Files\MyDLM\mydlm-protocol.exe" "%1""#);
        assert!(protocol_command(Path::new("C:\\a\"b.exe")).is_err());
    }

    #[test]
    fn protocol_registration_roundtrip_under_scratch_key() {
        let root = format!(r"Software\MyDLM\BridgeProtoTest-{}", std::process::id());
        let _ = unregister_protocol_at(&root);
        let exe = Path::new(r"C:\Program Files\MyDLM\mydlm-protocol.exe");
        register_protocol_at(&root, exe).unwrap();
        assert_eq!(
            reg_get_string(HIVE_CURRENT_USER, &root, None).unwrap().as_deref(),
            Some(PROTOCOL_DESCRIPTION)
        );
        assert_eq!(
            reg_get_string(HIVE_CURRENT_USER, &root, Some("URL Protocol")).unwrap().as_deref(),
            Some("")
        );
        assert_eq!(
            query_protocol_command_at(&root).unwrap().as_deref(),
            Some(r#""C:\Program Files\MyDLM\mydlm-protocol.exe" "%1""#)
        );
        assert!(reg_key_exists(HIVE_CURRENT_USER, &root).unwrap());
        unregister_protocol_at(&root).unwrap();
        assert!(!reg_key_exists(HIVE_CURRENT_USER, &root).unwrap());
        assert_eq!(query_protocol_command_at(&root).unwrap(), None);
    }

    #[test]
    fn dword_roundtrip_under_scratch_key() {
        let root = format!(r"Software\MyDLM\BridgeDwordTest-{}", std::process::id());
        let _ = reg_delete_tree(HIVE_CURRENT_USER, &root);
        reg_set_dword(HIVE_CURRENT_USER, &root, Some("Contexts"), 0xF3).unwrap();
        assert_eq!(reg_get_dword(HIVE_CURRENT_USER, &root, Some("Contexts")).unwrap(), Some(0xF3));
        assert_eq!(reg_get_dword(HIVE_CURRENT_USER, &root, Some("Missing")).unwrap(), None);
        reg_delete_tree(HIVE_CURRENT_USER, &root).unwrap();
        assert!(!reg_key_exists(HIVE_CURRENT_USER, &root).unwrap());
    }
}
