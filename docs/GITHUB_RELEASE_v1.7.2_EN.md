# GitHub Release copy-paste · v1.7.2 (English)

> How to use: GitHub → Releases → Draft a new release. Tag `v1.7.2`, title the line below, paste the "Release body" section, upload `dist\BBVoxi-1.7.2.exe` (only this exe), then Publish release.

---

## Title

BBVoxi 1.7.2 — Recording overlay truly scales in small / medium / large (1× / 2× / 3×), overlay settings apply instantly, and a full code review pass

---

## Release body

**BBVoxi 1.7.2** is a polish and reliability release. The recording overlay's small / medium / large presets used to differ by only a few pixels and looked identical; they now scale uniformly by **1× / 2× / 3×**, with the pill size, corner radius, waveform dots, spacing, timer font, outline and glass corner radius all growing together and staying crisp. Overlay visibility, size and lock switches now take effect the moment you click them, and this release includes a full code review pass.

### Overlay: three clearly different sizes

| Preset | Scale | Width × height | Corner radius | Dot diameter | Dot spacing | Timer font |
|---|---|---|---|---|---|---|
| Small | 1× | 182 × 40 | 20 | 4.1 | 6 | 16 |
| Medium | 2× | 364 × 80 | 40 | 8.2 | 12 | 32 |
| Large | 3× | 546 × 120 | 60 | 12.3 | 18 | 48 |

- Corner radius, dots, spacing, timer digits, outline widths, gradient and shadows are all derived from one scale factor, so nothing looks stretched or out of proportion.
- Everything is still drawn as vectors at runtime; digits are re-laid-out at the new font size instead of stretching a bitmap, so it stays sharp.
- The glass backdrop's corner radius updates together with the preset.
- Default is still Medium; the old medium was 185×41, the new medium is 364×80. Pick Small if it feels too big.

### Overlay settings apply instantly

- The "recording overlay" switch, the "lock overlay position" switch and the size presets now save and take effect immediately — no extra Save click needed.
- If saving fails, the switch / preset rolls back to its previous value.
- Dragged position is saved before syncing to the settings window; a failed save restores the old position.
- "Restore default position" moves the live overlay back to bottom-center right away.
- On multi-monitor setups, the overlay is clamped to the work area of the monitor it is on instead of always the primary monitor.

### Full code review fixes

- **Tencent**: a response missing an integer `code` is no longer treated as success; it reports an error and never marks the handshake ready.
- **Doubao**: an abnormal close frame after `session.closed` no longer hides the close code and reason.
- **Qwen**: a failed context-update frame is put back in the queue and retried; it is only marked sent after success.
- **Cancel / failure teardown**: stale queued commands are cleared before switching back to idle, so a new Start pressed right after seeing idle is no longer dropped. Cancellation is re-checked right before delivering the final text.
- **Tray tooltip**: errors now take priority over stale notices.
- **Live typing**: `\r\n` vs `\n` no longer causes one extra backspace; after an injection failure, cancelling still erases what was actually typed.
- **Multichannel microphones**: the overlay level meter updates at the intended rate; microphone errors flush the tail frame.
- **Hotkey**: an already replayed Win key is no longer treated as still held, avoiding a false Ctrl+Win trigger.
- **Cleanup**: removed the write-only `finished` field in Doubao, merged duplicated PCM frame builders, removed duplicate repaint calls; still 20 direct dependencies, no additions.

### Upgrade and compatibility

- Download `BBVoxi-1.7.2.exe`, exit any running BBVoxi, and replace the old exe or just run the new file.
- Config, history and stats under `%APPDATA%\BBVoxi` are preserved. Config version remains 3; no manual migration.
- Auto-update: upload **`BBVoxi-1.7.2.exe`** as the only `.exe` asset with tag `v1.7.2`; older versions pick it up via "Check for updates".

### Verification

- Full automated test suite: **405 passed, 0 failed, 8 ignored**.
- `cargo clippy --all-targets -- -D warnings`: zero warnings.
- Asset: `BBVoxi-1.7.2.exe`, **9,294,848 bytes**, SHA-256 `bf1f958f416c23f636ebcb31d9f2945f3d7ada47744c3ac5f425ec6cd5cf6bae`.
- Per the maintainer's rule, no GUI window was opened for manual testing; scaling and sharpness are backed by the vector drawing design and automated tests. Large 546×120 takes noticeable screen space by design.

**Full notes:** [RELEASE_v1.7.2.md](docs/RELEASE_v1.7.2.md) ｜ [Chinese version introduction](docs/v1.7.2-版本简介.md) ｜ [Implementation report (Chinese)](docs/全量审查与悬浮条等比缩放实现报告-v1.7.2.md)
