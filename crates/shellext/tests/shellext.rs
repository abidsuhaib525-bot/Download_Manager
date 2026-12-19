//! Phase 9 tests for the MyDLM Explorer shell extension.

use std::ffi::c_void;
use std::path::Path;

use mydlm_com::guid::*;
use mydlm_shellext::{com_menu, selection};

// ---------------------------------------------------------------------------
// Fake shell IDataObject carrying CF_HDROP paths.
// ---------------------------------------------------------------------------

#[repr(C)]
struct FormatEtc {
    cf_format: u16,
    ptd: *mut c_void,
    dw_aspect: u32,
    lindex: i32,
    tymed: u32,
}

#[repr(C)]
struct StgMedium {
    tymed: u32,
    pad: u32,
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
struct FakeData {
    vtbl: *const IDataObjectVtbl,
    hglobal: isize,
}

#[link(name = "kernel32")]
extern "system" {
    fn GlobalAlloc(flags: u32, bytes: usize) -> isize;
    fn GlobalLock(mem: isize) -> *mut c_void;
    fn GlobalUnlock(mem: isize) -> i32;
}

#[link(name = "user32")]
extern "system" {
    fn CreateMenu() -> isize;
    fn DestroyMenu(menu: isize) -> i32;
    fn GetMenuItemCount(menu: isize) -> i32;
    fn GetMenuStringW(menu: isize, item: u32, buf: *mut u16, max: i32, flags: u32) -> i32;
}

unsafe extern "system" fn q_stub(
    _: *mut c_void,
    _: *const Guid,
    _: *mut *mut c_void,
) -> Hresult {
    E_NOTIMPL
}
unsafe extern "system" fn add_stub(_: *mut c_void) -> u32 {
    1
}
unsafe extern "system" fn release_stub(_: *mut c_void) -> u32 {
    1
}

unsafe extern "system" fn fake_get_data(
    this: *mut c_void,
    fmt: *const FormatEtc,
    medium: *mut StgMedium,
) -> Hresult {
    if this.is_null() || fmt.is_null() || medium.is_null() {
        return E_INVALIDARG;
    }
    if (*fmt).cf_format != 15 {
        return 0x8004_000A_u32 as i32; // DV_E_FORMATETC
    }
    let obj = &*(this as *const FakeData);
    (*medium).tymed = 1; // TYMED_HGLOBAL
    (*medium).pad = 0;
    (*medium).data = obj.hglobal;
    (*medium).unk = std::ptr::null_mut();
    S_OK
}

static DATA_VTBL: IDataObjectVtbl = IDataObjectVtbl {
    query_interface: q_stub,
    add_ref: add_stub,
    release: release_stub,
    get_data: fake_get_data,
};

fn make_fake_data_object(paths: &[&str]) -> (Box<FakeData>, isize) {
    // DROPFILES: pFiles(4) + pt.x(4) + pt.y(4) + fNC(4) + fWide(4) = 20 bytes.
    let mut bytes: Vec<u8> = Vec::new();
    bytes.extend_from_slice(&20u32.to_le_bytes());
    bytes.extend_from_slice(&0i32.to_le_bytes());
    bytes.extend_from_slice(&0i32.to_le_bytes());
    bytes.extend_from_slice(&0i32.to_le_bytes());
    bytes.extend_from_slice(&1i32.to_le_bytes());
    for p in paths {
        for u in p.encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        bytes.extend_from_slice(&0u16.to_le_bytes());
    }
    bytes.extend_from_slice(&0u16.to_le_bytes());
    let hglobal = unsafe { GlobalAlloc(0x0002, bytes.len()) }; // GMEM_MOVEABLE
    assert_ne!(hglobal, 0);
    unsafe {
        let dst = GlobalLock(hglobal) as *mut u8;
        assert!(!dst.is_null());
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
        GlobalUnlock(hglobal);
    }
    let data = Box::new(FakeData { vtbl: &DATA_VTBL, hglobal });
    let raw = data.hglobal;
    (data, raw)
}

unsafe fn init_shell_ext(init: *mut c_void, data: *const FakeData) {
    let vtbl = &**(init as *const *const IShellExtInitVtbl);
    let hr = ((*vtbl).initialize)(init, 0, data as *mut c_void, 0);
    assert_eq!(hr, S_OK);
}

#[repr(C)]
struct IShellExtInitVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> Hresult,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    initialize: unsafe extern "system" fn(*mut c_void, isize, *mut c_void, isize) -> Hresult,
}

