//! Phase 9 tests for the MyDLM COM automation layer.

use std::ffi::c_void;

use mydlm_com::dispatch::{
    bstr_to_string, create_automation, free_bstr, DispParams, ExcepInfo, IDispatchVtbl, Variant,
    DISPID_ADD_DOWNLOAD, DISPID_GET_VERSION, DISPID_PING,
};
use mydlm_com::guid::*;
use mydlm_com::registry;

unsafe fn invoke(
    obj: *mut c_void,
    dispid: i32,
    args: &mut [Variant],
) -> (Hresult, Variant, ExcepInfo) {
    let vtbl = &**(obj as *const *const IDispatchVtbl);
    let mut params = DispParams {
        rgvarg: if args.is_empty() { std::ptr::null_mut() } else { args.as_mut_ptr() },
        rgdispid_named_args: std::ptr::null_mut(),
        c_args: args.len() as u32,
        c_named_args: 0,
    };
    let mut result = Variant::empty();
    let mut excep: ExcepInfo = std::mem::zeroed();
    let mut arg_err = 0u32;
    let hr = (vtbl.invoke)(
        obj,
        dispid,
        std::ptr::null(),
        0,
        1,
        &mut params,
        &mut result,
        &mut excep,
        &mut arg_err,
    );
    (hr, result, excep)
}

unsafe fn release(obj: *mut c_void) {
    let vtbl = &**(obj as *const *const IDispatchVtbl);
    (vtbl.release)(obj);
}

#[test]
fn automation_version_and_member_lookup() {
    unsafe {
        let obj = create_automation(Some(r"\\.\pipe\mydlm-definitely-not-there"));
        let (hr, result, _) = invoke(obj, DISPID_GET_VERSION, &mut []);
        assert_eq!(hr, S_OK);
        assert_eq!(result.vt, 8); // VT_BSTR
        let version = bstr_to_string(result.data[0] as usize as *const u16);
        free_bstr(result.data[0] as usize as *mut u16);
        assert_eq!(version, mydlm_com::AUTOMATION_VERSION);
        assert!(!version.is_empty());

        // Unknown DISPID -> DISP_E_MEMBERNOTFOUND.
        let (hr, _, _) = invoke(obj, 999, &mut []);
        assert_eq!(hr, DISP_E_MEMBERNOTFOUND);

        // Ping on a dead pipe -> VARIANT_FALSE, still S_OK.
        let (hr, result, _) = invoke(obj, DISPID_PING, &mut []);
        assert_eq!(hr, S_OK);
        assert_eq!(result.vt, 11);
        assert_eq!(result.data[0], 0);

        // QueryInterface for IDispatch and unknown IID.
        let vtbl = &**(obj as *const *const IDispatchVtbl);
        let mut out: *mut c_void = std::ptr::null_mut();
        assert_eq!((vtbl.query_interface)(obj, &IID_IDISPATCH, &mut out), S_OK);
        assert_eq!(out, obj);
        release(out);
        assert_eq!((vtbl.query_interface)(obj, &CLSID_CONTEXT_MENU, &mut out), E_NOINTERFACE);
        release(obj);
    }
}

#[test]
fn add_download_rejects_bad_input_via_excepinfo() {
    unsafe {
        let obj = create_automation(Some(r"\\.\pipe\mydlm-definitely-not-there"));
        // No url argument -> DISP_E_PARAMNOTFOUND.
        let (hr, _, _) = invoke(obj, DISPID_ADD_DOWNLOAD, &mut []);
        assert_eq!(hr, DISP_E_PARAMNOTFOUND);

        // Non-http URL fails validation -> DISP_E_EXCEPTION with description.
        let mut args = [Variant::empty()];
        args[0].vt = 8;
        args[0].data[0] = mydlm_com::string_to_bstr("ftp://example.test/x") as usize as u64;
        let (hr, _, excep) = invoke(obj, DISPID_ADD_DOWNLOAD, &mut args);
        assert_eq!(hr, DISP_E_EXCEPTION);
        let desc = bstr_to_string(excep.bstr_description);
        assert!(desc.contains("http") || desc.contains("scheme") || desc.contains("url"), "desc: {desc}");
        free_bstr(args[0].data[0] as usize as *mut u16);
        free_bstr(excep.bstr_description);
        free_bstr(excep.bstr_source);
        release(obj);
    }
}

