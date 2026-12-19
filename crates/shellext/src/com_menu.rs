//! Raw COM in-proc server object for the Explorer context menu.
//!
//! Implements `IShellExtInit` and `IContextMenu` on one object:
//! - `Initialize`: pulls CF_HDROP paths from the shell `IDataObject`.
//! - `QueryContextMenu`: inserts "Download with MyDLM".
//! - `InvokeCommand`: resolves .url/.html/folder selections to URLs and
//!   enqueues them through the engine pipe.
//! - `GetCommandString`: verb "download" + help text (ANSI + Unicode).

use std::ffi::{c_void, CStr};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

use mydlm_classify::FileTypeDb;
use mydlm_com::guid::*;

use crate::context_menu::{dispatch_selection, MENU_HELP, MENU_LABEL, MENU_VERB};
use crate::selection::MAX_SELECTION_ITEMS;

#[link(name = "shell32")]
extern "system" {
    fn DragQueryFileW(hdrop: isize, ifile: u32, lpsz_file: *mut u16, cch: u32) -> u32;
}

#[link(name = "user32")]
extern "system" {
    fn InsertMenuW(hmenu: isize, position: u32, flags: u32, id_new_item: usize, new_item: *const u16) -> i32;
}

#[link(name = "ole32")]
extern "system" {
    fn ReleaseStgMedium(pmedium: *mut StgMedium);
}

const CF_HDROP: u16 = 15;
const DVASPECT_CONTENT: u32 = 1;
const TYMED_HGLOBAL: u32 = 1;
const MF_BYPOSITION: u32 = 0x0400;
const MF_STRING: u32 = 0x0000;
const GCS_VERBA: u32 = 0x0;
const GCS_HELPTEXTA: u32 = 0x1;
const GCS_VALIDATEA: u32 = 0x2;
const GCS_VERBW: u32 = 0x4;
const GCS_HELPTEXTW: u32 = 0x5;
const GCS_VALIDATEW: u32 = 0x6;

#[repr(C)]
struct FormatEtc {
    cf_format: u16,
    ptd: *mut c_void,
    dw_aspect: u32,
    lindex: i32,
    tymed: u32,
}

// Layouts verified against the Windows SDK:
// STGMEDIUM = { DWORD tymed; union { ... HGLOBAL hGlobal; }; IUnknown *pUnk; }.
#[repr(C)]
struct StgMedium {
    tymed: u32,
    _pad: u32,
    data: isize,
    unk: *mut c_void,
}

#[repr(C)]
struct IDataObjectVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> Hresult,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    get_data: unsafe extern "system" fn(*mut c_void, *const FormatEtc, *mut StgMedium) -> Hresult,
}

#[repr(C)]
pub struct CMInvokeCommandInfo {
    pub cb_size: u32,
    pub f_mask: u32,
    pub hwnd: isize,
    pub lp_verb: *const u8,
    pub lp_parameters: *const u8,
    pub lp_directory: *const u8,
    pub n_show: i32,
    pub dw_hot_key: u32,
    pub h_icon: isize,
}

#[repr(C)]
pub struct InterfaceSlot {
    pub vtbl: *const c_void,
    pub outer: *mut ContextMenuObj,
}

#[repr(C)]
pub struct ContextMenuObj {
    pub init_slot: InterfaceSlot,
    pub menu_slot: InterfaceSlot,
    refcount: AtomicU32,
    selection: Mutex<Vec<String>>,
    id_cmd_first: Mutex<u32>,
}

#[repr(C)]
pub struct IShellExtInitVtbl {
    pub query_interface: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> Hresult,
    pub add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    pub release: unsafe extern "system" fn(*mut c_void) -> u32,
    pub initialize: unsafe extern "system" fn(*mut c_void, isize, *mut c_void, isize) -> Hresult,
}

#[repr(C)]
pub struct IContextMenuVtbl {
    pub query_interface: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> Hresult,
    pub add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    pub release: unsafe extern "system" fn(*mut c_void) -> u32,
    pub query_context_menu:
        unsafe extern "system" fn(*mut c_void, isize, u32, u32, u32, u32) -> Hresult,
    pub invoke_command: unsafe extern "system" fn(*mut c_void, *const CMInvokeCommandInfo) -> Hresult,
    pub get_command_string:
        unsafe extern "system" fn(*mut c_void, u32, u32, *mut c_void, *mut u16, u32) -> Hresult,
}

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

/// Number of live context-menu objects (for DllCanUnloadNow).
pub fn live_objects() -> u32 {
    LIVE_OBJECTS.load(Ordering::SeqCst)
}

static INIT_VTBL: IShellExtInitVtbl = IShellExtInitVtbl {
    query_interface,
    add_ref,
    release,
    initialize,
};

static MENU_VTBL: IContextMenuVtbl = IContextMenuVtbl {
    query_interface,
    add_ref,
    release,
    query_context_menu,
    invoke_command,
    get_command_string,
};

