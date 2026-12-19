use std::path::Path;

use mydlm_bridge_ie::menuext;
use mydlm_bridge_ie::{
    dispatch_file_download, dispatch_menu_selection, dispatch_toolbar_click, install_all_at,
    menu_script_html, register_menu_ext_at, register_toolbar_at, resolve_ie_target,
    toolbar_exec_command, uninstall_all_at, unregister_menu_ext_at, unregister_toolbar_at,
    FileDownloadEvent, IeInstallPaths, IeRegistryRoots,
};
use mydlm_classify::FileTypeDb;
use mydlm_host::handler::EngineLink;
use serde_json::{json, Value};

struct MockEngine {
    seen: Vec<Value>,
    reply: Value,
}

impl MockEngine {
    fn new() -> Self {
        Self { seen: Vec::new(), reply: json!({ "ok": true, "id": "job-ie-1" }) }
    }
}

impl EngineLink for MockEngine {
    fn request(&mut self, req: &Value) -> Result<Value, String> {
        self.seen.push(req.clone());
        Ok(self.reply.clone())
    }
}

fn has_header(req: &Value, name: &str, value: &str) -> bool {
    req.get("headers")
        .and_then(|h| h.get(name))
        .and_then(Value::as_str)
        .map(|v| v == value)
        .unwrap_or(false)
}

#[test]
fn menu_script_targets_mydlm_protocol_and_writes_file() {
    let html = menu_script_html();
    assert!(html.contains("external.menuArguments"));
    assert!(html.contains("mydlm://download?url="));
    assert!(html.contains("encodeURIComponent"));
    assert!(html.contains("referer="));

    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("nested").join("menu.html");
    menuext::write_menu_script(&path).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), html);
}

#[test]
fn resolve_ie_target_handles_anchor_relative_and_page() {
    let page = "https://site.test/dir/page.html";
    assert_eq!(resolve_ie_target(page, None).unwrap(), page);
    assert_eq!(resolve_ie_target(page, Some("  ")).unwrap(), page);
    assert_eq!(
        resolve_ie_target(page, Some("/files/a.mp4")).unwrap(),
        "https://site.test/files/a.mp4"
    );
    assert_eq!(
        resolve_ie_target(page, Some("b.zip")).unwrap(),
        "https://site.test/dir/b.zip"
    );
    assert_eq!(
        resolve_ie_target(page, Some("https://cdn.test/x.mp4")).unwrap(),
        "https://cdn.test/x.mp4"
    );
    for bad in ["javascript:void(0)", "mailto:a@b.test", "#section"] {
        assert!(resolve_ie_target(page, Some(bad)).is_err(), "should reject {bad}");
    }
    assert!(resolve_ie_target("ftp://site.test/", None).is_err());
    assert!(resolve_ie_target("not a url", None).is_err());
}

#[test]
fn dispatch_menu_selection_routes_resolved_url_to_engine() {
    let mut engine = MockEngine::new();
    let id = dispatch_menu_selection(&mut engine, "https://site.test/dir/page.html", Some("/files/song.mp3")).unwrap();
    assert_eq!(id, "job-ie-1");
    assert_eq!(engine.seen.len(), 1);
    let sent = &engine.seen[0];
    assert_eq!(sent["op"], "enqueue");
    assert_eq!(sent["url"], "https://site.test/files/song.mp3");
    assert!(has_header(sent, "Referer", "https://site.test/dir/page.html"));
}

