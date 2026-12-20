# MyDLM

Independent, IDM-parity download manager written in Rust (clean-room).
Own muxer, own extractor, own driver stack. No ffmpeg, no yt-dlp.

- `ROADMAP.md` — phase plan
- `docs/ARCHITECTURE.md` — layers and crates
- `docs/IPC.md` — protocol spec
- `docs/CLEAN-ROOM.md` — clean-room rules

- Build: `cargo build --workspace`
- Rust tests: `cargo test --workspace`
- Browser-extension tests: `node --test 'extension/tests/*.test.cjs'`

GitHub Actions runs the Rust workspace and browser-extension suites on Windows for pushes and pull requests.
