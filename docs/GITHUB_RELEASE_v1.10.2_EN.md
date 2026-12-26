# BBVoxi v1.10.2 Release Notes

BBVoxi is a Windows push-to-talk voice input method: hold the hotkey, speak, release — the recognized text is typed into the active window.

## Highlights

### 1. Hourly price input no longer shows "Unset" after saving

- **Before**: in Performance → Usage & Cost Estimation, after filling in a per-hour price and saving, the estimated cost was correct but the hourly price input still showed the grey placeholder "Unset"; reopening the app still showed "Unset".
- **Cause**: on the frame when the Perf tab is clicked, the table created an empty-string placeholder draft for each price input before the saved-price sync had run; the next frame's sync only fills keys that do not exist yet, so the empty draft was kept for the whole session. The cost column reads the saved price directly, so amounts were right.
- **Now**:
  - the price input is initialised from the saved `price_per_hour` on first render, so saved prices stay visible after tab switches, range switches and app restarts;
  - pressing Enter, clicking elsewhere or clicking the bottom-right "保存" button persists the price to `perf.json`;
  - on write failure or invalid input the input rolls back to the saved value with a status message.

### 2. Display text can be selected and copied

- Drag-select, double-click word select and `Ctrl+C` now work for previously hand-painted text:
  - Performance page (all four cards): card titles/descriptions, four summary cells (total duration / messages / characters / estimated cost), six recognition metrics, model table header and every row (provider / model / duration / estimated cost), microphone status and failure details;
  - Devices page: device name / local device ID / sync status / listen status, WebDAV connection status / last sync time / last sync result / last sync content, paired device name / online state / device ID, last seen and last address;
  - Others: top-right status pill (Ready / Unsaved / Recognizing ...), hotkey keycaps (`Ctrl` / `Win` ...), plugin permission chips, sound volume percentage.
- Elided text copies what is shown; hover still shows the full text (history rows keep their "复制" copy-full-text button).
- Hover tooltips (elided full text, exact duration seconds, permission codes) still work; buttons, switches, tabs and input fields remain clickable controls (input text was already selectable).

### 3. Regression tests & compatibility

- 4 new automated tests: saved price shown after restart + clicking the Perf tab; entering `0.7`, clicking "保存", reloading from disk shows `0.7` and `¥0.700`; drag-select + `Ctrl+C` across history / performance / devices / general settings; plugin page permission chips and plugin name copyable.
- Config version stays 3, `perf.json` stays v4; existing credentials, saved prices, history, perf stats, P2P/WebDAV settings, persistent-input gestures and plugin config are all preserved.
- ASR protocols/parameters, hotkeys/persistent input, overlay, plugin system and AI Translator 1.0.1 are unchanged; direct dependencies stay at 23.

## Verification

- `cargo test --locked` (main app): **688 passed / 0 failed / 14 ignored**
- `cargo clippy --all-targets --locked -- -D warnings`: clean; `cargo fmt --check`: clean
- Release asset: `BBVoxi-1.10.2.exe`, 11,597,312 bytes, SHA-256 `DC66A60A44F87E6541C21D96C9E5E34190747C2C59FE2059120597F4BE99C520`
- Plugin 1.0.1 package unchanged: `bbvoxi-ai-translator-1.0.1.zip`

## Compatibility & Upgrade

- Quit the old BBVoxi from the tray first, then run `BBVoxi-1.10.2.exe`; the bottom-right version label should show `v1.10.2`.
- Open Performance after upgrading: previously saved hourly prices are shown directly in the inputs; no need to re-enter them.
- All existing settings, history, performance statistics and plugin configuration are preserved.

## Known Limitations

- No hands-on real-device GUI validation yet (selection highlight look, drag feel and hover tooltips need visual confirmation).
- Elided text copies the truncated text shown; hover to read the full content.
- Button/tab/switch labels belong to controls and are not selectable text; input fields support selection as before.

> See `docs/v1.10.2-版本简介.md`, `docs/RELEASE_v1.10.2.md`, `docs/性能统计单价显示与界面文字可选中修复报告-v1.10.2.md` and `docs/版本历史.md` for full details.
