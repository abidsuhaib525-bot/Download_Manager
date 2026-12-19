# TDI filter driver (Phase 8, legacy fallback)

WDM filter `mydlm_tdi.sys`. Attaches upper filter devices over `\Device\Tcp`
and `\Device\Udp`, observes `TDI_CONNECT` remote endpoint metadata, and
exports the same four IOCTLs on `\Device\MyDlmTdiSniff`
(`\\.\MyDlmTdiSniff`). Never blocks or modifies traffic.

- Source: `mydlm_tdi.c`, `mydlm_tdi.inf`, `mydlm_tdi.vcxproj`.
- Wire: `../common/mydlm_ioctl.h`, queue: `../common/mydlm_queue.h`.
- Unload: `IoDetachDevice` + `IoDeleteDevice` for each filter, then control device/pool.
- FirstBytesLen is 0 in this driver. Load either TDI or WFP, not both.
- Build/sign/load: see `../README.md`. VM-first.