#[test]
fn dispatch_file_download_routes_by_headers_or_directly() {
    let db = FileTypeDb::builtin();
    let mut engine = MockEngine::new();

    let mp4 = FileDownloadEvent {
        url: "https://cdn.test/movie.mp4".into(),
        referer: Some("https://site.test/".into()),
        content_type: Some("video/mp4".into()),
        content_disposition: None,
        content_length: Some(4096),
    };
    let got = dispatch_file_download(&mut engine, &db, &mp4).unwrap();
    assert_eq!(got.as_deref(), Some("job-ie-1"));
    assert_eq!(engine.seen[0]["url"], "https://cdn.test/movie.mp4");
    assert!(has_header(&engine.seen[0], "Referer", "https://site.test/"));

    let page = FileDownloadEvent {
        url: "https://site.test/page".into(),
        referer: None,
        content_type: Some("text/html".into()),
        content_disposition: None,
        content_length: None,
    };
    assert_eq!(dispatch_file_download(&mut engine, &db, &page).unwrap(), None);
    assert_eq!(engine.seen.len(), 1);

    let attach = FileDownloadEvent {
        url: "https://site.test/get?id=1".into(),
        referer: None,
        content_type: Some("application/octet-stream".into()),
        content_disposition: Some("attachment; filename=\"report.bin\"".into()),
        content_length: None,
    };
    assert!(dispatch_file_download(&mut engine, &db, &attach).unwrap().is_some());
    assert_eq!(engine.seen[1]["url"], "https://site.test/get?id=1");

    // No headers: IE already decided it is a download, route directly.
    let direct = FileDownloadEvent {
        url: "https://site.test/download.php?id=5".into(),
        referer: Some("https://site.test/".into()),
        content_type: None,
        content_disposition: None,
        content_length: None,
    };
    assert!(dispatch_file_download(&mut engine, &db, &direct).unwrap().is_some());
    assert_eq!(engine.seen[2]["url"], "https://site.test/download.php?id=5");

    let rejected = FileDownloadEvent { url: "javascript:alert(1)".into(), referer: None, content_type: None, content_disposition: None, content_length: None };
    assert!(dispatch_file_download(&mut engine, &db, &rejected).is_err());
}

#[test]
fn dispatch_toolbar_click_grabs_html_or_downloads_current_url() {
    let db = FileTypeDb::builtin();

    let mut engine = MockEngine::new();
    let out = dispatch_toolbar_click(&mut engine, &db, "https://cdn.test/movie.mp4", None).unwrap();
    assert_eq!(out.job_ids, vec!["job-ie-1".to_string()]);
    assert_eq!(engine.seen[0]["url"], "https://cdn.test/movie.mp4");

    let mut engine = MockEngine::new();
    let html = r#"<html><body><a href="/files/song.mp3">s</a><video src="https://cdn.test/movie.mp4"></video></body></html>"#;
    let out = dispatch_toolbar_click(&mut engine, &db, "https://site.test/page", Some(html)).unwrap();
    assert_eq!(out.job_ids.len(), 2);
    assert!(engine.seen.iter().all(|r| has_header(r, "Referer", "https://site.test/page")));
}

