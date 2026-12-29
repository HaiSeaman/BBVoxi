# BBVoxi v1.10.4 Release Notes

BBVoxi is a Windows push-to-talk voice input method: hold the hotkey, speak, release — the recognized text is typed into the active window.

## Highlights

### 1. Snappier live typing and non-blocking wrap-up

- **Coalesced partial results**: consecutive partial recognition results are queued and synced to the screen once after the currently queued recognition messages are processed. Stop/Cancel commands have higher priority and are not delayed by partial coalescing or network writes.
- **Background persistence and async wrap-up**: history and performance statistics are flushed by a background writer (atomic temp-file replace, failed writes keep the dirty flag for retry). Closing the WebSocket connection is moved off the final text delivery path.
- **Text injection optimization**: production `SendInput` batch size is finalized at **64 UTF-16 code units** (the first batch carries 11 modifier-reset events, so 59 units; later batches 64). Faster diff path, unit-based residual truncation and buffer reuse were added; Chinese, Emoji, rare CJK surrogate pairs, newline/Tab and backspace semantics are unchanged. A test-only `src/bench.rs` benchmark suite was added (all real desktop benchmarks are `#[ignore]`).

### 2. Doubao & Qwen ASR improvements and stability

- **Doubao 50 ms audio framing**: Doubao realtime capture now uses 50 ms frames (800 samples at 16 kHz, within the vendor's recommended 20–100 ms range); Qwen and Tencent Hunyuan remain at 100 ms (1600 samples). Queue capacity stays at ~16 seconds of audio by sample count (320 Doubao frames / 160 frames for others), and drain pacing follows each provider's frame duration. Doubao append events are formatted directly to JSON, removing an intermediate JSON tree and extra serialization copy.
- **Qwen WebSocket serial reuse**: following the official lifecycle (`task-finished` → new `task_id` `run-task` on the same connection, one task at a time, ~60 s idle timeout), one healthy idle connection is kept in the session worker (no global pool, no extra background thread). It is reused only for the same Qwen endpoint/key/model within **45 s of the actual `task-finished` timestamp**, rebuilding a fresh backend and `Transcript`; config changes, cancel, errors or stale connections are discarded and reconnected.
- **Qwen startup & race fixes**: process-wide shared rustls `ClientConfig` (certificate root store and TLS session ticket cache) plus `TCP_NODELAY`; a permanent `peer_closed` flag forbids reuse after a Close frame; idle time is measured from the monotonic timestamp when `task-finished` was actually received, and expired connections are discarded before reuse.
- **Cross-provider stability**: fixed WebSocket Close frames whose acknowledgement could be lost when the outer `recv` future was cancelled; treated closed command channels (program exit) as immediate cancellation across recording, drain, final wait and plugin processing; raised the tail-frame wait to 400 ms to match the capture thread's 50 ms poll + 300 ms drop wait.

### 3. Four practical bugs fixed

1. **Plugin empty/blank output no longer swallows recognized text**: empty, whitespace-only or malformed plugin output is treated as a failure and the original text is kept for delivery and history.
2. **Auto-update requires a valid SHA-256**: missing, non-sha256, malformed or mismatching digests now cause the downloaded file to be deleted and automatic installation to be refused (manual download remains available).
3. **WebSocket Close frame cancellation race**: Close frames and their acknowledgements are preserved across `recv` cancellation; abnormal close codes/reasons are still reported.
4. **Background history/perf persistence**: failed flushes retain dirty state for retry; concurrent writes with clear/restore are serialized under `write_lock` so stale data cannot overwrite newer state.

### 4. Other

- README cover screenshot updated to the latest UI image.
- Config version stays 3, `perf.json` stays v4, `history.json` format unchanged; plugin protocol `api_version = 1` and AI Translator 1.0.1 are unchanged; ASR authentication/endpoints/parameters are unchanged.
- Direct dependencies: 23 → **24** (only `webpki-roots = "0.26"`, matching the version already used by `tokio-tungstenite`).

## Verification

- `cargo test --all-targets` / `cargo test --locked`: **769 passed / 0 failed / 21 ignored** (v1.10.3 was 704/14; +65 passing tests; new ignored entries are manual desktop probes/benchmarks that never run automatically)
- `cargo clippy --all-targets -- -D warnings`: clean
- `cargo test --release --no-run`: passed
- `cargo build --release --locked`: passed; local package `dist\BBVoxi.exe` — **11,643,904 bytes**, SHA-256 `0F132AC5F6487330988A473087DBD7EFE7E5A27B612A58A1A44289BF6AA366D6` (CI builds the GitHub Release asset with Rust 1.92.0; binary size/hash naturally differ by toolchain)

## Compatibility & Upgrade

- Auto-update: click "检查更新" in an older build and confirm; the new updater strictly verifies GitHub's SHA-256 digest.
- Manual upgrade: **quit BBVoxi from the system tray first** (single-instance behavior otherwise just wakes the old window), then run the new `BBVoxi.exe`; the bottom-right label should read `v1.10.4`.
- All existing API keys, history, performance stats/prices, hotkeys/persistent gestures, themes, P2P/WebDAV settings and plugin configuration are preserved.

## Known Limitations

- No hands-on real desktop GUI, microphone or SendInput validation in this release (project automation boundary); 21 manual tests requiring real devices/desktop/network remain ignored.
- Qwen connection reuse, 45 s expiry and Close non-reuse are verified with a local mock WebSocket; long-running behavior against the real service should be observed in normal use.

> See `docs/v1.10.4-版本简介.md`, `docs/RELEASE_v1.10.4.md`, `docs/ASR性能优化与稳定性修复实现报告-v1.10.4.md` and `docs/版本历史.md` for full details.
