# Firefox extension (Phase 6)

WebExtension (MV2) variant of the MyDLM browser extension. Same logic files as the
Chrome build; only the manifest differs.

## Files
- `manifest.json` — MV2 manifest, `browser_specific_settings.gecko.id = mydlm@mydlm.local`
- `background.js`, `content.js`, `page-bridge.js`, `takeover.js`, `shared/{quality,links}.js`
  — identical to `extension/` (drift is checked by the Node tests)

## Install
1. `about:debugging#/runtime/this-firefox` -> Load Temporary Add-on -> pick `manifest.json`
   (or sign and install the XPI).
2. Register the native host for the Firefox add-on ID `mydlm@mydlm.local`
   (`allowed_extensions` in the Firefox host manifest under
   `HKCU\Software\Mozilla\NativeMessagingHosts\com.mydlm.host`).
3. Start the engine + host; actions use the same message shape as Chrome.

## Test
`node --test extension/tests/extension.test.cjs` (run from `mydlm/`) covers both trees.