#[repr(C)]
struct CMInvokeCommandInfo {
    cb_size: u32,
    f_mask: u32,
    hwnd: isize,
    lp_verb: *const u8,
    lp_parameters: *const u8,
    lp_directory: *const u8,
    n_show: i32,
    dw_hot_key: u32,
    h_icon: isize,
}

// ---------------------------------------------------------------------------
// Pure logic tests (no Win32).
// ---------------------------------------------------------------------------

#[test]
fn internet_shortcut_parser() {
    assert_eq!(
        selection::parse_internet_shortcut("[InternetShortcut]\r\nURL=https://cdn.test/file.mp4\r\nIconIndex=0"),
        Some("https://cdn.test/file.mp4".into())
    );
    assert_eq!(
        selection::parse_internet_shortcut("URL = \"http://cdn.test/a.bin\""),
        Some("http://cdn.test/a.bin".into())
    );
    assert_eq!(selection::parse_internet_shortcut("URL=ftp://cdn.test/x"), None);
    assert_eq!(selection::parse_internet_shortcut("URL=javascript:alert(1)"), None);
    assert_eq!(selection::parse_internet_shortcut("no url here"), None);
}

#[test]
fn base_href_detection() {
    assert_eq!(
        selection::find_base_href("<html><head><BASE href=\"https://cdn.test/dir/\"></head></html>"),
        Some("https://cdn.test/dir/".into())
    );
    assert_eq!(selection::find_base_href("<base href='/relative/'>"), None);
    assert_eq!(selection::find_base_href("<html></html>"), None);
}

#[test]
fn collect_urls_from_url_html_and_folder() {
    let dir = tempfile::tempdir().unwrap();
    let url_file = dir.path().join("clip.url");
    std::fs::write(&url_file, "[InternetShortcut]\r\nURL=https://cdn.test/clip.mp4\r\n").unwrap();

    let html = r#"<html><head><base href="https://site.test/media/"></head>
<body><a href="movie.mp4">movie</a><a href="page.html">page</a>
<img src="poster.jpg"><a href="https://other.test/archive.zip">zip</a></body></html>"#;
    let html_file = dir.path().join("page.html");
    std::fs::write(&html_file, html).unwrap();

    let plain = dir.path().join("notes.txt");
    std::fs::write(&plain, "hello").unwrap();

    let db = mydlm_classify::FileTypeDb::builtin();
    let paths = vec![
        url_file.to_string_lossy().into_owned(),
        html_file.to_string_lossy().into_owned(),
        plain.to_string_lossy().into_owned(),
        dir.path().to_string_lossy().into_owned(),
    ];
    let urls = selection::collect_urls(&db, &paths);
    assert!(urls.iter().any(|u| u == "https://cdn.test/clip.mp4"), "urls={urls:?}");
    assert!(urls.iter().any(|u| u == "https://site.test/media/movie.mp4"), "urls={urls:?}");
    assert!(urls.iter().any(|u| u == "https://other.test/archive.zip"), "urls={urls:?}");
    // Deduped: clip.url appears both directly and through the folder scan.
    assert_eq!(urls.iter().filter(|u| *u == "https://cdn.test/clip.mp4").count(), 1);
    // Non-grabbable page link is filtered.
    assert!(!urls.iter().any(|u| u.ends_with("page.html")));
}

