# GitHub Release copy-paste · v1.7.1 (English)

## Release title

```
BBVoxi 1.7.1 — New Doubao realtime API with delay modes, streamlined settings, overlay flash fix and maintenance fixes
```

## Release body

```markdown
**BBVoxi 1.7.1** upgrades Doubao to the officially recommended realtime speech API with selectable low / medium / high delay, streamlines the settings window from four tabs to three, removes the duplicate clipboard auto-paste fallback, fixes an occasional white/translucent flash around the recording overlay, and includes another round of audit fixes.

## Highlights

### 1. Doubao: new realtime API + delay mode
- Moved from the legacy binary protocol to the official realtime transcription API using JSON events: `wss://openspeech.bytedance.com/api/v3/speech-to-text/realtime`, model `seed-asr-realtime-2.0`, authenticated with `X-Api-Key` only.
- Doubao now only needs an API Key on the Voice Service page (the legacy Resource ID field is gone and is no longer sent).
- New **Delay mode** dropdown in Doubao's provider section on the Recognition Options page, default **high**:
  - `low`: lowest latency, relatively lower accuracy;
  - `medium`: balanced latency and accuracy;
  - `high`: prioritizes accuracy with relatively higher latency (default).
- The new API auto-detects Chinese (including dialects) and English, so the manual language selector was removed. Other Doubao options (punctuation, ITN, smoothing, traditional output, first-word acceleration, sensitive words, hotwords, silence segmentation) were migrated to the new official fields.
- Fixed missing/out-of-order text when consecutive sentences overlap; recoverable `error` events no longer end the session; the client waits for `session.closed` before finishing normally.

### 2. Settings streamlined: 4 tabs → 3
- Tabs are now **Voice Service / Recognition Options / General**.
- The **General** page starts with all former Overlay settings (show toggle, size presets, lock position, reset position), followed by hotkey, microphone, sounds, autostart and theme.
- The **Recognition Options** page keeps shared switches on top and shows only the selected provider's exclusive settings below:
  - Doubao: delay mode, numeric normalisation, silence segmentation, traditional Chinese output, first-word acceleration, sensitive words;
  - Qwen: silence segmentation, pickup mode, keep dialect, sensitive words, context prompt (with last-N count);
  - Tencent Hy-ASR: an explanatory note only (the model handles these automatically).

### 3. Clipboard: keep only "Always keep a copy of the result on the clipboard"
- Removed the "clipboard paste fallback" switch and the code that automatically simulated Ctrl+V after Unicode typing failed.
- On typing failure, the full recognized result is still placed on the clipboard; paste manually with Ctrl+V. "Always keep a copy" remains enabled by default.

### 4. Overlay startup flash fixed
- The occasional brief white/translucent rectangle at recording start happened because the overlay's native window was shown before its rounded region and DWM per-pixel transparency were applied.
- The overlay window is now created hidden, styled while hidden (rounded region, DWM transparency, no-activate/tool-window/click-through styles using the actual monitor DPI × UI zoom), and only then shown. Styles overwritten by the window framework when showing are restored immediately on the following frame.

### 5. Qwen, Tencent and other fixes
- Qwen 3.1 streaming now supports context prompt and `continue-task` updates (confirmed in official docs); legacy 3.0/custom models gray out unsupported options with explanations instead of fake switches.
- Tencent request adds `needvad=1`; the engine row displays `Hy-ASR (Hunyuan Hy ASR 3.0)`; legacy custom engines are displayed truthfully when actually sent.
- Fixes include: per-field secret reveal state, blocking import when there are unsaved edits, "Save and restart" directly in the update dialog, selecting the update asset matching the release version, reporting "newer backup version" before parsing future configs, IME/cursor-safe word-list paste, keeping buffered audio on slow connections, false hotkey triggers after Win combinations/lock screen, Esc during connection close, more microphone sample formats, and removal of the unused direct `flate2` dependency and obsolete protocol code.

## Upgrade
- Download `BBVoxi-1.7.1.exe`, exit any running BBVoxi, and replace the old exe; config/history/stats under `%APPDATA%\BBVoxi` are preserved. Config version remains 3.
- Auto-update: upload **`BBVoxi-1.7.1.exe`** as the only `.exe` asset and publish with tag `v1.7.1`; then click "Check for updates" in older versions.
- Legacy fields `high_accuracy`, `language` and `clipboard_fallback` are ignored. Doubao delay defaults to `high`; choose `low` on the Recognition Options page if you prefer faster output.
- Your Doubao account must have the new realtime speech recognition 2.0 service enabled.

## Verification
- Tests: **399 passed / 0 failed / 8 ignored**; `cargo clippy --all-targets -- -D warnings` clean; `cargo fmt --check` clean; release build succeeded.
- Asset: `BBVoxi-1.7.1.exe`, **9,287,680 bytes**, SHA-256 `9b19a0f394dbb78ad772491105825052b8c23f0e78f823d5229ca6bbf859994e`.

## Known limitations
- No live API tests with maintainer credentials and no manual GUI/microphone acceptance were performed; real Doubao recognition and the overlay flash fix should be confirmed on the real desktop. If a white layer still appears, the next step is to remove the separate glass backdrop window and use a self-drawn tint (losing true background blur).
- Manual language choices for Japanese/Korean/French/German/Russian/Spanish are no longer offered for Doubao; use Qwen for those languages.
- Existing limits remain: Tencent Hy-ASR max 5 minutes (client finishes at 290 seconds), overlay clamping based on the primary work area on multi-monitor setups, legacy autostart entries without arguments judged by uptime, UIPI blocking elevated target windows, unsigned executable.

**Full notes:** [RELEASE_v1.7.1.md](docs/RELEASE_v1.7.1.md) ｜ [Chinese version introduction](docs/v1.7.1-版本简介.md) ｜ [Implementation report (Chinese)](docs/豆包实时接口升级与界面设置整理实现报告-v1.7.1.md)
```