#[test]
fn scratch_registry_roundtrip_for_automation() {
    let root = format!(r"Software\MyDLM\ComTest-{}", std::process::id());
    let _ = registry::unregister_automation_at(&root);
    let dll = r"C:\Program Files\MyDLM\mydlm_shellext.dll";
    let tlb = r"C:\Program Files\MyDLM\mydlm_com.tlb";
    registry::register_automation_at(&root, dll, Some(tlb)).unwrap();
    assert!(registry::automation_registered_at(&root, dll).unwrap());
    assert_eq!(
        registry::get_string(&format!(r"{root}\MyDLM.Automation"), Some("CLSID")).unwrap().as_deref(),
        Some(CLSID_AUTOMATION.to_reg_string().as_str())
    );
    assert_eq!(
        registry::get_string(
            &format!(r"{root}\CLSID\{}\InprocServer32", CLSID_AUTOMATION.to_reg_string()),
            Some("ThreadingModel"),
        )
        .unwrap()
        .as_deref(),
        Some("Apartment")
    );
    registry::unregister_automation_at(&root).unwrap();
    assert!(!registry::automation_registered_at(&root, dll).unwrap());
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn automation_talks_to_live_engine_pipe() {
    use mydlm_engine::{Engine, EngineConfig};
    use serde_json::json;

    let tmp = tempfile::tempdir().unwrap();
    let engine = Engine::new(EngineConfig {
        download_dir: tmp.path().join("downloads"),
        state_dir: tmp.path().join("state"),
        concurrency: 1,
        segments: 2,
        proxy: None,
        speed_limit_bps: None,
    })
    .unwrap();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let pipe_name = format!(r"\\.\pipe\mydlm-com-test-{nanos}");
    let srv_pipe = pipe_name.clone();
    let server = tokio::spawn(async move {
        let _ = mydlm_engine::ipc::serve(engine, &srv_pipe).await;
    });

    // Wait for the pipe to be connectable, then exercise raw IDispatch.
    let _ = mydlm_host::EnginePipe::connect_with_retry(
        &pipe_name,
        80,
        std::time::Duration::from_millis(50),
    )
    .unwrap();

    unsafe {
        let obj = create_automation(Some(&pipe_name));
        let (hr, result, _) = invoke(obj, DISPID_PING, &mut []);
        assert_eq!(hr, S_OK);
        assert_eq!(result.vt, 11);
        assert_eq!(result.data[0], 0xFFFF);

        let dest = tmp.path().join("video.mp4");
        let dest_str = dest.to_string_lossy().to_string();
        let mut args = [Variant::empty(), Variant::empty(), Variant::empty(), Variant::empty()];
        // Positional args in DISPPARAMS are stored reversed: last arg first.
        let names = [
            ("https://cdn.test/video.mp4", 3usize),
            (dest_str.as_str(), 2),
            ("https://site.test/watch", 1),
            ("SID=abc", 0),
        ];
        for (value, idx) in names {
            args[idx].vt = 8;
            args[idx].data[0] = mydlm_com::string_to_bstr(value) as usize as u64;
        }
        let (hr, result, excep) = invoke(obj, DISPID_ADD_DOWNLOAD, &mut args);
        assert_eq!(hr, S_OK, "desc={}", bstr_to_string(excep.bstr_description));
        let job_id = bstr_to_string(result.data[0] as usize as *const u16);
        free_bstr(result.data[0] as usize as *mut u16);
        assert!(!job_id.is_empty());
        for a in &mut args {
            free_bstr(a.data[0] as usize as *mut u16);
        }
        release(obj);

        // Verify through a direct pipe query that the job landed.
        let mut pipe = mydlm_host::EnginePipe::connect_with_retry(
            &pipe_name,
            20,
            std::time::Duration::from_millis(25),
        )
        .unwrap();
        let list = pipe.request(&json!({ "op": "list" })).unwrap();
        let jobs = list["jobs"].as_array().unwrap();
        let job = jobs.iter().find(|j| j["id"] == job_id.as_str()).expect("job listed");
        assert_eq!(job["url"], "https://cdn.test/video.mp4");
        assert_eq!(job["destination"], dest_str.as_str());
        assert_eq!(job["headers"]["Referer"], "https://site.test/watch");
        assert_eq!(job["headers"]["Cookie"], "SID=abc");
    }

    server.abort();
}