unsafe fn slot_outer(this: *mut c_void) -> *mut ContextMenuObj {
    (*(this as *const InterfaceSlot)).outer
}

unsafe fn obj_from(this: *mut c_void) -> &'static ContextMenuObj {
    &*slot_outer(this)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Create a context-menu object with one reference; returns the IShellExtInit
/// interface pointer (also valid as IUnknown).
pub fn create_context_menu() -> *mut c_void {
    let raw = Box::into_raw(Box::new(ContextMenuObj {
        init_slot: InterfaceSlot { vtbl: &INIT_VTBL as *const IShellExtInitVtbl as *const c_void, outer: std::ptr::null_mut() },
        menu_slot: InterfaceSlot { vtbl: &MENU_VTBL as *const IContextMenuVtbl as *const c_void, outer: std::ptr::null_mut() },
        refcount: AtomicU32::new(1),
        selection: Mutex::new(Vec::new()),
        id_cmd_first: Mutex::new(0),
    }));
    LIVE_OBJECTS.fetch_add(1, Ordering::SeqCst);
    unsafe {
        (*raw).init_slot.outer = raw;
        (*raw).menu_slot.outer = raw;
    }
    raw as *mut c_void
}

/// IClassFactory creator for CLSID_CONTEXT_MENU.
pub fn context_menu_creator(riid: &Guid, ppv: *mut *mut c_void) -> Hresult {
    if ppv.is_null() {
        return E_POINTER;
    }
    let raw = create_context_menu();
    let obj = raw as *mut ContextMenuObj;
    unsafe {
        if *riid == IID_IUNKNOWN || *riid == IID_ISHELLEXTINIT {
            *ppv = raw;
            S_OK
        } else if *riid == IID_ICONTEXTMENU {
            *ppv = &mut (*obj).menu_slot as *mut InterfaceSlot as *mut c_void;
            S_OK
        } else {
            *ppv = std::ptr::null_mut();
            release(raw);
            E_NOINTERFACE
        }
    }
}

unsafe extern "system" fn query_interface(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> Hresult {
    if this.is_null() || riid.is_null() || ppv.is_null() {
        return E_INVALIDARG;
    }
    *ppv = std::ptr::null_mut();
    let obj = slot_outer(this);
    let g = &*riid;
    let out = if *g == IID_IUNKNOWN {
        obj as *mut c_void
    } else if *g == IID_ISHELLEXTINIT {
        &mut (*obj).init_slot as *mut InterfaceSlot as *mut c_void
    } else if *g == IID_ICONTEXTMENU {
        &mut (*obj).menu_slot as *mut InterfaceSlot as *mut c_void
    } else {
        return E_NOINTERFACE;
    };
    (*obj).refcount.fetch_add(1, Ordering::SeqCst);
    *ppv = out;
    S_OK
}

unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    let obj = slot_outer(this);
    (*obj).refcount.fetch_add(1, Ordering::SeqCst) + 1
}

unsafe extern "system" fn release(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    let obj = slot_outer(this);
    if obj.is_null() {
        return 0;
    }
    let prev = (*obj).refcount.fetch_sub(1, Ordering::SeqCst);
    if prev == 1 {
        drop(Box::from_raw(obj));
        LIVE_OBJECTS.fetch_sub(1, Ordering::SeqCst);
        0
    } else {
        prev - 1
    }
}

