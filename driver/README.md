# MyDLM kernel drivers (Phase 8, VM-first)

Two WDM drivers share one bounded contract with `crates/driverlink`:

- `wfp/` - WFP callout on ALE_FLOW_ESTABLISHED_V4/V6 (inspection only, never blocks),
  exposes `\Device\MyDlmSniff` (`\\.\MyDlmSniff`). Primary driver.
- `tdi/` - legacy TDI filter over `\Device\Tcp`/`\Device\Udp` capturing TDI_CONNECT,
  exposes `\Device\MyDlmTdiSniff` (`\\.\MyDlmTdiSniff`). Fallback only; load one at a time.
- `common/mydlm_ioctl.h` - wire contract mirrored in `crates/driverlink/src/protocol.rs`.
- `common/mydlm_queue.h` - 256-entry spinlock ring, drop-newest on overflow, pid filter.

Wire contract (METHOD_BUFFERED):
- `IOCTL_MYDLM_REGISTER` (0x00222000) in `MYDLM_SUBSCRIBE` (12 bytes, pid 0 = all)
- `IOCTL_MYDLM_UNREGISTER` (0x00222004)
- `IOCTL_MYDLM_READ_EVENT` (0x00222008) out `MYDLM_FLOW_EVENT` (128 bytes) or `STATUS_NO_MORE_ENTRIES`
- `IOCTL_MYDLM_GET_STATS` (0x0022200C) out `MYDLM_STATS` (32 bytes)

Limits and honesty:
- Flow event carries at most 64 leading plaintext bytes and only if captured.
  Both current drivers record metadata only (FirstBytesLen = 0); media
  heuristics in driverlink act on any prefix present (plaintext HTTP response
  or request -> hint; TLS -> flagged encrypted, never a URL).
- No URL extraction claims over TLS.

Build (Visual Studio C++ build tools + Windows SDK; no WDK install needed):
    powershell -File driver\build.ps1 -Driver all

`build.ps1` uses an installed WDK 10.0.26100.0 if present, otherwise downloads the
Microsoft.Windows.WDK.x64 NuGet package once into
`%LOCALAPPDATA%\MyDLM\wdk\10.0.26100.6584\c`. It compiles each driver with cl,
links the .sys, copies the INF, and generates the .cat with Inf2Cat. Requires no
admin rights.

Test-sign + enable test signing (elevated prompt; current machine or VM):
    powershell -File driver\sign-test.ps1
    # reboot so testsigning applies, then in an elevated prompt:
    pnputil /add-driver driver\wfp\bin\x64\Release\mydlm_wfp.inf /install
    # pnputil stages the package (oemNN.inf); register the kernel service explicitly:
    Copy-Item driver\wfp\bin\x64\Release\mydlm_wfp.sys C:\Windows\System32\drivers\mydlm_wfp.sys -Force
    sc.exe create mydlm_wfp type= kernel start= demand binPath= "C:\Windows\System32\drivers\mydlm_wfp.sys"
    sc.exe start mydlm_wfp
    sc.exe query mydlm_wfp
    # runtime check while the driver is running:
    cargo test -p mydlm-driverlink
    # cleanup:
    sc.exe stop mydlm_wfp
    pnputil /delete-driver mydlm_wfp.inf /uninstall /force
    # after cleanup: bcdedit /set testsigning off, remove the test cert, reboot

VM checks:
- `sc query mydlm_wfp` RUNNING; `driverquery` lists it.
- `cargo test -p mydlm-driverlink` live probe opens the device or reports absent cleanly.
- Driver Verifier: standard flags + Force IRQL checking on mydlm_wfp; exercise start/stop and IOCTLs, expect clean unload without bugcheck.

No-VM path verified on Windows 11 host: build (portable WDK NuGet), test-sign,
testsigning enable, elevated pnputil/sc create/sc start, live IOCTL event capture
all passed. Driver Verifier remains optional hardening. The self-signed test cert is for local test signing only; a public
release needs Microsoft attestation/WHQL signing.

Build status at authoring time: `build.ps1` produced x64 `mydlm_wfp.sys`
(14848 bytes), `mydlm_tdi.sys` (13312 bytes) and both `.cat` files with zero
warnings. Loading was not run on the authoring account (non-admin).
