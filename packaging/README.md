# MyDLM packaging

Phase 11 packaging, signing, update checking and VM acceptance harness.

## Build and stage

    powershell -NoProfile -ExecutionPolicy Bypass -File packaging\build.ps1
    powershell -NoProfile -ExecutionPolicy Bypass -File packaging\build.ps1 -Bundle

- dist\ receives mydlm-app.exe, mydlm-engine.exe, mydlm-host.exe, mydlm-broker.exe, mydlm-protocol.exe, mydlm_shellext.dll, mydlm_bridge.dll, mydlm-setup.exe, mydlm-updater.exe, and both browser extensions under extensions\chrome and extensions\firefox.
- -Bundle packs dist into payload.zip and wraps it with Windows IExpress into packaging\MyDLM-Setup.exe (single EXE, no external installer runtime).

## Install / uninstall (per-user, no admin)

    dist\mydlm-setup.exe install --source dist
    dist\mydlm-setup.exe verify
    dist\mydlm-setup.exe parity --install-dir "%LOCALAPPDATA%\Programs\MyDLM"
    dist\mydlm-setup.exe uninstall

Installed components and registrations (all HKCU):

- files under %LOCALAPPDATA%\Programs\MyDLM plus .mydlm-install marker
- Explorer COM context menu + automation object (mydlm_shellext.dll)
- mydlm:// protocol handler -> mydlm-protocol.exe
- IE MenuExt entry + toolbar button
- Chrome/Edge/Firefox native messaging manifests -> mydlm-host.exe
- Run entries for engine + app, and Add/Remove Programs uninstall entry

## Signing

    powershell -File packaging\sign.ps1 -Dir dist -TestCert
    powershell -File packaging\sign.ps1 -Dir dist -Pfx cert.pfx -PfxPassword secret
    powershell -File packaging\sign.ps1 -Dir dist -Thumbprint <sha1>
    powershell -File packaging\sign.ps1 -Dir dist -VerifyOnly

mydlm-setup sign-args emits the exact signtool argument array for any artifact.

## Update checker

mydlm-updater checks a JSON feed { version, url, sha256, notes }:

    mydlm-updater --check --feed https://host/update.json --current 1.0.0
    mydlm-updater --verify update.json MyDLM-Setup.exe

Exit codes: 0 up to date / verified, 10 update available, 1 error, 2 usage.

## VM harness

    powershell -NoProfile -ExecutionPolicy Bypass -File packaging\vm-harness.ps1

Runs install -> verify -> parity -> local HTTP probe server -> engine start -> enqueue via protocol handler -> SHA-256 byte check -> uninstall -> clean check and prints a JSON summary. Run on a fresh Windows 10/11 VM snapshot for the Phase 11 acceptance gate.

## Clean-room note

All product names, registry keys, GUIDs and binaries are MyDLM/original; no IDM binaries, resources or trademarks are used. IDM parity is a feature checklist only (docs/PARITY.md).