unsafe extern "system" fn initialize(
    this: *mut c_void,
    _hwnd: isize,
    pdtobj: *mut c_void,
    _hkey_prog_id: isize,
) -> Hresult {
    if this.is_null() || pdtobj.is_null() {
        return E_INVALIDARG;
    }
    let obj = obj_from(this);
    let fe = FormatEtc {
        cf_format: CF_HDROP,
        ptd: std::ptr::null_mut(),
        dw_aspect: DVASPECT_CONTENT,
        lindex: -1,
        tymed: TYMED_HGLOBAL,
    };
    let mut medium = StgMedium { tymed: 0, _pad: 0, data: 0, unk: std::ptr::null_mut() };
    let data_vtbl = *(pdtobj as *const *const IDataObjectVtbl);
    if data_vtbl.is_null() {
        return E_FAIL;
    }
    let hr = ((*data_vtbl).get_data)(pdtobj, &fe, &mut medium);
    if hr < 0 {
        return hr;
    }
    if medium.data == 0 {
        ReleaseStgMedium(&mut medium);
        return E_FAIL;
    }
    let hdrop = medium.data;
    let total = DragQueryFileW(hdrop, 0xFFFF_FFFF, std::ptr::null_mut(), 0) as usize;
    let take = total.min(MAX_SELECTION_ITEMS);
    let mut paths = Vec::with_capacity(take);
    for i in 0..take {
        let need = DragQueryFileW(hdrop, i as u32, std::ptr::null_mut(), 0) as usize;
        if need == 0 || need > 32_768 {
            continue;
        }
        let mut buf = vec![0u16; need + 1];
        let got = DragQueryFileW(hdrop, i as u32, buf.as_mut_ptr(), (need + 1) as u32) as usize;
        if got == 0 {
            continue;
        }
        let units = got.min(need).min(buf.len());
        paths.push(String::from_utf16_lossy(&buf[..units]));
    }
    ReleaseStgMedium(&mut medium);

    let mut slot = obj.selection.lock().unwrap_or_else(|e| e.into_inner());
    *slot = paths;
    S_OK
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

unsafe extern "system" fn query_context_menu(
    this: *mut c_void,
    hmenu: isize,
    index_menu: u32,
    id_cmd_first: u32,
    id_cmd_last: u32,
    _flags: u32,
) -> Hresult {
    if this.is_null() || hmenu == 0 {
        return E_INVALIDARG;
    }
    let obj = obj_from(this);
    let has_items = !lock(&obj.selection).is_empty();
    if !has_items {
        return S_OK;
    }
    if id_cmd_first > id_cmd_last {
        return E_INVALIDARG;
    }
    let label = wide(MENU_LABEL);
    let ok = InsertMenuW(
        hmenu,
        index_menu,
        MF_BYPOSITION | MF_STRING,
        id_cmd_first as usize,
        label.as_ptr(),
    );
    if ok == 0 {
        return E_FAIL;
    }
    *lock(&obj.id_cmd_first) = id_cmd_first;
    // One command added -> return offset+1 as MAKEINTRESOURCE.
    1
}

unsafe extern "system" fn invoke_command(
    this: *mut c_void,
    pici: *const CMInvokeCommandInfo,
) -> Hresult {
    if this.is_null() || pici.is_null() {
        return E_INVALIDARG;
    }
    let obj = obj_from(this);
    let ici = &*pici;
    if (ici.cb_size as usize) < std::mem::size_of::<CMInvokeCommandInfo>() {
        return E_INVALIDARG;
    }
    if ici.lp_verb.is_null() {
        return E_INVALIDARG;
    }
    let verb_addr = ici.lp_verb as usize;
    if (verb_addr >> 16) == 0 {
        let lo = (verb_addr & 0xFFFF) as u32;
        let stored = *lock(&obj.id_cmd_first);
        if lo != 0 && (stored == 0 || lo != stored) {
            return E_INVALIDARG;
        }
    } else {
        let verb = CStr::from_ptr(ici.lp_verb as *const i8).to_string_lossy();
        if !verb.eq_ignore_ascii_case(MENU_VERB) && !verb.eq_ignore_ascii_case(MENU_LABEL) {
            return E_INVALIDARG;
        }
    }
    let paths = lock(&obj.selection).clone();
    if paths.is_empty() {
        return S_FALSE;
    }
    let db = FileTypeDb::builtin();
    let Ok(mut engine) = mydlm_com::connect_engine(None, 3, 30) else {
        return E_FAIL;
    };
    let report = dispatch_selection(&mut engine, &db, &paths);
    if report.queued_count() > 0 {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe fn copy_wide(s: &str, out: *mut u16, cch_max: u32) -> Hresult {
    if out.is_null() || cch_max == 0 {
        return E_INVALIDARG;
    }
    let w: Vec<u16> = s.encode_utf16().collect();
    let cap = cch_max as usize;
    let n = w.len().min(cap.saturating_sub(1));
    std::ptr::copy_nonoverlapping(w.as_ptr(), out, n);
    *out.add(n) = 0;
    S_OK
}

unsafe fn copy_ansi(s: &str, out: *mut u8, cch_max: u32) -> Hresult {
    if out.is_null() || cch_max == 0 {
        return E_INVALIDARG;
    }
    let b = s.as_bytes();
    let cap = cch_max as usize;
    let n = b.len().min(cap.saturating_sub(1));
    std::ptr::copy_nonoverlapping(b.as_ptr(), out, n);
    *out.add(n) = 0;
    S_OK
}

unsafe extern "system" fn get_command_string(
    this: *mut c_void,
    u_cmd: u32,
    u_flags: u32,
    _pw_reserved: *mut c_void,
    psz_name: *mut u16,
    cch_max: u32,
) -> Hresult {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let obj = obj_from(this);
    let stored = *lock(&obj.id_cmd_first);
    if u_cmd != 0 && u_cmd != stored {
        return E_INVALIDARG;
    }
    match u_flags {
        GCS_VERBW => copy_wide(MENU_VERB, psz_name, cch_max),
        GCS_HELPTEXTW => copy_wide(MENU_HELP, psz_name, cch_max),
        GCS_VERBA => copy_ansi(MENU_VERB, psz_name as *mut u8, cch_max),
        GCS_HELPTEXTA => copy_ansi(MENU_HELP, psz_name as *mut u8, cch_max),
        GCS_VALIDATEA | GCS_VALIDATEW => S_OK,
        _ => E_NOTIMPL,
    }
}
