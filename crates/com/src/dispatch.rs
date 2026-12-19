//! `MyDLM.Automation` — an `IDispatch`-only COM automation object.
//!
//! Methods (DISPIDs):
//!   1 Ping() -> VARIANT_BOOL
//!   2 AddDownload(url, [destination], [referer], [cookie]) -> BSTR jobId
//!   3 GetVersion() -> BSTR
//!
//! Creation: `create_automation(pipe)` returns a raw `IDispatch*` with one ref.
//! `pipe` None resolves to the test override, then `MYDLM_ENGINE_PIPE`, then the
//! default engine pipe.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use mydlm_bridge::BridgeRequest;
use mydlm_host::{EngineLink, EnginePipe};
use serde_json::{json, Value};

use crate::error::{ComError, ComResult};
use crate::guid::*;

pub const DISPID_PING: i32 = 1;
pub const DISPID_ADD_DOWNLOAD: i32 = 2;
pub const DISPID_GET_VERSION: i32 = 3;
pub const AUTOMATION_VERSION: &str = "1.0.0";

const VT_EMPTY: u16 = 0;
const VT_NULL: u16 = 1;
const VT_BSTR: u16 = 8;
const VT_BOOL: u16 = 11;
const VT_ERROR: u16 = 10;

const DISPATCH_METHOD: u16 = 0x1;
const DISPATCH_PROPERTYGET: u16 = 0x2;

pub const DISPID_UNKNOWN: i32 = -1;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Variant {
    pub vt: u16,
    pub w_reserved1: u16,
    pub w_reserved2: u16,
    pub w_reserved3: u16,
    pub data: [u64; 2],
}

impl Variant {
    pub const fn empty() -> Self {
        Self { vt: VT_EMPTY, w_reserved1: 0, w_reserved2: 0, w_reserved3: 0, data: [0, 0] }
    }

    fn set_bool(&mut self, value: bool) {
        *self = Self {
            vt: VT_BOOL,
            w_reserved1: 0,
            w_reserved2: 0,
            w_reserved3: 0,
            data: [(if value { 0xFFFFu64 } else { 0 }), 0],
        };
    }

    fn set_bstr(&mut self, bstr: *mut u16) {
        *self = Self {
            vt: VT_BSTR,
            w_reserved1: 0,
            w_reserved2: 0,
            w_reserved3: 0,
            data: [bstr as usize as u64, 0],
        };
    }
}

#[repr(C)]
pub struct DispParams {
    pub rgvarg: *mut Variant,
    pub rgdispid_named_args: *mut i32,
    pub c_args: u32,
    pub c_named_args: u32,
}

#[repr(C)]
pub struct ExcepInfo {
    pub w_code: u16,
    pub w_reserved: u16,
    pub bstr_source: *mut u16,
    pub bstr_description: *mut u16,
    pub bstr_help_file: *mut u16,
    pub dw_help_context: u32,
    pub pv_reserved: *mut c_void,
    pub pfn_deferred_fill_in: *mut c_void,
    pub scode: i32,
}

#[repr(C)]
pub struct IDispatchVtbl {
    pub query_interface: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> Hresult,
    pub add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    pub release: unsafe extern "system" fn(*mut c_void) -> u32,
    pub get_type_info_count: unsafe extern "system" fn(*mut c_void, *mut u32) -> Hresult,
    pub get_type_info: unsafe extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void) -> Hresult,
    pub get_ids_of_names: unsafe extern "system" fn(
        *mut c_void,
        *const Guid,
        *mut *const u16,
        u32,
        u32,
        *mut i32,
    ) -> Hresult,
    pub invoke: unsafe extern "system" fn(
        *mut c_void,
        i32,
        *const Guid,
        u32,
        u16,
        *mut DispParams,
        *mut Variant,
        *mut ExcepInfo,
        *mut u32,
    ) -> Hresult,
}

#[link(name = "oleaut32")]
extern "system" {
    fn SysAllocStringLen(psz: *const u16, len: u32) -> *mut u16;
    fn SysStringLen(bstr: *const u16) -> u32;
    fn SysFreeString(bstr: *mut u16);
}

/// Own a BSTR briefly and copy it into a Rust `String`.
pub unsafe fn bstr_to_string(bstr: *const u16) -> String {
    if bstr.is_null() {
        return String::new();
    }
    let len = SysStringLen(bstr) as usize;
    if len == 0 {
        return String::new();
    }
    let slice = std::slice::from_raw_parts(bstr, len);
    String::from_utf16_lossy(slice)
}