#[test]
fn dispatch_selection_enqueues_through_mock_engine() {
    use mydlm_host::EngineLink;
    use serde_json::{json, Value};

    struct Mock {
        seen: Vec<Value>,
    }
    impl EngineLink for Mock {
        fn request(&mut self, req: &Value) -> Result<Value, String> {
            self.seen.push(req.clone());
            Ok(json!({ "ok": true, "id": format!("job-{}", self.seen.len()) }))
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("a.url");
    std::fs::write(&f, "URL=https://cdn.test/a.mp4").unwrap();
    let db = mydlm_classify::FileTypeDb::builtin();
    let mut engine = Mock { seen: Vec::new() };
    let report = mydlm_shellext::context_menu::dispatch_selection(
        &mut engine,
        &db,
        &[f.to_string_lossy().into_owned()],
    );
    assert_eq!(report.urls, vec!["https://cdn.test/a.mp4"]);
    assert_eq!(report.queued, vec!["job-1"]);
    assert!(report.failed.is_empty());
    assert_eq!(engine.seen[0]["op"], "enqueue");
    assert_eq!(engine.seen[0]["url"], "https://cdn.test/a.mp4");
}

#[test]
fn scratch_registry_roundtrip_for_shell_handler() {
    let root = format!(r"Software\MyDLM\ShellExtTest-{}", std::process::id());
    let _ = mydlm_shellext::registry::unregister_at(&root);
    let dll = r"C:\Program Files\MyDLM\mydlm_shellext.dll";
    let tlb = r"C:\Program Files\MyDLM\mydlm_com.tlb";
    mydlm_shellext::registry::register_at(&root, dll, Some(tlb)).unwrap();
    assert!(mydlm_shellext::registry::registered_at(&root, dll).unwrap());
    for key in [
        format!(r"{root}\*\shellex\ContextMenuHandlers\MyDLM"),
        format!(r"{root}\Directory\shellex\ContextMenuHandlers\MyDLM"),
    ] {
        assert_eq!(
            mydlm_com::registry::get_string(&key, None).unwrap().as_deref(),
            Some(CLSID_CONTEXT_MENU.to_reg_string().as_str())
        );
    }
    mydlm_shellext::registry::unregister_at(&root).unwrap();
    assert!(!mydlm_shellext::registry::registered_at(&root, dll).unwrap());
}

// ---------------------------------------------------------------------------
// COM-level tests through the exported in-proc server entry points.
// ---------------------------------------------------------------------------

#[test]
fn dll_get_class_object_serves_automation_and_menu() {
    unsafe {
        let mut ppv: *mut c_void = std::ptr::null_mut();
        let hr = mydlm_shellext::DllGetClassObject(
            &CLSID_AUTOMATION,
            &IID_IDISPATCH,
            &mut ppv,
        );
        assert_eq!(hr, E_NOINTERFACE); // factory must be requested via IID_IClassFactory
        let hr = mydlm_shellext::DllGetClassObject(
            &CLSID_AUTOMATION,
            &IID_ICLASSFACTORY,
            &mut ppv,
        );
        assert_eq!(hr, S_OK);
        assert!(!ppv.is_null());
        // Unknown CLSID.
        let hr = mydlm_shellext::DllGetClassObject(&CLSID_CONTEXT_MENU, &IID_IDISPATCH, &mut ppv);
        assert_eq!(hr, E_NOINTERFACE);
        let mut unknown = Guid::new(1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11);
        let hr = mydlm_shellext::DllGetClassObject(&unknown, &IID_ICLASSFACTORY, &mut ppv);
        assert_eq!(hr, CLASS_E_CLASSNOTAVAILABLE);
        let _ = &mut unknown;
    }
}

#[test]
fn context_menu_query_and_command_string_roundtrip() {
    unsafe {
        let (data, _raw) = make_fake_data_object(&[r"C:\tmp\a.url"]);
        let init = com_menu::create_context_menu();
        init_shell_ext(init, &*data);

        let vtbl = &**(init as *const *const IShellExtInitVtbl);
        let mut menu_iface: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            (vtbl.query_interface)(init, &IID_ICONTEXTMENU, &mut menu_iface),
            S_OK
        );
        assert!(!menu_iface.is_null());

        // QueryContextMenu on a real HMENU.
        let hmenu = CreateMenu();
        assert_ne!(hmenu, 0);
        let menu_vtbl = &**(menu_iface as *const *const IContextMenuVtbl);
        let added = ((*menu_vtbl).query_context_menu)(menu_iface, hmenu, 0, 1, 0x7FFF, 0);
        assert_eq!(added, 1);
        assert_eq!(GetMenuItemCount(hmenu), 1);
        let mut label = [0u16; 64];
        let n = GetMenuStringW(hmenu, 0, label.as_mut_ptr(), 64, 0x0400);
        assert_eq!(
            String::from_utf16_lossy(&label[..n as usize]),
            "Download with MyDLM"
        );

        // GetCommandString: Unicode verb + help, ANSI verb.
        let mut verb_w = [0u16; 32];
        let hr = ((*menu_vtbl).get_command_string)(
            menu_iface, 0, 4, std::ptr::null_mut(), verb_w.as_mut_ptr(), 32,
        );
        assert_eq!(hr, S_OK);
        let end = verb_w.iter().position(|&c| c == 0).unwrap();
        assert_eq!(String::from_utf16_lossy(&verb_w[..end]), "download");

        let mut help_w = [0u16; 128];
        let hr = ((*menu_vtbl).get_command_string)(
            menu_iface, 0, 5, std::ptr::null_mut(), help_w.as_mut_ptr(), 128,
        );
        assert_eq!(hr, S_OK);
        let end = help_w.iter().position(|&c| c == 0).unwrap();
        assert!(String::from_utf16_lossy(&help_w[..end]).starts_with("Download shortcut"));

        let mut verb_a = [0u8; 32];
        let hr = ((*menu_vtbl).get_command_string)(
            menu_iface, 0, 0, std::ptr::null_mut(), verb_a.as_mut_ptr() as *mut u16, 32,
        );
        assert_eq!(hr, S_OK);
        let end = verb_a.iter().position(|&c| c == 0).unwrap();
        assert_eq!(&verb_a[..end], b"download");

        // Unknown command id is rejected.
        let hr = ((*menu_vtbl).get_command_string)(
            menu_iface, 7, 4, std::ptr::null_mut(), verb_w.as_mut_ptr(), 32,
        );
        assert_eq!(hr, E_INVALIDARG);

        DestroyMenu(hmenu);
        ((*menu_vtbl).release)(menu_iface);
        ((*vtbl).release)(init);
    }
}

#[test]
fn empty_initialize_yields_no_menu_item() {
    unsafe {
        let (data, _raw) = make_fake_data_object(&[]);
        let init = com_menu::create_context_menu();
        init_shell_ext(init, &*data);
        let vtbl = &**(init as *const *const IShellExtInitVtbl);
        let mut menu_iface: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            (vtbl.query_interface)(init, &IID_ICONTEXTMENU, &mut menu_iface),
            S_OK
        );
        let hmenu = CreateMenu();
        let menu_vtbl = &**(menu_iface as *const *const IContextMenuVtbl);
        let added = ((*menu_vtbl).query_context_menu)(menu_iface, hmenu, 0, 1, 0x7FFF, 0);
        assert_eq!(added, 0);
        assert_eq!(GetMenuItemCount(hmenu), 0);
        DestroyMenu(hmenu);
        ((*menu_vtbl).release)(menu_iface);
        ((*vtbl).release)(init);
    }
}

