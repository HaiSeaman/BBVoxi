# BBVoxi v1.10.3 Release Notes

BBVoxi is a Windows push-to-talk voice input method: hold the hotkey, speak, release — the recognized text is typed into the active window.

## Highlights

### 1. Three soft eye-care light themes + a 2×3 swatch picker (six themes total)

- "System Settings → Startup & Appearance → Interface Theme" is now a **2×3 swatch grid**: Follow System / Light Purple (formerly "Light", same colors) / **Light Blue** / **Beige** / **Light Green** / Dark.
- New low-saturation palettes (inspired by Material 3 tinted surfaces and eye-care palettes):
  - **Light Blue (mist blue)**: page `#E0ECF6`, card `#F3F8FC`, text `#192B3B`, primary `#2F6B99`.
  - **Beige (oat paper)**: page `#ECE5D7`, card `#FAF6EE`, text `#2E261D`, primary `#7D5430`.
  - **Light Green (soft bean-paste)**: page `#E0EEE5`, card `#F3F9F5`, text `#1B3323`, primary `#2C7652`.
- Text, muted labels, status pills and buttons all pass **WCAG ≥ 4.5:1** contrast; card shadows are tinted from the text color instead of purple. Clicking a swatch applies and saves the theme immediately without saving other pending form edits.

### 2. Batch-1 UI layout & typography polish (skin only, no feature changes)

- Consistent right-edge alignment for card button groups, export/import and the bottom Save bar; 76px label column with equal-width controls; full-width numeric field for "recent N items".
- Fixed egui auto-spacing double-counting (`vspace` gives exact net gaps): real 12px card gaps, 8px separator padding; equal 104px segments for size and double-tap speed selectors.
- Five integer font sizes (20 / 19 / 15 / 13 / 12px, bold for titles); unified card headers; unified 32px modal footers across all 10 dialogs.
- Disabled primary buttons now draw an opaque `field` background with `muted` text (no washed-out outer opacity); hotword tag box and plugin permission chips no longer reserve extra height.

### 3. Five bugs fixed after code review

1. **Local config salvage**: a single corrupt field no longer resets the whole config or clears the local WebDAV DPAPI password (`salvage_local_config` validates each JSON leaf individually and never auto-overwrites the original file).
2. **Discard changes restores persistent input**: `discard_changes` now also calls `apply_persistent_to_hook()` so the keyboard hook matches saved settings.
3. **Plugin voice hotkey save / UI candidate checks**: now also validate against persistent-input gestures (`persistent_allows_plugin`).
4. **Enabling plugin voice master toggle**: rejects combinations that conflict with persistent-input gestures instead of persisting them.
5. **Isolated test wake event**: tests use `BBVoxi_ShowSettings_TestOnly` under `#[cfg(test)]` so they no longer steal signals from or pop up a running production instance (`BBVoxi_ShowSettings`).

### 4. Uniform release asset name `BBVoxi.exe` + auto-update compatibility

- Both local packaging and the GitHub Release asset are now named **`BBVoxi.exe`** (no version suffix). The version appears in the app UI as **`v1.10.3`**.
- Auto-update asset selection order: exact `BBVoxi.exe` → legacy `BBVoxi-<version>.exe` → single-exe fallback.
- Older clients (1.10.2 and earlier) can still auto-update to 1.10.3 via their existing single-exe fallback. Config version stays 3, `perf.json` stays v4; ASR protocols, plugin system and AI Translator 1.0.1 are unchanged; direct dependencies stay at 23.

## Verification

- `cargo test --locked` (main app): **704 passed / 0 failed / 14 ignored** (16 new regression tests)
- AI Translator plugin tests: 53 unit + 23 mock API + 9 protocol E2E = **85 passed / 0 failed / 1 ignored**
- `cargo clippy --all-targets --locked -- -D warnings` (main and plugin): clean; `cargo fmt --all -- --check`: clean
- Local package: `BBVoxi.exe`, 11,621,376 bytes, SHA-256 `FE1CF33EF085390FDC887B1D125775B0FFBDC43B4091AC5638D97F1F889D44F1` (local Rust 1.100.1 build; the GitHub Release asset is built and uploaded by CI on Rust 1.92.0 from the same commit, so binary size/digest naturally differ).

## Compatibility & Upgrade

- Auto-update: click "检查更新" in an older build and confirm.
- Manual upgrade: **quit BBVoxi from the system tray first** (single-instance behavior otherwise just wakes the old window), then run the new `BBVoxi.exe`; the bottom-right label should read `v1.10.3`.
- All existing API keys, history, performance stats and saved prices, hotkeys/persistent gestures, P2P/WebDAV settings and plugin configuration are preserved.

## Known Limitations

- No hands-on real-device GUI validation yet (CPU-rendered screenshots and in-memory click tests were used instead).
- 14 manual test cases requiring network/microphone/real clipboard remain ignored.

> See `docs/v1.10.3-版本简介.md`, `docs/RELEASE_v1.10.3.md`, `docs/护眼主题与排版皮肤及稳定性优化实现报告-v1.10.3.md` and `docs/版本历史.md` for full details.
