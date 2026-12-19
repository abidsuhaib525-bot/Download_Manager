# MyDLM IPC Protocol (v1)

## 1. Native messaging framing (extension <-> host)

- Transport: Chrome/Firefox native messaging (stdio).
- Framing: 4-byte little-endian unsigned length, then JSON UTF-8 payload.
- Max message: 1 MiB (hard reject above).

### Extension -> host

```json
{
  "action": "add_youtube",
  "pageUrl": "https://www.youtube.com/watch?v=...",
  "itag": 137,
  "formats": [],
  "cookies": "...",
  "visitorData": "...",
  "userAgent": "..."
}
```

Actions: `add_generic`, `add_youtube`, `ping`.

### Host -> extension

```json
{ "ok": true, "jobId": "job-..." }
```
```json
{ "ok": false, "error": "human readable" }
```

## 2. Named pipe (host/bridge/UI <-> engine)

- Pipe name: `\\.\pipe\mydlm-engine`
- Framing: newline-delimited JSON (one object per line).
- Max line: 1 MiB.

### Requests

```json
{ "op": "enqueue", "url": "...", "destination": "...", "headers": {} }
```
```json
{ "op": "pause", "id": "job-..." }
```
```json
{ "op": "resume", "id": "job-..." }
````
```json
{ "op": "cancel", "id": "job-..." }
```
```json
{ "op": "list" }
```

### Events (engine -> subscribers)

```json
{ "event": "progress", "id": "job-...", "bytesDone": 1048576, "totalBytes": 52428800, "bytesPerSec": 2097152 }
```
```json
{ "event": "state", "id": "job-...", "status": "completed" }
```

## 3. Driver comm (engine/driverlink <-> kernel)

- User-mode client: `crates/driverlink` (`DriverClient`, `poll_once/poll_batch`, `probe_driver`).
- Devices: WFP primary `\\\\.\\MyDlmSniff` -> \Device\MyDlmSniff; legacy TDI fallback `\\\\.\\MyDlmTdiSniff` -> \Device\MyDlmTdiSniff (driverlink tries WFP then TDI). Load one driver at a time.
- Transport: `DeviceIoControl`, METHOD_BUFFERED, FILE_ANY_ACCESS; CTL_CODE(FILE_DEVICE_UNKNOWN 0x22, fn, 0, 0).
- IOCTLs:
  - `IOCTL_MYDLM_REGISTER = 0x00222000` in `MYDLM_SUBSCRIBE` (12 bytes: Size=12, Version=1, Pid; Pid 0 = all) -> STATUS_SUCCESS or STATUS_REVISION_MISMATCH / STATUS_INFO_LENGTH_MISMATCH.
  - `IOCTL_MYDLM_UNREGISTER = 0x00222004` -> clears subscription and queue.
  - `IOCTL_MYDLM_READ_EVENT = 0x00222008` out `MYDLM_FLOW_EVENT` (128 bytes) -> STATUS_SUCCESS, or STATUS_NO_MORE_ENTRIES when empty, STATUS_BUFFER_TOO_SMALL if out < 128.
  - `IOCTL_MYDLM_GET_STATS = 0x0022200C` out `MYDLM_STATS` (32 bytes) -> STATUS_SUCCESS.
- Fixed structs (little-endian, packed to 8):
  - `MYDLM_FLOW_EVENT` (128): u32 Size(0)=128, u32 Version(4)=1, u32 Pid(8), u32 Protocol(12; 6/17), u32 Direction(16; 0 out/1 in/2 unknown), u8 LocalAddr[16](20), u8 RemoteAddr[16](36), u16 LocalPort(52, host order), u16 RemotePort(54, host order), u8 AddressFamily(56; 2=IPv4, 23=IPv6), u8 Reserved[3](57), u32 FirstBytesLen(60, <=64), u8 FirstBytes[64](64).
  - `MYDLM_SUBSCRIBE` (12): u32 Size, u32 Version, u32 Pid.
  - `MYDLM_STATS` (32): u32 Size, u32 Version, u64 EventsCaptured, u64 EventsDropped, u32 QueueDepth, u32 QueueCapacity(256).
- Queue: 256 entries non-paged, spinlock, drop-newest on overflow; EventsCaptured counts post-filter pushes, EventsDropped counts overflow drops.
- Body semantics: flow events are connection metadata. FirstBytes, when present, are at most 64 leading plaintext bytes captured by a driver; current WFP/TDI drivers record metadata only (FirstBytesLen=0). driverlink heuristics act only on an actual prefix: plaintext HTTP response/request can yield a media hint (response URL synthesized as `http://<remote>:<port>/download` and flagged inferred; request URL uses Host header or inferred remote), TLS record prefix is flagged encrypted and never yields a URL. No URL extraction claims over TLS.

