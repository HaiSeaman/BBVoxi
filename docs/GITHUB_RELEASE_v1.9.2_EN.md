# BBVoxi 1.9.2 Release Notes

**BBVoxi is a Windows push-to-talk voice input method: hold the hotkey, speak, release and the text is typed.**

**Version 1.9.2 brings four practical improvements: full WebDAV cloud backup & restore, memory-mapped system fonts (removing ~74MB of duplicated private heap), event-driven repainting (idle GPU usage from 2%–3% down to near 0%), and virtual scrolling for the history list (saving ~15MB when full).**

## ✨ Highlights

### 1. Full WebDAV Cloud Backup & Restore (New)
- Reuses your existing WebDAV configuration (same server, credentials and remote directory) — **no second WebDAV setup required**. Backups are stored separately at `{remotePath}/bbvoxi/backup.json`, leaving XIME's clipboard files (`clipboard/current.json` and `clipboard/blobs/`) untouched.
- WebDAV card buttons are now two equal-width rows: `Test Connection | Sync Now`, and `Back Up Now | Restore Backup | Save Config`.
- **Backup contents**: all settings (Qwen / Doubao / Hunyuan/Tencent API keys, endpoints, models, hotkey, theme, floating bar, sounds, microphone, dictionary, sensitive words, device-link/WebDAV switches), recognition history (up to 500 entries), and performance statistics (model usage time/prices/messages/chars, recognition latency, 10-minute buckets, last failure).
- **Not included**: WebDAV password (neither plaintext nor DPAPI ciphertext — same security policy as the local config backup), LAN P2P pairing/identity data, and logs.
- **Restore Backup** downloads and validates the format, version, hotkey and performance data first, then shows a confirmation dialog with a summary (backup time, source version, provider, dictionary counts, whether API keys are included, history count). **Nothing on this PC is modified before you confirm.** On confirm, the current config is first saved to `config.before-import.json`, then config, history and stats are restored and applied immediately. The current WebDAV password is kept when the server and username match (so sync does not break after restore); otherwise you will be asked to re-enter it.
- Backup/restore works even when "Enable WebDAV sync" is off. Unsaved changes or a missing WebDAV server address block the action with a clear hint. HTTPS certificates are validated; plain `http://` shows a warning.

### 2. Memory-Mapped System Fonts (Memory Optimization)
- Fixed egui 0.35 duplicating system font bytes (Microsoft YaHei regular/bold + Segoe UI were stored twice in the private heap, ~73.4MB). Fonts are now loaded via read-only Windows file mapping (`CreateFileMappingW` + `MapViewOfFile`) and handed to egui as `Cow::Borrowed`; unrendered glyph pages are not read into memory, with automatic fallback to the old whole-file read if mapping fails.
- Measured: font load + first frame private-memory delta dropped from **76,128KB to 860KB**; a full settings frame uses about 1.6MB private memory. Font files, families, UI appearance and layout performance are unchanged.
- Note: Task Manager will still show roughly ~100MB in total; the bulk is the NVIDIA OpenGL driver plus the egui/eframe framework (an empty egui+glow window commonly uses 46–99MB). Fewer fonts would not help (they no longer live in the private heap) and would change the UI look, so the renderer was not switched and the font set was not reduced.

### 3. Event-Driven Repainting (GPU Optimization)
- Fixed the unconditional 100ms repaint loop (10 FPS idle spinning) that kept OpenGL redrawing the whole window and held 2%–3% GPU at idle.
- Tray menu/click handling now uses tray-icon event callbacks; the "launch exe again to wake" path uses a blocking wait thread on the named event; idle frames are gone. Repaints are scheduled only when needed: 100ms polling while checking/downloading/restarting an update, one frame when the bottom status line expires, and a 0.5s light refresh only while on the Device Link page. Hiding the window, restarting, or resetting the floating bar position schedules an immediate logic frame. User input schedules one follow-up frame so dialogs and status messages update right away.
- The overlay requests a repaint of the ROOT viewport when its Esc fade finishes or dragging ends, ensuring the overlay viewport is unregistered and the new position is persisted promptly. Live recording/recognizing overlays keep ~60fps/~30fps child repainting.
- Result: idle GPU usage is near 0% when the window is open on the Voice Service page or similar tabs.

### 4. Virtual Scrolling for History
- The history list now lays out and paints only the visible rows, keeping the exact same row height, spacing, scrollbar and copy button behavior.
- With 500 Chinese history entries: per-page private-memory delta dropped from **18,372KB to 3,664KB**, font atlas from 4MB to 2MB, cached galleys from 1039 to 53.

### 5. Review & Fixes
- Restore keeps the current WebDAV password, clears cached price inputs / mic-probe state on the Performance page, and discards a pending cloud preview when the window is hidden; history/perf writes roll back in memory on disk failure; cloud backup validates format/version/hotkey/perf strictly.
- Event-driven repaint covers immediate logic frames for hide/restart/overlay-position-reset; tray creation still retries every 30s; overlay closing and drag-end explicitly wake the root viewport.
- 11 new automated tests; total **561 passed / 0 failed / 11 ignored**. `cargo fmt --check`, `cargo check --locked`, `cargo clippy --all-targets --locked -- -D warnings` (zero warnings) and `cargo build --release --locked` all pass.

## 📦 Release Asset

- File: `BBVoxi-1.9.2.exe`
- Size: **11,126,784 bytes**
- SHA-256: `7C613F754AD17CFB01DF33A196DF3112A62E709D89CE48B97BAAADFD746096C6`
- Platform: Windows 10 1809+ / Windows 11 (x86_64)
- Config version 3 (fully compatible with old configs); `perf.json` schema version 4; direct dependencies unchanged (23 crates)
- License: GPL-3.0-or-later

## ⬆️ Upgrading from 1.9.1

1. Right-click the tray icon and quit the old BBVoxi.
2. Run `BBVoxi-1.9.2.exe` (you can replace the old exe); the bottom-right version label should show `v1.9.2`.
3. All existing settings, API keys, history, performance stats, P2P pairings and WebDAV settings are preserved.
4. On the Device Link page, the WebDAV card now has a second row: `Back Up Now | Restore Backup | Save Config`. Run Test Connection → Save Config → Back Up Now; restoring always asks for confirmation first.

## ⚠️ Notes

- Only one backup file is kept at `{remotePath}/bbvoxi/backup.json`; backing up again overwrites the previous file.
- The backup contains plaintext API keys (so they work immediately after restore) — do not share the file. It does not contain the WebDAV password or P2P pairing information; P2P must be re-paired after restoring on another PC.
- Restoring overwrites local settings, history and stats as a whole (the previous config is saved to `config.before-import.json` first).
- This release was verified with headless/unit tests only (no manual GUI/real WebDAV server regression): run Test Connection before backing up/restoring and check tray/wake/overlay interactions on your machine.
- Speech recognition was not re-tested with live API keys (recognition protocols are unchanged in this release).

> See `docs/v1.9.2-版本简介.md`, `docs/RELEASE_v1.9.2.md`, `docs/云端备份与内存GPU优化实现报告-v1.9.2.md` and `docs/版本历史.md` for full details.
