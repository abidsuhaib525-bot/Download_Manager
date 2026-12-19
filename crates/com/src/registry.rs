//! Per-user COM registration helpers (raw advapi32, no external crates).
//!
//! Production root is `Software\\Classes` under HKCU; tests pass a scratch root
//! under `Software\\MyDLM\\...` so the real classes tree is never touched.

use crate::error::{ComError, ComResult};
use crate::guid::{CLSID_AUTOMATION, LIBID_COM};

pub const PROD_CLASSES_ROOT: &str = r"Software\Classes";
pub const AUTOMATION_PROGID: &str = "MyDLM.Automation";
pub const AUTOMATION_DESCRIPTION: &str = "MyDLM Automation";
pub const TYPELIB_DESCRIPTION: &str = "MyDLM Automation Library";
pub const TYPELIB_VERSION: &str = "1.0";

#[cfg(windows)]
mod win {
    use super::*;

    const HKEY_CURRENT_USER: isize = 0x8000_0001u32 as i32 as isize;
    const KEY_WRITE: u32 = 0x20006;
    const KEY_READ: u32 = 0x20019;
    const KEY_ALL_ACCESS: u32 = 0xF003F;
    const REG_SZ: u32 = 1;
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

    fn err(op: &str, key: &str, rc: i32) -> ComError {
        ComError::Registry(format!("{op}({key}) failed: {rc}"))
    }

    pub fn set_string(subkey: &str, value_name: Option<&str>, value: &str) -> ComResult<()> {
        let sk = wide(subkey);
        let vn = value_name.map(wide);
        let data: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
        let mut hkey: isize = 0;
        unsafe {
            let rc = RegCreateKeyExW(
                HKEY_CURRENT_USER,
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
                return Err(err("RegCreateKeyExW", subkey, rc));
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
                return Err(err("RegSetValueExW", subkey, rc));
            }
        }
        Ok(())
    }

    pub fn get_string(subkey: &str, value_name: Option<&str>) -> ComResult<Option<String>> {
        let sk = wide(subkey);
        let vn = value_name.map(wide);
        let mut hkey: isize = 0;
        unsafe {
            let rc = RegOpenKeyExW(HKEY_CURRENT_USER, sk.as_ptr(), 0, KEY_READ, &mut hkey);
            if rc == ERROR_FILE_NOT_FOUND {
                return Ok(None);
            }
            if rc != 0 {
                return Err(err("RegOpenKeyExW", subkey, rc));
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
                return Err(err("RegQueryValueExW(size)", subkey, rc));
            }
            if typ != REG_SZ {
                RegCloseKey(hkey);
                return Err(ComError::Registry(format!(
                    "registry value is not REG_SZ: {subkey}"
                )));
            }
            let mut buf = vec![0u16; (cb as usize / 2).max(1)];
            let rc = RegQueryValueExW(
                hkey,
                vn_ptr,
                std::ptr::null_mut(),
                &mut typ,
                buf.as_mut_ptr() as *mut u8,
                &mut cb,
            );
            RegCloseKey(hkey);
            if rc != 0 {
                return Err(err("RegQueryValueExW(data)", subkey, rc));
            }
            let units = (cb as usize / 2).min(buf.len());
            let slice = &buf[..units];
            let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
            Ok(Some(String::from_utf16_lossy(&slice[..end])))
        }
    }

    pub fn delete_tree(subkey: &str) -> ComResult<()> {
        let sk = wide(subkey);
        let mut hkey: isize = 0;
        unsafe {
            let rc = RegOpenKeyExW(HKEY_CURRENT_USER, sk.as_ptr(), 0, KEY_ALL_ACCESS, &mut hkey);
            if rc == ERROR_FILE_NOT_FOUND {
                return Ok(());
            }
            let rc2 = if rc == 0 {
                RegDeleteTreeW(hkey, std::ptr::null())
            } else {
                rc
            };
            RegCloseKey(hkey);
            if rc != 0 && rc != ERROR_FILE_NOT_FOUND {
                return Err(err("RegOpenKeyExW", subkey, rc));
            }
            if rc2 != 0 {
                return Err(err("RegDeleteTreeW", subkey, rc2));
            }
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod win {
    use super::*;

    pub fn set_string(_subkey: &str, _value_name: Option<&str>, _value: &str) -> ComResult<()> {
        Err(ComError::Registry("registry is Windows-only".into()))
    }
    pub fn get_string(_subkey: &str, _value_name: Option<&str>) -> ComResult<Option<String>> {
        Err(ComError::Registry("registry is Windows-only".into()))
    }
    pub fn delete_tree(_subkey: &str) -> ComResult<()> {
        Err(ComError::Registry("registry is Windows-only".into()))
    }
}

pub use win::{delete_tree, get_string, set_string};

fn join(root: &str, tail: &str) -> String {
    format!("{root}\\{tail}")
}

/// Register the `MyDLM.Automation` ProgID, CLSID (InprocServer32 -> `dll_path`),
/// and optional type library under `root` (HKCU-relative).
pub fn register_automation_at(root: &str, dll_path: &str, tlb_path: Option<&str>) -> ComResult<()> {
    let progid = join(root, AUTOMATION_PROGID);
    set_string(&progid, None, AUTOMATION_DESCRIPTION)?;
    set_string(&progid, Some("CLSID"), &CLSID_AUTOMATION.to_reg_string())?;

    let clsid = join(root, &format!("CLSID\\{}", CLSID_AUTOMATION.to_reg_string()));
    set_string(&clsid, None, AUTOMATION_DESCRIPTION)?;
    set_string(&clsid, Some("ProgID"), AUTOMATION_PROGID)?;
    set_string(&clsid, Some("TypeLib"), &LIBID_COM.to_reg_string())?;
    set_string(&clsid, Some("Version"), TYPELIB_VERSION)?;
    let inproc = join(&clsid, "InprocServer32");
    set_string(&inproc, None, dll_path)?;
    set_string(&inproc, Some("ThreadingModel"), "Apartment")?;

    if let Some(tlb) = tlb_path {
        let lib = join(root, &format!("TypeLib\\{}", LIBID_COM.to_reg_string()));
        let ver = join(&lib, TYPELIB_VERSION);
        set_string(&ver, None, TYPELIB_DESCRIPTION)?;
        let plat = join(&ver, "0\\win64");
        set_string(&plat, None, tlb)?;
    }
    Ok(())
}

pub fn unregister_automation_at(root: &str) -> ComResult<()> {
    delete_tree(&join(root, &format!("CLSID\\{}", CLSID_AUTOMATION.to_reg_string())))?;
    delete_tree(&join(root, &format!("TypeLib\\{}", LIBID_COM.to_reg_string())))?;
    delete_tree(&join(root, AUTOMATION_PROGID))?;
    Ok(())
}

/// True when every automation registry value under `root` is in place.
pub fn automation_registered_at(root: &str, dll_path: &str) -> ComResult<bool> {
    let progid = join(root, AUTOMATION_PROGID);
    let inproc = join(
        root,
        &format!("CLSID\\{}\\InprocServer32", CLSID_AUTOMATION.to_reg_string()),
    );
    Ok(get_string(&progid, Some("CLSID"))?.as_deref() == Some(CLSID_AUTOMATION.to_reg_string().as_str())
        && get_string(&inproc, None)?.as_deref() == Some(dll_path))
}