## 4. Custom protocol `mydlm://`

Registered under `HKCU\Software\Classes\mydlm` (`URL Protocol` empty value, `shell\open\command` = `"<mydlm-protocol.exe>" "%1"`). Protocol handler, browser hook DLL, toolbar and IE integration all funnel into the engine named pipe (`op:"enqueue"` / `op:"ping"`).

Shape: `mydlm://<action>?<param>=<value>&...` (percent-encoded keys/values; `+` is literal plus; scheme and action case-insensitive; fragment ignored).

Actions:
- `download` — route one download.
- `ping` — engine liveness check.

`download` parameters:
- `url` (required, http/https only, max 8 KiB, no whitespace/control chars)
- `destination` (optional absolute path, max 1024 bytes, no `" < > | ? *` or control chars)
- `referer` (optional, http/https URL)
- `cookie` (optional -> request header `Cookie`)
- `userAgent` (optional -> request header `User-Agent`)
- `h.<Header-Name>` (optional custom request header; `Host`, `Content-Length`, `Transfer-Encoding`, `Connection` rejected; max 16 headers, name <= 64 bytes token, value <= 8 KiB)

Limits: raw URI <= 16 KiB, <= 32 params, no control characters, malformed percent escapes or non-UTF-8 reject.

Mapped engine request (```json```):
```json
{ "op": "enqueue", "url": "https://cdn.test/movie.mp4", "destination": "C:\\Users\\me\\Downloads\\movie.mp4", "headers": { "Referer": "https://site.test/page", "Cookie": "SID=abc", "user-agent": "..." } }
```
Engine replies `{ "ok": true, "id": "job-..." }`; handler prints `{ "ok": true, "jobId": "job-..." }` (ping: `{ "ok": true, "pong": true }`), exit 0, or `{ "ok": false, "error": "..." }` with exit 1 (usage = 2).

Hook DLL C ABI (UTF-16, NUL-terminated out buffer, return codes 0 ok/queued, 1 queued response, negative error):
- `MyDlmBridge_Ping() -> i32`
- `MyDlmBridge_HandleUrl(url, referer, out, out_cap) -> i32`
- `MyDlmBridge_HandleResponse(url, content_type, content_disposition, content_length, referer, out, out_cap) -> i32` (1 queued, 0 not a download)

IE integration: MenuExt key `HKCU\Software\Microsoft\Internet Explorer\MenuExt\Download with MyDLM` (script + Contexts 0xF3), toolbar `...\Extensions\{7C4E2B9A-3D51-4F0E-9A6B-2E8D1C5F4A70}` (`Exec` = handler).

## 4. COM automation + Explorer shell contract (Phase 9)

Identifiers (clean-room, owned by MyDLM):
- CLSID_CONTEXT_MENU {6D2B7C41-9A5E-4E0B-8D3F-5C1A2B3D4E70}, CLSID_AUTOMATION {6D2B7C51-9A5E-4E0B-8D3F-5C1A2B3D4E71}, LIBID_COM {6D2B7C52-9A5E-4E0B-8D3F-5C1A2B3D4E72}
- ProgID `MyDLM.Automation`, DLL `mydlm_shellext.dll`, type library `mydlm_com.tlb` (library MyDlmLib)

IDispatch (IMyDlmAutomation):
| DISPID | Member | Signature | Notes |
|---|---|---|---|
| 1 | Ping | VARIANT_BOOL Ping() | engine pipe reachable (true/false), never an error |
| 2 | AddDownload | BSTR AddDownload(BSTR url, VARIANT destination?, VARIANT referer?, VARIANT cookie?) | positional in natural order or named; validated via BridgeRequest; failures -> EXCEPINFO + DISP_E_EXCEPTION |
| 3 | GetVersion | BSTR GetVersion() | "1.0.0" |

Explorer context menu:
- Registration: HKCU\\Software\\Classes\\*\\shellex\\ContextMenuHandlers\\MyDLM and Directory\\shellex\\ContextMenuHandlers\\MyDLM -> CLSID_CONTEXT_MENU\\InprocServer32 (Apartment).
- IShellExtInit::Initialize reads CF_HDROP (<=64 paths). IContextMenu::QueryContextMenu inserts "Download with MyDLM" only when the selection yields work; InvokeCommand accepts the inserted command id or verb "download"; GetCommandString returns verb + help (A/W).
- Selection semantics: .url -> URL= (http/https); .html/.htm -> grabbable links resolved against <base href>; folder -> one level of .url/.html/.htm; deduped, <=64 URLs, each enqueued through the bridge to the engine pipe.
