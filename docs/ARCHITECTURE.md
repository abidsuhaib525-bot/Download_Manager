# MyDLM Architecture

IDM-parity clone. Clean-room: own code, own identifiers, no IDM binaries/assets/translations reused.

## Layers

```
Browser extension (Chrome MV3 / Edge / Firefox)
  ├─ content script: media detect + "Download with MyDLM" button + quality menu
  └─ background: cookies/user-agent + native messaging
        │  stdio, 4-byte LE length + JSON
Native host (mydlm-host)
  ├─ manifest + registry registration
  └─ named-pipe client -> engine
        │  named pipe, JSON-line
Engine (mydlm-engine)  ← single process
  ├─ queue / scheduler / state store (crash-safe)
  ├─ segmented HTTP downloader (resume, ETag validation)
  ├─ YouTube extractor (formats, decipher, session cookies)
  └─ mux engine (MP4/WebM/TS) -> final file
        ▲
        │  device IOCTL (bounded)
Kernel drivers (WFP callout, TDI filter)  — flow metadata + media heuristics
        │
        ├─ Explorer shell extension / COM
        ├─ browser bridge DLLs / mydlm:// protocol / IE layer
        └─ Desktop app UI (queue, progress, tray, settings)
```

## Crates

| Crate | Role |
|---|---|
| core | shared types, segment planner, job model |
| engine | segmented download, resume, queue, scheduler, state, IPC server |
| mux | own remux/mux: MP4, WebM/MKV, TS/AAC |
| media | container/codec metadata parser |
| youtube | player response, formats, decipher, session |
| classify | file-type classifier + DB |
| fs | temp/storage helpers |
| netmon | user-mode traffic observer |
| grabber | page link scanner |
| host | native messaging host |
| broker | privilege broker, medium-IL launch |
| bridge | browser/native bridge DLLs, protocol handler |
| bridge-ie | IE integration |
| driverlink | kernel<->user IOCTL client |
| shellext | Explorer context menu |
| com | COM automation + type library |
| app | desktop UI |

## Key decisions

- Single engine process; all entry points talk to it over a named pipe.
- Media URLs come from extension session -> host -> engine. Kernel drivers provide flow metadata/heuristics only (TLS encrypts URLs).
- Mux is remux-only; no transcoding. Own muxer, no ffmpeg.
- Drivers are VM-first, test-signed, Verifier clean, bounded IOCTL.
