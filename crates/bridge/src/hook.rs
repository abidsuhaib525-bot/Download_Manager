//! Hook DLL exports (C ABI) plus safe in-process helpers.
//!
//! Browser hook code calls these UTF-16 exports from the injected bridge DLL:
//!   MyDlmBridge_Ping() -> i32
//!   MyDlmBridge_HandleUrl(url, referer, out, out_cap) -> i32
//!   MyDlmBridge_HandleResponse(url, content_type, content_disposition,
//!                              content_length, referer, out, out_cap) -> i32
//! Return codes: 0 ok / not a download, 1 queued, negative error. On error or
//! success the job id or error text is written to out as a NUL-terminated
//! UTF-16 string (truncated to out_cap - 1 units).

use std::panic::{catch_unwind, AssertUnwindSafe};

use mydlm_classify::FileTypeDb;
use mydlm_host::{EngineLink, EnginePipe, DEFAULT_ENGINE_PIPE};

use crate::error::BridgeError;
use crate::router;
use crate::uri::validate_target_url;

pub const FFI_OK: i32 = 0;
pub const FFI_QUEUED: i32 = 1;
pub const FFI_SKIPPED: i32 = 0;
pub const FFI_ERR_ARGS: i32 = -1;
pub const FFI_ERR_ENGINE: i32 = -2;
pub const FFI_ERR_STRING: i32 = -3;
pub const FFI_ERR_INTERNAL: i32 = -4;
pub const FFI_ERR_BAD_URL: i32 = -5;

const MAX_WCHARS: usize = 4096;
const OUT_WCHARS_MAX: u32 = 4096;

fn connect_pipe() -> Result<EnginePipe, BridgeError> {
    EnginePipe::connect(DEFAULT_ENGINE_PIPE).map_err(|e| BridgeError::Engine(e.to_string()))
}

/// Safe in-process URL handler shared by the FFI export and other callers.
pub fn ffi_handle_url_with(
    engine: &mut dyn EngineLink,
    url: &str,
    referer: Option<&str>,
) -> Result<String, BridgeError> {
    router::handle_url(engine, url, referer)
}

/// Safe in-process content/cache handler shared by the FFI export.
#[allow(clippy::too_many_arguments)]
pub fn ffi_handle_response_with(
    engine: &mut dyn EngineLink,
    db: &FileTypeDb,
    url: &str,
    content_type: Option<&str>,
    content_disposition: Option<&str>,
    content_length: Option<u64>,
    referer: Option<&str>,
) -> Result<Option<String>, BridgeError> {
    router::route_headers(
        engine,
        db,
        url,
        referer,
        content_type,
        content_disposition,
        content_length,
    )
}

unsafe fn read_utf16_required(ptr: *const u16) -> Result<String, i32> {
    if ptr.is_null() {
        return Err(FFI_ERR_ARGS);
    }
    let mut len = 0usize;
    while len < MAX_WCHARS {
        if *ptr.add(len) == 0 {
            break;
        }
        len += 1;
    }
    if len == MAX_WCHARS {
        return Err(FFI_ERR_STRING);
    }
    let slice = std::slice::from_raw_parts(ptr, len);
    String::from_utf16(slice).map_err(|_| FFI_ERR_STRING)
}

unsafe fn read_utf16_optional(ptr: *const u16) -> Result<Option<String>, i32> {
    if ptr.is_null() {
        return Ok(None);
    }
    let s = read_utf16_required(ptr)?;
    Ok(if s.trim().is_empty() { None } else { Some(s) })
}

unsafe fn write_utf16(ptr: *mut u16, cap: u32, text: &str) {
    if ptr.is_null() || cap == 0 {
        return;
    }
    let max = (cap as usize).min(OUT_WCHARS_MAX as usize);
    let mut written = 0usize;
    for unit in text.encode_utf16() {
        if written + 1 >= max {
            break;
        }
        *ptr.add(written) = unit;
        written += 1;
    }
    *ptr.add(written) = 0;
}

/// 0 = engine answered ping, negative = engine unavailable.
#[no_mangle]
pub extern "system" fn MyDlmBridge_Ping() -> i32 {
    match catch_unwind(|| match connect_pipe() {
        Ok(mut pipe) => match router::ping(&mut pipe) {
            Ok(()) => FFI_OK,
            Err(_) => FFI_ERR_ENGINE,
        },
        Err(_) => FFI_ERR_ENGINE,
    }) {
        Ok(code) => code,
        Err(_) => FFI_ERR_INTERNAL,
    }
}

