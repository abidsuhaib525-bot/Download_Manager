//! IE context-menu extension (MenuExt) registration + companion script.
//!
//! Script reads external.menuArguments, resolves the clicked anchor or page
//! URL, and opens mydlm://download?url=...&referer=... which the protocol
//! handler routes to the engine.

use std::path::Path;

use mydlm_bridge::registry::{
    reg_delete_tree, reg_get_string, reg_set_dword, reg_set_string, HIVE_CURRENT_USER,
};

use crate::error::IeError;

pub const MENU_TITLE: &str = "Download with MyDLM";
pub const MENU_KEY: &str = r"Software\Microsoft\Internet Explorer\MenuExt\Download with MyDLM";
/// Default, images, controls, anchors and selection contexts (0xF3).
pub const MENU_CONTEXTS_DEFAULT: u32 = 0xF3;

pub fn menu_script_html() -> String {
    r#"<html>
<head>
<meta http-equiv="Content-Type" content="text/html; charset=UTF-8">
<script language="JavaScript" type="text/javascript">
(function () {
  var target = "";
  var referer = "";
  try {
    var arg = external.menuArguments;
    var doc = arg.document;
    referer = (arg.location && arg.location.href) || "";
    var el = arg.event && arg.event.srcElement;
    while (el && el !== doc && !(el.tagName && String(el.tagName).toUpperCase() === "A")) {
      el = el.parentElement || el.parentNode;
    }
    if (el && el.href) target = el.href;
    if (!target && referer) target = referer;
  } catch (e) {}
  try {
    if (target && /^https?:/i.test(target)) {
      var uri = "mydlm://download?url=" + encodeURIComponent(target);
      if (referer) uri += "&referer=" + encodeURIComponent(referer);
      var w = external.menuArguments.open(uri, "_blank");
      if (w) w.close();
    }
  } catch (e2) {}
  try { window.close(); } catch (e3) {}
})();
</script>
</head>
<body></body>
</html>
"#
    .to_string()
}

pub fn write_menu_script(path: &Path) -> Result<(), IeError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    std::fs::write(path, menu_script_html())?;
    Ok(())
}

/// Register the MenuExt key under an explicit key (tests use a scratch key).
pub fn register_menu_ext_at(key: &str, script_path: &Path, contexts: u32) -> Result<(), IeError> {
    let script = script_path
        .to_str()
        .ok_or_else(|| IeError::Invalid("menu script path is not valid UTF-8".into()))?;
    reg_set_string(HIVE_CURRENT_USER, key, None, script)?;
    reg_set_dword(HIVE_CURRENT_USER, key, Some("Contexts"), contexts)?;
    Ok(())
}

pub fn menu_ext_registered_at(key: &str) -> Result<bool, IeError> {
    Ok(reg_get_string(HIVE_CURRENT_USER, key, None)?.is_some())
}

pub fn unregister_menu_ext_at(key: &str) -> Result<(), IeError> {
    reg_delete_tree(HIVE_CURRENT_USER, key)?;
    Ok(())
}

pub fn register_menu_ext(script_path: &Path) -> Result<(), IeError> {
    register_menu_ext_at(MENU_KEY, script_path, MENU_CONTEXTS_DEFAULT)
}

pub fn unregister_menu_ext() -> Result<(), IeError> {
    unregister_menu_ext_at(MENU_KEY)
}