/// Allocate a fresh BSTR (caller owns it; free with `free_bstr` or VariantClear).
pub fn string_to_bstr(s: &str) -> *mut u16 {
    let wide: Vec<u16> = s.encode_utf16().collect();
    // Non-null pointer with len 0 keeps every oleaut32 implementation happy.
    static EMPTY: [u16; 1] = [0];
    let ptr = if wide.is_empty() { EMPTY.as_ptr() } else { wide.as_ptr() };
    unsafe { SysAllocStringLen(ptr, wide.len() as u32) }
}

pub fn free_bstr(bstr: *mut u16) {
    if !bstr.is_null() {
        unsafe { SysFreeString(bstr) };
    }
}

// ---------------------------------------------------------------------------
// Engine resolution + core methods (testable without COM).
// ---------------------------------------------------------------------------

static PIPE_OVERRIDE: OnceLock<Mutex<Option<String>>> = OnceLock::new();
static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

/// Number of live automation objects in this module (for DllCanUnloadNow).
pub fn dispatch_live_objects() -> u32 {
    LIVE_OBJECTS.load(Ordering::SeqCst)
}

fn override_slot() -> &'static Mutex<Option<String>> {
    PIPE_OVERRIDE.get_or_init(|| Mutex::new(None))
}

/// Point automation objects at a specific engine pipe (tests / custom hosts).
pub fn set_engine_pipe_override(pipe: Option<&str>) {
    let mut slot = override_slot().lock().unwrap_or_else(|e| e.into_inner());
    *slot = pipe.map(str::to_owned);
}

/// Effective engine pipe: explicit arg > test override > `MYDLM_ENGINE_PIPE` > default.
pub fn resolve_engine_pipe(explicit: Option<&str>) -> String {
    if let Some(p) = explicit {
        return p.to_string();
    }
    if let Some(p) = override_slot().lock().unwrap_or_else(|e| e.into_inner()).clone() {
        return p;
    }
    if let Ok(p) = std::env::var("MYDLM_ENGINE_PIPE") {
        if !p.trim().is_empty() {
            return p;
        }
    }
    mydlm_host::DEFAULT_ENGINE_PIPE.to_string()
}

/// Connect to the engine pipe with a short bounded retry.
pub fn connect_engine(pipe: Option<&str>, attempts: u32, delay_ms: u64) -> ComResult<EnginePipe> {
    let name = resolve_engine_pipe(pipe);
    EnginePipe::connect_with_retry(
        &name,
        attempts.max(1),
        std::time::Duration::from_millis(delay_ms.min(2000)),
    )
    .map_err(|e| ComError::Pipe(e.to_string()))
}

pub fn ping(engine: &mut dyn EngineLink) -> bool {
    match engine.request(&json!({ "op": "ping" })) {
        Ok(v) => v.get("ok").and_then(Value::as_bool) == Some(true),
        Err(_) => false,
    }
}

/// Validate and build the enqueue request (no engine contact).
pub fn build_request(
    url: &str,
    destination: Option<&str>,
    referer: Option<&str>,
    cookie: Option<&str>,
) -> ComResult<BridgeRequest> {
    let mut req = BridgeRequest::new(url.trim())?;
    req = req.with_destination(destination)?;
    req = req.with_referer(referer)?;
    if let Some(c) = cookie.map(str::trim).filter(|s| !s.is_empty()) {
        req = req.header("Cookie", c)?;
    }
    Ok(req)
}

/// Enqueue one HTTP(S) download through the same validation path as the bridge.
pub fn add_download(
    engine: &mut dyn EngineLink,
    url: &str,
    destination: Option<&str>,
    referer: Option<&str>,
    cookie: Option<&str>,
) -> ComResult<String> {
    let req = build_request(url, destination, referer, cookie)?;
    mydlm_bridge::enqueue(engine, &req).map_err(ComError::Bridge)
}

pub fn get_version() -> &'static str {
    AUTOMATION_VERSION
}

// ---------------------------------------------------------------------------
// Raw COM object
// ---------------------------------------------------------------------------

#[repr(C)]
pub struct Automation {
    vtbl: *const IDispatchVtbl,
    refcount: AtomicU32,
    pipe: Option<String>,
}

