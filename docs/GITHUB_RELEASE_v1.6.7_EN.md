# GitHub Release copy-paste · v1.6.7 (English)

## Release title

```
BBVoxi 1.6.7 — Vertical voice bars, restored light glass look, and full-project audit
```

## Release body

```markdown
**BBVoxi 1.6.7** fixes the floating recording capsule animation and look, and folds in a full-project code audit with fixes and cleanup.

## Highlights

### 1. Voice dots now grow up and down into a center-weighted bar wave
- At silence: 13 small 4.1px round dots fixed on a horizontal center line, with no fake idle animation.
- While speaking: each dot stretches symmetrically **up and down** from its center into a round-capped vertical bar, driven by real microphone volume; it smoothly shrinks back to a dot when speech stops.
- Fixed bell-shaped weights (small at both ends, biggest in the center): `0.32, 0.50, 0.66, 0.80, 0.91, 0.98, 1.00, ... 0.32`.
- Max heights at full volume: about 24 / 25 / 26px in the center for small / medium / large capsules; about 10.5–11px at the ends. Width stays 4.1px (under the 6px pitch), so bars never overlap, never leave the capsule, and never touch the timer.
- Fast attack (~35ms) / slower release (~170ms) exponential smoothing, 60fps repaint while recording. Connecting / recognizing / fading states stay as quiet dots.

### 2. Restored the original light, translucent glass capsule
- Reverted the previous "sharpness" tweaks that made the capsule look like a milky white layer and washed out the pastel colors:
  - glass tint opacity back from 86% to **82%**, blur strength from 1.5 back to **5.0**;
  - restored the original four-layer iridescent rim glow, dot glow (0.55px / alpha 58), and two-pass soft timer shadow.
- Color values for dots and timer are unchanged; restoring the glass and shadows brings back the bright, clear look.

### 3. Audit fixes
- **Updater**: atomic old-exe backup (temp copy then rename); update aborts if backup fails; semver pre-release ordering (`rc.2 > rc.1`, `rc.10 > rc.2`); tray exit is blocked while downloading/installing/restarting an update.
- **Data safety**: corrupt/unreadable `stats.json` / `history.json` are backed up to `.json.bad` (never overwriting earlier backups) before any new write; if backup fails, persistence is disabled; history write failures are surfaced; text from failed sessions that still produced output is saved to history.
- **Security**: Qwen endpoint now only accepts encrypted `wss://`; plaintext `ws://` is rejected so the API key is never sent in clear text.
- **Keyboard hook**: queued `Win+key` replay now handles early physical key-ups in FIFO order (no stuck modifier keys); auto-repeat of the replayed main key is swallowed; `Esc` cancel remains.
- **Tag input**: cancelling IME composition keeps already committed text (only preedit is dropped); pasting a comma-separated list onto pending text joins the first item with the prefix correctly.
- **UI/cleanup**: contrast fix for "test recognition" status text; removed unused fields, duplicated logic, dead code allowance, duplicate `.gitignore` rule, and two unreferenced old v1.0 screenshots.

### 4. Dependencies and verification
- All 19 direct dependencies are used; none added or removed. No byte-identical duplicate files in the repository.
- Tests: **386 passed / 0 failed / 9 ignored**; hidden-window glass backdrop test passed separately; `cargo clippy --all-targets -- -D warnings` clean.
- Release asset: `BBVoxi-1.6.7.exe`, 9,220,096 bytes, SHA-256 `f9543152fe06e08a5e563bdc6be8702003733a38e41909af0e9df67f445f8334`.

## Upgrade
- From 1.4.1+: click "检查更新" (Check for updates) in settings.
- Or download `BBVoxi-1.6.7.exe` and replace the old exe; config under `%APPDATA%\BBVoxi` is preserved.

## Known limitations
Rare hotkey state races, Esc auto-repeat leakage after cancel, clipboard/partial-injection concurrency edges, dropping newest uplink frames on slow networks, non-cancellable Tencent synchronous multi-chunk recognition, a Doubao same-frame final+tail edge case, legacy autostart misdetection within 5 minutes of boot, and deferred drag finalization remain documented follow-ups. No manual GUI/microphone acceptance was performed; actual appearance/feel should be verified on the real desktop.

**Full notes:** [RELEASE_v1.6.7.md](docs/RELEASE_v1.6.7.md) ｜ [Implementation report (Chinese)](docs/悬浮条音符柱与全量审查优化实现报告-v1.6.7.md)
```
