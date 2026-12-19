# Chrome / Edge / Firefox extension

MV3 (Chromium) / MV2 (Firefox) extension for MyDLM v0.2.0: download takeover,
media sniffer, toolbar popup, YouTube button + quality menu, context menus,
link grabber, native messaging bridge to `com.mydlm.host`.

## Files
- `manifest.json` — Chromium MV3 manifest; pinned key -> extension ID `cjjannbfiofdmndmniobmiljcjdocbel`
- `background.js` — native messaging port (serialized + reconnect-retry), download takeover (`chrome.downloads.onCreated` cancel/erase + route to host with Referer, page cookies, UA; YouTube referrer routes to `add_youtube`), webRequest media sniffer per tab, settings storage, context menus
- `popup.html` / `popup.css` / `popup.js` — toolbar popup: host connect status, takeover toggle, media list with sizes and Download buttons, Grab page links
- `content.js` — YouTube player panel (button + itag quality dropdown, SPA-aware, full error text in tooltip)
- `page-bridge.js` — page-world helper that trims `ytInitialPlayerResponse` / `#movie_player.getPlayerResponse()`
- `takeover.js` — click interception for media/download links on all http(s) pages + grab-links responder
- `shared/quality.js`, `shared/links.js` — pure helpers shared with Firefox and Node tests
- `tests/*.test.cjs` — Node tests (manifest shape, extension ID, quality menu, link detection, download takeover, media sniffer)

## Auto-install (normal)
Run `MyDLM-Setup.exe` (or `dist\mydlm-setup.exe install --source dist`). The installer copies
`mydlm-chrome.crx` into the install directory and writes the Chrome and Edge
external-extension registry keys (HKCU, no admin). On next browser start Chrome/Edge
install extension `cjjannbfiofdmndmniobmiljcjdocbel` automatically. Firefox needs a
manual temporary add-on / signed XPI from `extension-firefox/` (gecko id `mydlm@mydlm.local`).

## Manual (dev)
1. `chrome://extensions` -> Developer mode -> Load unpacked -> select this folder. The manifest `key` pins ID `cjjannbfiofdmndmniobmiljcjdocbel`.
2. Re-run the installer so `com.mydlm.host` allowlists that ID.
3. Start engine + app; the popup shows "connected" when the native host answers ping.

## Repack CRX after editing extension/
`python packaging/pack_extension.py` (needs `cryptography`; key in `packaging/extension-key.pem`, must match manifest `key`).

## Messages to host
- `{action:"ping"}`
- `{action:"add_generic", url, destination?, headers?}`
- `{action:"add_youtube", pageUrl, itag?, maxHeight?, visitorData?, cookies?, userAgent?}`

## Test
`node --test extension/tests/*.test.cjs` from `mydlm/`.

## Bench notes
- Browser downloads: `chrome.downloads.onCreated` fires for every browser download; when takeover is on, the browser download is cancelled+erased and the URL is queued in MyDLM with Referer/Cookie/UA captured at that moment. blob:/data: and non-http(s) stay in the browser. Toggle off in the popup if you want the browser to keep a download.
- Sniffer: `webRequest.onBeforeRequest` + `onHeadersReceived` keep up to 60 media URLs per tab; HLS/DASH manifests and `.ts`/`.m4s` segments are skipped.
- YouTube is a SPA: `content.js` polls `location.href` and re-requests the trimmed player response. Quality list comes from `streamingData.formats` + video `adaptiveFormats`; audio itags are dropped (host pairs audio automatically for video-only itags).
- YouTube requests use a 10-minute native timeout; generic requests 20s. Disconnects reconnect once and retry.
- Native host manifest caching: a full browser restart is required after reinstall.
