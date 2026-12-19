//! Minimal `GUID` for raw COM plumbing (matches the Win32 16-byte layout).

use std::ffi::c_void;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Guid {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

impl Guid {
    #[allow(clippy::too_many_arguments)]
    pub const fn new(d1: u32, d2: u16, d3: u16, b0: u8, b1: u8, b2: u8, b3: u8, b4: u8, b5: u8, b6: u8, b7: u8) -> Self {
        Self { data1: d1, data2: d2, data3: d3, data4: [b0, b1, b2, b3, b4, b5, b6, b7] }
    }

    /// Registry string form: `{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}`.
    pub fn to_reg_string(&self) -> String {
        format!(
            "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
            self.data1,
            self.data2,
            self.data3,
            self.data4[0],
            self.data4[1],
            self.data4[2],
            self.data4[3],
            self.data4[4],
            self.data4[5],
            self.data4[6],
            self.data4[7]
        )
    }
}

pub const GUID_NULL: Guid = Guid::new(0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
pub const IID_IUNKNOWN: Guid = Guid::new(0, 0, 0, 0xC0, 0, 0, 0, 0, 0, 0, 0x46);
pub const IID_IDISPATCH: Guid = Guid::new(0x0002_0400, 0, 0, 0xC0, 0, 0, 0, 0, 0, 0, 0x46);
pub const IID_ICLASSFACTORY: Guid = Guid::new(0x0000_0001, 0, 0, 0xC0, 0, 0, 0, 0, 0, 0, 0x46);

/// Own identifiers (clean-room: nothing here overlaps an IDM GUID).
pub const CLSID_CONTEXT_MENU: Guid = Guid::new(0x6D2B_7C41, 0x9A5E, 0x4E0B, 0x8D, 0x3F, 0x5C, 0x1A, 0x2B, 0x3D, 0x4E, 0x70);
pub const CLSID_AUTOMATION: Guid = Guid::new(0x6D2B_7C51, 0x9A5E, 0x4E0B, 0x8D, 0x3F, 0x5C, 0x1A, 0x2B, 0x3D, 0x4E, 0x71);
pub const LIBID_COM: Guid = Guid::new(0x6D2B_7C52, 0x9A5E, 0x4E0B, 0x8D, 0x3F, 0x5C, 0x1A, 0x2B, 0x3D, 0x4E, 0x72);
pub const IID_ISHELLEXTINIT: Guid = Guid::new(0x0002_14E8, 0, 0, 0xC0, 0, 0, 0, 0, 0, 0, 0x46);
pub const IID_ICONTEXTMENU: Guid = Guid::new(0x0002_14E4, 0, 0, 0xC0, 0, 0, 0, 0, 0, 0, 0x46);

pub type Hresult = i32;
pub type Hwnd = isize;

pub const S_OK: Hresult = 0;
pub const S_FALSE: Hresult = 1;
pub const E_NOTIMPL: Hresult = 0x8000_4001u32 as i32;
pub const E_NOINTERFACE: Hresult = 0x8000_4002u32 as i32;
pub const E_POINTER: Hresult = 0x8000_4003u32 as i32;
pub const E_FAIL: Hresult = 0x8000_4005u32 as i32;
pub const E_INVALIDARG: Hresult = 0x8007_0057u32 as i32;
pub const DISP_E_MEMBERNOTFOUND: Hresult = 0x8002_0003u32 as i32;
pub const DISP_E_PARAMNOTFOUND: Hresult = 0x8002_0004u32 as i32;
pub const DISP_E_TYPEMISMATCH: Hresult = 0x8002_0005u32 as i32;
pub const DISP_E_UNKNOWNNAME: Hresult = 0x8002_0006u32 as i32;
pub const DISP_E_EXCEPTION: Hresult = 0x8002_0009u32 as i32;
pub const DISP_E_BADPARAMCOUNT: Hresult = 0x8002_000Eu32 as i32;
pub const CLASS_E_NOAGGREGATION: Hresult = 0x8004_0110u32 as i32;
pub const CLASS_E_CLASSNOTAVAILABLE: Hresult = 0x8004_0111u32 as i32;
pub const REGDB_E_IIDNOTREG: Hresult = 0x8004_01BBu32 as i32;

/// `IUnknown` vtable prefix shared by every COM interface we implement.
#[repr(C)]
pub struct IUnknownVtbl {
    pub query_interface: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> Hresult,
    pub add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    pub release: unsafe extern "system" fn(*mut c_void) -> u32,
}

/// Bytes worth of `GUID` comparison without pulling in a windows crate.
pub unsafe fn guid_eq(a: *const Guid, b: &Guid) -> bool {
    !a.is_null() && *a == *b
}

pub fn write_out(ppv: *mut *mut c_void, value: *mut c_void) {
    if !ppv.is_null() {
        unsafe { *ppv = value };
    }
}
