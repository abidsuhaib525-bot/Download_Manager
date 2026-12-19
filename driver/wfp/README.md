# WFP callout driver (Phase 8)

WDM driver `mydlm_wfp.sys`. Registers inspection-only callouts on
`FWPM_LAYER_ALE_FLOW_ESTABLISHED_V4` / `_V6` under its own sublayer and
pushes bounded 128-byte `MYDLM_FLOW_EVENT` records to a 256-entry queue
exposed on `\Device\MyDlmSniff` (`\\.\MyDlmSniff`).

- Source: `mydlm_wfp.c`, `mydlm_wfp.inf`, `mydlm_wfp.vcxproj` (links `fwpkclnt.lib`).
- Wire: `../common/mydlm_ioctl.h`, queue: `../common/mydlm_queue.h`.
- Unload: filter -> callout -> sublayer -> engine close -> callout unregister -> symlink/device/pool.
- FirstBytesLen is 0 in this driver (ALE carries no payload). No URL claims over TLS.
- Build/sign/load: see `../README.md` and `../build.ps1` / `../sign-test.ps1`. VM-first.