/// 0 = queued (job id in out), negative = error (message in out).
#[no_mangle]
pub extern "system" fn MyDlmBridge_HandleUrl(
    url: *const u16,
    referer: *const u16,
    out: *mut u16,
    out_cap: u32,
) -> i32 {
    let run = || -> i32 {
        let url = match unsafe { read_utf16_required(url) } {
            Ok(s) => s,
            Err(code) => {
                unsafe { write_utf16(out, out_cap, "invalid url argument") };
                return code;
            }
        };
        if let Err(e) = validate_target_url(&url) {
            unsafe { write_utf16(out, out_cap, &e.to_string()) };
            return FFI_ERR_BAD_URL;
        }
        let referer = match unsafe { read_utf16_optional(referer) } {
            Ok(r) => r,
            Err(code) => {
                unsafe { write_utf16(out, out_cap, "invalid referer argument") };
                return code;
            }
        };
        if let Some(r) = referer.as_deref() {
            if let Err(e) = validate_target_url(r) {
                unsafe { write_utf16(out, out_cap, &e.to_string()) };
                return FFI_ERR_BAD_URL;
            }
        }
        let mut pipe = match connect_pipe() {
            Ok(p) => p,
            Err(e) => {
                unsafe { write_utf16(out, out_cap, &e.to_string()) };
                return FFI_ERR_ENGINE;
            }
        };
        match ffi_handle_url_with(&mut pipe, &url, referer.as_deref()) {
            Ok(job) => {
                unsafe { write_utf16(out, out_cap, &job) };
                FFI_OK
            }
            Err(e) => {
                unsafe { write_utf16(out, out_cap, &e.to_string()) };
                FFI_ERR_ENGINE
            }
        }
    };
    match catch_unwind(AssertUnwindSafe(run)) {
        Ok(code) => code,
        Err(_) => FFI_ERR_INTERNAL,
    }
}

/// 1 = queued as a download (job id in out), 0 = not a download (ignored),
/// negative = error (message in out).
#[no_mangle]
pub extern "system" fn MyDlmBridge_HandleResponse(
    url: *const u16,
    content_type: *const u16,
    content_disposition: *const u16,
    content_length: i64,
    referer: *const u16,
    out: *mut u16,
    out_cap: u32,
) -> i32 {
    let run = || -> i32 {
        let url = match unsafe { read_utf16_required(url) } {
            Ok(s) => s,
            Err(code) => {
                unsafe { write_utf16(out, out_cap, "invalid url argument") };
                return code;
            }
        };
        if let Err(e) = validate_target_url(&url) {
            unsafe { write_utf16(out, out_cap, &e.to_string()) };
            return FFI_ERR_BAD_URL;
        }
        let content_type = match unsafe { read_utf16_optional(content_type) } {
            Ok(v) => v,
            Err(code) => {
                unsafe { write_utf16(out, out_cap, "invalid content-type argument") };
                return code;
            }
        };
        let content_disposition = match unsafe { read_utf16_optional(content_disposition) } {
            Ok(v) => v,
            Err(code) => {
                unsafe { write_utf16(out, out_cap, "invalid content-disposition argument") };
                return code;
            }
        };
        let referer = match unsafe { read_utf16_optional(referer) } {
            Ok(v) => v,
            Err(code) => {
                unsafe { write_utf16(out, out_cap, "invalid referer argument") };
                return code;
            }
        };
        if let Some(r) = referer.as_deref() {
            if let Err(e) = validate_target_url(r) {
                unsafe { write_utf16(out, out_cap, &e.to_string()) };
                return FFI_ERR_BAD_URL;
            }
        }
        let len = if content_length < 0 {
            None
        } else {
            Some(content_length as u64)
        };
        let mut pipe = match connect_pipe() {
            Ok(p) => p,
            Err(e) => {
                unsafe { write_utf16(out, out_cap, &e.to_string()) };
                return FFI_ERR_ENGINE;
            }
        };
        let db = FileTypeDb::builtin();
        match ffi_handle_response_with(
            &mut pipe,
            &db,
            &url,
            content_type.as_deref(),
            content_disposition.as_deref(),
            len,
            referer.as_deref(),
        ) {
            Ok(Some(job)) => {
                unsafe { write_utf16(out, out_cap, &job) };
                FFI_QUEUED
            }
            Ok(None) => {
                unsafe { write_utf16(out, out_cap, "") };
                FFI_SKIPPED
            }
            Err(e) => {
                unsafe { write_utf16(out, out_cap, &e.to_string()) };
                FFI_ERR_ENGINE
            }
        }
    };
    match catch_unwind(AssertUnwindSafe(run)) {
        Ok(code) => code,
        Err(_) => FFI_ERR_INTERNAL,
    }
}
