# BBVoxi v1.10.1 Release Notes

BBVoxi is a Windows push-to-talk voice input method: hold the hotkey, speak, release — the recognized text is typed into the active window.

## Highlights

### 1. Persistent input (Toggle) mode

- The existing `Ctrl + Win` hold-to-talk behavior is unchanged. A separate persistent-input gesture set is added (normal voice only: raw recognition text, never calls plugins):
  - **Start**: by default **double-tap Ctrl** (Ctrl / Alt / Shift, left and right both accepted; the first tap passes through, the second tap is swallowed and recording starts immediately so apps do not see a double-tap Ctrl). You can also record a **combo key** (Win allowed, e.g. `Win + Alt`, `Ctrl + Shift + Space`, `F9`): press once to start, release does not stop, press again to stop.
  - **Stop**: if the start gesture is a double-tap, **tap the same modifier once** to stop; if it is a combo, press the same combo again to stop; you can also record a separate **stop gesture**; pressing and releasing `Ctrl + Win` during persistent recording also stops it; `Esc` still cancels and discards the result.
  - **10-minute automatic stop**: persistent recording ends automatically after 10 minutes with a notice (Tencent Hy-ASR's own 290-second safety limit still applies), preventing forgotten recordings and billing.

### 2. Recordable start / stop gestures — stop gesture now supports single-key tap

- Location: **System Settings → Hotkeys & Devices → Persistent Input** (master toggle ON by default, can be turned off).
- **Start gesture**: press a combo (Win allowed) or double-tap Ctrl / Alt / Shift → shows detected gesture → Confirm to apply immediately; single-tap is **not** allowed for the start gesture (would steal `Ctrl+C` etc.); double-tapping Win alone is not supported.
- **Stop gesture**: follows the start gesture by default; click "Re-record" to record a separate one:
  - **Single-tap a modifier** (Ctrl / Alt / Shift / Win): press and release is recognized **immediately** as "Tap Ctrl / Tap Win" etc. (fixes the issue where single-key stop could not be recorded);
  - or double-tap a modifier / combo (e.g. `Win + Shift`, `F9`);
  - when customized, a "Restore follow start" button appears.
- **Double-tap speed**: Fast 0.3 s / Standard 0.45 s (default) / Slow 0.6 s (max gap between taps); each press must be ≤0.3 s; pressing any other key in between cancels the gesture.
- Validation on save: conflicts with normal/plugin voice hotkeys, Windows-reserved combos (`Win+L`, `Ctrl+Alt+Delete`, ...), single-tap start gesture, stop equal to start are rejected with clear messages; candidates do not take effect until confirmed.

### 3. Safety boundaries for single-tap stop

- During persistent recording only a **clean short tap** (≤0.3 s, no other key in between) stops it; `Ctrl+C`, `Ctrl+V`, `Win+E`, long-pressed Ctrl / Win never stop it accidentally.
- **Tap Win**: intercepted only during persistent recording — pressing Win stops and is swallowed without opening the Start menu; when not recording, Win still opens the Start menu as usual; `Win+E` and other system combos still work during recording.
- Combo gestures containing Win (e.g. `Win + Alt`) reuse the existing Win takeover: keys are swallowed on release without replay and without opening the Start menu; tapping Win alone still opens the Start menu.
- After a session ends via tray stop / Esc cancel / 10-minute timeout / network failure, the hook automatically reconciles the persistent state so the next key press is never stuck.

### 4. Settings UI & compatibility

- System Settings → Hotkeys & Devices card adds a "Persistent Input" section: master toggle, Start / Stop gestures in two columns (current gesture + Re-record / Restore follow), double-tap speed three-way segmented control, recording hints, candidate confirmation and error messages.
- Config version stays 3; old configs are compatible. `Config` only adds `persistent` (`enabled=true`, `start="double:ctrl"`, `stop=null`, `double_tap_speed="normal"`); existing credentials, history, perf stats, P2P and WebDAV settings are preserved.
- ASR protocols/parameters (Qwen / Doubao / Hunyuan Tencent Cloud), plugin system, AI Translator 1.0.1, and `perf.json` v4 are unchanged; direct dependencies stay at 23.

## Verification

- `cargo test --locked` (main app): **684 passed / 0 failed / 14 ignored**
- `cargo clippy --all-targets --locked -- -D warnings`: clean; `cargo fmt`: clean
- Release asset: `BBVoxi-1.10.1.exe`, 11,596,288 bytes, SHA-256 `61FB4A9D4F646A389B8BAD15814AA8688777B8279E142833413C72D11071DA34`
- Plugin 1.0.1 package unchanged: `bbvoxi-ai-translator-1.0.1.zip` (neither main app plugin integration nor the plugin changed in this release)

## Compatibility & Upgrade

- Quit the old BBVoxi from the tray first, then run `BBVoxi-1.10.1.exe`; the bottom-right version label should show `v1.10.1`.
- Persistent input is enabled by default after upgrading: double-tap Ctrl to start, tap Ctrl once to stop; `Ctrl + Win` hold-to-talk and `Win + Alt` plugin voice are unchanged.
- If it conflicts with JetBrains-style double-tap Ctrl or an input method, turn off the master toggle in System Settings → Hotkeys & Devices → Persistent Input.
- `Win + Alt` is the default plugin voice hotkey; to use it as a persistent-input combo, first disable or change the plugin voice hotkey.

## Known Limitations

- No hands-on real-device keyboard validation yet (double-tap/tap feel, three double-tap speeds, JetBrains double-tap Ctrl conflicts, Alt single-tap menu bar activation, 5× Shift sticky keys, single-tap Win Start menu behavior).
- Double-tapping Win alone is not supported; `Win+Shift`-style Win+modifier combos may open the Start menu when not recording due to the existing Win takeover logic; hooks may not intercept elevated (administrator) windows.
- `Esc` during persistent recording still cancels and discards the result.

> See `docs/v1.10.1-版本简介.md`, `docs/RELEASE_v1.10.1.md`, `docs/持久输入与单击暂停实现报告-v1.10.1.md` and `docs/版本历史.md` for full details.