static AUTOMATION_VTBL: IDispatchVtbl = IDispatchVtbl {
    query_interface: automation_query_interface,
    add_ref: automation_add_ref,
    release: automation_release,
    get_type_info_count: automation_get_type_info_count,
    get_type_info: automation_get_type_info,
    get_ids_of_names: automation_get_ids_of_names,
    invoke: automation_invoke,
};

/// Create an automation object with refcount 1. `pipe` None = resolve at call time.
pub fn create_automation(pipe: Option<&str>) -> *mut c_void {
    let obj = Box::new(Automation {
        vtbl: &AUTOMATION_VTBL,
        refcount: AtomicU32::new(1),
        pipe: pipe.map(str::to_owned),
    });
    LIVE_OBJECTS.fetch_add(1, Ordering::SeqCst);
    Box::into_raw(obj) as *mut c_void
}

unsafe fn automation_from(this: *mut c_void) -> &'static Automation {
    &*(this as *const Automation)
}

unsafe extern "system" fn automation_query_interface(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> Hresult {
    if this.is_null() || ppv.is_null() {
        return E_INVALIDARG;
    }
    *ppv = std::ptr::null_mut();
    if guid_eq(riid, &IID_IUNKNOWN) || guid_eq(riid, &IID_IDISPATCH) {
        *ppv = this;
        automation_from(this).refcount.fetch_add(1, Ordering::SeqCst);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "system" fn automation_add_ref(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    automation_from(this).refcount.fetch_add(1, Ordering::SeqCst) + 1
}

unsafe extern "system" fn automation_release(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    let obj = automation_from(this);
    let prev = obj.refcount.fetch_sub(1, Ordering::SeqCst);
    if prev == 1 {
        drop(Box::from_raw(this as *mut Automation));
        LIVE_OBJECTS.fetch_sub(1, Ordering::SeqCst);
        0
    } else {
        prev - 1
    }
}

unsafe extern "system" fn automation_get_type_info_count(
    _this: *mut c_void,
    count: *mut u32,
) -> Hresult {
    if count.is_null() {
        return E_INVALIDARG;
    }
    *count = 0;
    S_OK
}

unsafe extern "system" fn automation_get_type_info(
    _this: *mut c_void,
    _ti: u32,
    _lcid: u32,
    ppv: *mut *mut c_void,
) -> Hresult {
    if !ppv.is_null() {
        *ppv = std::ptr::null_mut();
    }
    E_NOTIMPL
}

fn dispid_for_name(name: &str) -> i32 {
    match name.trim().to_ascii_lowercase().as_str() {
        "ping" => DISPID_PING,
        "adddownload" => DISPID_ADD_DOWNLOAD,
        "getversion" => DISPID_GET_VERSION,
        _ => DISPID_UNKNOWN,
    }
}

unsafe extern "system" fn automation_get_ids_of_names(
    _this: *mut c_void,
    _riid: *const Guid,
    names: *mut *const u16,
    count: u32,
    _lcid: u32,
    dispids: *mut i32,
) -> Hresult {
    if names.is_null() || dispids.is_null() {
        return E_INVALIDARG;
    }
    let mut all_known = true;
    for i in 0..count as usize {
        let name_ptr = *names.add(i);
        let name = bstr_to_string(name_ptr);
        let id = dispid_for_name(&name);
        if id == DISPID_UNKNOWN {
            all_known = false;
        }
        *dispids.add(i) = id;
    }
    if all_known {
        S_OK
    } else {
        DISP_E_UNKNOWNNAME
    }
}

/// Read one argument as an optional string. Missing / VT_EMPTY / VT_NULL -> None.
unsafe fn variant_string(v: *const Variant) -> Result<Option<String>, Hresult> {
    if v.is_null() {
        return Ok(None);
    }
    let v = &*v;
    match v.vt {
        VT_EMPTY | VT_NULL => Ok(None),
        VT_BSTR => {
            let s = bstr_to_string(v.data[0] as usize as *const u16);
            Ok(Some(s))
        }
        VT_ERROR => Ok(None),
        _ => Err(DISP_E_TYPEMISMATCH),
    }
}

fn fill_excep_info(excep: *mut ExcepInfo, msg: &str) {
    if excep.is_null() {
        return;
    }
    unsafe {
        std::ptr::write(
            excep,
            ExcepInfo {
                w_code: 1001,
                w_reserved: 0,
                bstr_source: string_to_bstr("MyDLM.Automation"),
                bstr_description: string_to_bstr(msg),
                bstr_help_file: std::ptr::null_mut(),
                dw_help_context: 0,
                pv_reserved: std::ptr::null_mut(),
                pfn_deferred_fill_in: std::ptr::null_mut(),
                scode: 0,
            },
        );
    }
}

/// Arguments for AddDownload after resolving named/positional DISPPARAMS order.
struct AddDownloadArgs {
    url: Option<String>,
    destination: Option<String>,
    referer: Option<String>,
    cookie: Option<String>,
}

unsafe fn collect_args(params: &DispParams) -> Result<AddDownloadArgs, Hresult> {
    let mut args = AddDownloadArgs {
        url: None,
        destination: None,
        referer: None,
        cookie: None,
    };
    let c_args = params.c_args as usize;
    let c_named = params.c_named_args as usize;
    if c_args > 16 || c_named > c_args {
        return Err(DISP_E_BADPARAMCOUNT);
    }
    // Named args come first in rgvarg; rgdispidNamedArgs holds their DISPIDs.
    for i in 0..c_named {
        let disp = *params.rgdispid_named_args.add(i);
        let value = variant_string(params.rgvarg.add(i))?;
        match disp {
            0 => args.url = value,
            1 => args.destination = value,
            2 => args.referer = value,
            3 => args.cookie = value,
            _ => return Err(DISP_E_PARAMNOTFOUND),
        }
    }
    // Positional args follow, stored in reverse order.
    let positional = c_args - c_named;
    for pos in 0..positional {
        let var_index = c_args - 1 - pos;
        let value = variant_string(params.rgvarg.add(var_index))?;
        match pos {
            0 => args.url = value,
            1 => args.destination = value,
            2 => args.referer = value,
            3 => args.cookie = value,
            _ => return Err(DISP_E_BADPARAMCOUNT),
        }
    }
    Ok(args)
}

unsafe extern "system" fn automation_invoke(
    this: *mut c_void,
    dispid: i32,
    _riid: *const Guid,
    _lcid: u32,
    flags: u16,
    params: *mut DispParams,
    result: *mut Variant,
    excep: *mut ExcepInfo,
    arg_err: *mut u32,
) -> Hresult {
    if !result.is_null() {
        std::ptr::write(result, Variant::empty());
    }
    if this.is_null() || params.is_null() {
        return E_INVALIDARG;
    }
    if flags & (DISPATCH_METHOD | DISPATCH_PROPERTYGET) == 0 {
        return DISP_E_MEMBERNOTFOUND;
    }
    let obj = automation_from(this);
    let params = &*params;
    let c_args = params.c_args as usize;
    match dispid {
        DISPID_PING => {
            if c_args != 0 {
                return DISP_E_BADPARAMCOUNT;
            }
            let ok = match connect_engine(obj.pipe.as_deref(), 3, 40) {
                Ok(mut pipe) => ping(&mut pipe),
                Err(_) => false,
            };
            if !result.is_null() {
                (*result).set_bool(ok);
            }
            S_OK
        }
        DISPID_GET_VERSION => {
            if c_args != 0 {
                return DISP_E_BADPARAMCOUNT;
            }
            if !result.is_null() {
                (*result).set_bstr(string_to_bstr(get_version()));
            }
            S_OK
        }
        DISPID_ADD_DOWNLOAD => {
            let args = match collect_args(params) {
                Ok(a) => a,
                Err(hr) => return hr,
            };
            let url = match args.url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(u) => u,
                None => return DISP_E_PARAMNOTFOUND,
            };
            let req = match build_request(
                url,
                args.destination.as_deref(),
                args.referer.as_deref(),
                args.cookie.as_deref(),
            ) {
                Ok(r) => r,
                Err(e) => {
                    fill_excep_info(excep, &e.description());
                    return DISP_E_EXCEPTION;
                }
            };
            let outcome = connect_engine(obj.pipe.as_deref(), 5, 40)
                .and_then(|mut pipe| mydlm_bridge::enqueue(&mut pipe, &req).map_err(ComError::Bridge));
            match outcome {
                Ok(job_id) => {
                    if !result.is_null() {
                        (*result).set_bstr(string_to_bstr(&job_id));
                    }
                    S_OK
                }
                Err(e) => {
                    fill_excep_info(excep, &e.description());
                    if !arg_err.is_null() && matches!(e, ComError::Bridge(_)) {
                        *arg_err = 0;
                    }
                    DISP_E_EXCEPTION
                }
            }
        }
        _ => DISP_E_MEMBERNOTFOUND,
    }
}