#[repr(C)]
struct IContextMenuVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> Hresult,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    query_context_menu: unsafe extern "system" fn(*mut c_void, isize, u32, u32, u32, u32) -> Hresult,
    invoke_command: unsafe extern "system" fn(*mut c_void, *const CMInvokeCommandInfo) -> Hresult,
    get_command_string:
        unsafe extern "system" fn(*mut c_void, u32, u32, *mut c_void, *mut u16, u32) -> Hresult,
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn invoke_command_enqueues_url_through_live_engine() {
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
    let pipe_name = format!(r"\\.\pipe\mydlm-shellext-test-{nanos}");
    let srv_pipe = pipe_name.clone();
    let server = tokio::spawn(async move {
        let _ = mydlm_engine::ipc::serve(engine, &srv_pipe).await;
    });
    let _ = mydlm_host::EnginePipe::connect_with_retry(
        &pipe_name,
        80,
        std::time::Duration::from_millis(50),
    )
    .unwrap();
    mydlm_com::set_engine_pipe_override(Some(&pipe_name));

    let dir = tempfile::tempdir().unwrap();
    let url_file = dir.path().join("song.url");
    std::fs::write(&url_file, "[InternetShortcut]\r\nURL=https://cdn.test/song.mp3\r\n").unwrap();
    let path = url_file.to_string_lossy().into_owned();
    assert!(Path::new(&path).is_file());

    unsafe {
        let (data, _raw) = make_fake_data_object(&[&path]);
        let init = com_menu::create_context_menu();
        init_shell_ext(init, &*data);
        let vtbl = &**(init as *const *const IShellExtInitVtbl);
        let mut menu_iface: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            (vtbl.query_interface)(init, &IID_ICONTEXTMENU, &mut menu_iface),
            S_OK
        );
        let menu_vtbl = &**(menu_iface as *const *const IContextMenuVtbl);
        let hmenu = CreateMenu();
        let added = ((*menu_vtbl).query_context_menu)(menu_iface, hmenu, 0, 10, 0x7FFF, 0);
        assert_eq!(added, 1);

        // Invoke by command id (MAKEINTRESOURCE(10)).
        let ici = CMInvokeCommandInfo {
            cb_size: std::mem::size_of::<CMInvokeCommandInfo>() as u32,
            f_mask: 0,
            hwnd: 0,
            lp_verb: 10usize as *const u8,
            lp_parameters: std::ptr::null(),
            lp_directory: std::ptr::null(),
            n_show: 0,
            dw_hot_key: 0,
            h_icon: 0,
        };
        let hr = ((*menu_vtbl).invoke_command)(menu_iface, &ici);
        assert_eq!(hr, S_OK);

        // Invoke by verb string also accepted.
        let cverb = b"download\0";
        let ici2 = CMInvokeCommandInfo {
            cb_size: std::mem::size_of::<CMInvokeCommandInfo>() as u32,
            f_mask: 0,
            hwnd: 0,
            lp_verb: cverb.as_ptr(),
            lp_parameters: std::ptr::null(),
            lp_directory: std::ptr::null(),
            n_show: 0,
            dw_hot_key: 0,
            h_icon: 0,
        };
        let hr = ((*menu_vtbl).invoke_command)(menu_iface, &ici2);
        assert_eq!(hr, S_OK);

        DestroyMenu(hmenu);
        ((*menu_vtbl).release)(menu_iface);
        ((*vtbl).release)(init);
    }
    mydlm_com::set_engine_pipe_override(None);

    // Verify both enqueues reached the engine.
    let mut pipe = mydlm_host::EnginePipe::connect_with_retry(
        &pipe_name,
        20,
        std::time::Duration::from_millis(25),
    )
    .unwrap();
    let list = pipe.request(&json!({ "op": "list" })).unwrap();
    let jobs = list["jobs"].as_array().unwrap();
    let matching: Vec<_> = jobs.iter().filter(|j| j["url"] == "https://cdn.test/song.mp3").collect();
    assert_eq!(matching.len(), 2, "jobs={jobs:?}");

    // No live objects after release -> DLL may unload.
    assert_eq!(mydlm_shellext::DllCanUnloadNow(), S_OK);
    server.abort();
}