#[test]
fn toolbar_exec_command_is_quoted_path() {
    let cmd = toolbar_exec_command(Path::new(r"C:\Program Files\MyDLM\mydlm-protocol.exe")).unwrap();
    assert_eq!(cmd, r#""C:\Program Files\MyDLM\mydlm-protocol.exe""#);
    assert!(toolbar_exec_command(Path::new("C:\\a\"b.exe")).is_err());
}

#[cfg(windows)]
#[test]
fn menu_ext_and_toolbar_registry_roundtrip_under_scratch_keys() {
    use mydlm_bridge::registry::{reg_get_dword, reg_get_string, reg_key_exists, HIVE_CURRENT_USER};

    let pid = std::process::id();
    let tmp = tempfile::tempdir().unwrap();
    let script = tmp.path().join("mydlm-menu.html");
    let icon = tmp.path().join("mydlm.ico");

    let menu_key = format!(r"Software\MyDLM\IeMenuTest-{pid}");
    let _ = unregister_menu_ext_at(&menu_key);
    menuext::write_menu_script(&script).unwrap();
    register_menu_ext_at(&menu_key, &script, menuext::MENU_CONTEXTS_DEFAULT).unwrap();
    assert_eq!(
        reg_get_string(HIVE_CURRENT_USER, &menu_key, None).unwrap().as_deref(),
        script.to_str()
    );
    assert_eq!(
        reg_get_dword(HIVE_CURRENT_USER, &menu_key, Some("Contexts")).unwrap(),
        Some(0xF3)
    );
    unregister_menu_ext_at(&menu_key).unwrap();
    assert!(!reg_key_exists(HIVE_CURRENT_USER, &menu_key).unwrap());

    let toolbar_key = format!(r"Software\MyDLM\IeToolbarTest-{pid}");
    let _ = unregister_toolbar_at(&toolbar_key);
    let exe = Path::new(r"C:\Program Files\MyDLM\mydlm-protocol.exe");
    register_toolbar_at(&toolbar_key, exe, Some(&icon)).unwrap();
    assert_eq!(
        reg_get_string(HIVE_CURRENT_USER, &toolbar_key, Some("ButtonText")).unwrap().as_deref(),
        Some("MyDLM")
    );
    assert_eq!(
        reg_get_string(HIVE_CURRENT_USER, &toolbar_key, Some("MenuText")).unwrap().as_deref(),
        Some("Download with MyDLM")
    );
    assert_eq!(
        reg_get_string(HIVE_CURRENT_USER, &toolbar_key, Some("Default Visible")).unwrap().as_deref(),
        Some("Yes")
    );
    assert_eq!(
        reg_get_string(HIVE_CURRENT_USER, &toolbar_key, Some("Exec")).unwrap().as_deref(),
        Some(r#""C:\Program Files\MyDLM\mydlm-protocol.exe""#)
    );
    assert_eq!(
        reg_get_string(HIVE_CURRENT_USER, &toolbar_key, Some("Icon")).unwrap().as_deref(),
        icon.to_str()
    );
    assert_eq!(
        reg_get_string(HIVE_CURRENT_USER, &toolbar_key, Some("HotIcon")).unwrap().as_deref(),
        icon.to_str()
    );
    unregister_toolbar_at(&toolbar_key).unwrap();
    assert!(!reg_key_exists(HIVE_CURRENT_USER, &toolbar_key).unwrap());

    // Without an icon no Icon values are written.
    let key2 = format!(r"Software\MyDLM\IeToolbarNoIconTest-{pid}");
    let _ = unregister_toolbar_at(&key2);
    register_toolbar_at(&key2, exe, None).unwrap();
    assert_eq!(reg_get_string(HIVE_CURRENT_USER, &key2, Some("Icon")).unwrap(), None);
    unregister_toolbar_at(&key2).unwrap();
}

#[cfg(windows)]
#[test]
fn install_all_at_registers_and_uninstall_cleans_up() {
    use mydlm_bridge::registry::{query_protocol_command_at, reg_get_string, reg_key_exists, HIVE_CURRENT_USER};

    let pid = std::process::id();
    let tmp = tempfile::tempdir().unwrap();
    let roots = IeRegistryRoots {
        protocol_root: Box::leak(format!(r"Software\MyDLM\IeInstallProto-{pid}").into_boxed_str()),
        menu_root: Box::leak(format!(r"Software\MyDLM\IeInstallMenu-{pid}").into_boxed_str()),
        toolbar_root: Box::leak(format!(r"Software\MyDLM\IeInstallToolbar-{pid}").into_boxed_str()),
    };
    let _ = uninstall_all_at(&roots);

    let exe = tmp.path().join("mydlm-protocol.exe");
    let script = tmp.path().join("assets").join("mydlm-menu.html");
    let paths = IeInstallPaths::new(&exe, &script).with_icon(tmp.path().join("mydlm.ico"));
    install_all_at(&roots, &paths).unwrap();

    assert!(script.exists());
    assert_eq!(
        query_protocol_command_at(roots.protocol_root).unwrap().as_deref(),
        Some(format!("\"{}\" \"%1\"", exe.to_string_lossy()).leak() as &str)
    );
    assert_eq!(
        reg_get_string(HIVE_CURRENT_USER, roots.menu_root, None).unwrap().as_deref(),
        script.to_str()
    );
    assert_eq!(
        reg_get_string(HIVE_CURRENT_USER, roots.toolbar_root, Some("Exec")).unwrap().as_deref(),
        Some(format!("\"{}\"", exe.to_string_lossy()).leak() as &str)
    );
    assert!(reg_key_exists(HIVE_CURRENT_USER, roots.toolbar_root).unwrap());

    uninstall_all_at(&roots).unwrap();
    assert!(!reg_key_exists(HIVE_CURRENT_USER, roots.protocol_root).unwrap());
    assert!(!reg_key_exists(HIVE_CURRENT_USER, roots.menu_root).unwrap());
    assert!(!reg_key_exists(HIVE_CURRENT_USER, roots.toolbar_root).unwrap());
}
