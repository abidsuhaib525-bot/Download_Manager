# MyDLM parity checklist vs IDM

Clean-room feature parity ledger. Status definitions:

- verified: runtime-checked against an installed layout by mydlm-setup parity.
- implemented: shipped code with passing automated tests; not exercised by the install check.
- pending: not yet runtime-verified on the target host (blocked step or optional verification).
- failed: expected artifact or registration missing.

Run the live checklist:

    mydlm-setup parity --install-dir "%LOCALAPPDATA%\Programs\MyDLM" --json

| Area | IDM capability | MyDLM implementation | Status |
|---|---|---|---|
| Packaging | Single installer | packaging/build.ps1 + IExpress bundle (MyDLM-Setup.exe); mydlm-setup CLI | verified |
| Packaging | Uninstaller + registry cleanup | mydlm-setup uninstall removes files, COM, protocol, IE, native-host, Run and Uninstall keys | verified |
| Integration | Explorer right-click menu | mydlm_shellext.dll COM context menu (CLSID 6D2B7C41-...) + automation object | verified |
| Integration | Browser capture | Chromium MV3 + Firefox MV2 extension v0.2: chrome.downloads download takeover (cancel + route to host with Referer/Cookie/UA, YouTube referrer -> add_youtube), webRequest media sniffer per tab, toolbar popup (host status, takeover toggle, grabbed media + Download, Grab page links), YouTube button + quality menu, context menus; signed CRX3 auto-installed into Chrome/Edge via HKCU external-extension registry by installer; native messaging host manifests for Chrome/Edge/Firefox | verified |
| Integration | mydlm:// protocol handler | mydlm-protocol.exe routes URIs and URLs to engine pipe | verified |
| Integration | IE MenuExt + toolbar | mydlm-bridge-ie registers MenuExt script and Extensions toolbar button | verified |
| Engine | Segmented HTTP download + resume | mydlm-engine byte-range segments with verified range probing, sequential fallback, strong ETag/Last-Modified validation, crash recovery with one-time legacy state migration, bounded request/body retries, 30-second response-header and stream-idle timeouts, Retry-After support and disk-space checks | implemented |
| Engine | Server-provided filenames | Safe Content-Disposition filename/filename* parsing, percent-decoded URL path names; auto-selected destinations are collision-safe and preserve partial bytes on rename | implemented |
| Engine | Queue + concurrency control | Dynamically adjustable active-job limit with cancellation-aware waiters (queued jobs can pause immediately); persisted paused/failed jobs can be removed; live configure IPC op (concurrency, segments, global speed ceiling) | implemented |
| Engine | Speed limiter | Global speed_limit_bps in engine live config, pushed from UI settings | implemented |
| App | Scheduler | Windowed start/stop scheduler tick pauses and resumes active jobs | implemented |
| App | Tray + global hotkey | Win32 tray icon, close-to-tray, Ctrl+Alt+N | implemented |
| App | Languages | English + Roman Urdu string tables | implemented |
| Media | Video grab + own mux | YouTube extraction, remux-only MP4/WebM muxer (no ffmpeg/yt-dlp) | implemented |
| Media | Media sniffer / flow metadata | WFP callout driver built + test-signed + loaded on Windows 11 host; live IOCTL events verified (IPv4/IPv6 metadata, queue 256, drop-newest); TDI fallback built/test-signed | verified |
| Update | Update checker | mydlm-updater JSON feed + SHA-256 verification + CLI | implemented |
| Packaging | Code signing hook | mydlm-setup sign-args/verify-args + packaging/sign.ps1 (signtool, test cert) | implemented |

All product names, GUIDs, registry keys and resources are original MyDLM clean-room work.
