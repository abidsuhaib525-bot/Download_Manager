# Clean-Room Rules

1. MyDLM is an independent reimplementation of IDM behaviour. No IDM executable, DLL, translation file, or asset is copied, bundled, or shipped.
2. No IDM identifiers are reused: host name is `com.mydlm.host`, protocol is `mydlm://`, own extension ID, own registry keys (`HKCU\Software\MyDLM`), own file-type DB format.
3. Behaviour is learned from public knowledge (HTTP range, native messaging, container formats, YouTube player responses, WFP/TDI APIs) and read-only observation on a licensed installation.
4. All code is written fresh in Rust/C++/JS. Third-party open-source crates are allowed under their licenses with attribution; no ffmpeg, no yt-dlp.
5. Test fixtures (sample media) come from public/original recordings, not extracted from IDM.
