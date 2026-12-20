# BBVoxi 1.6.6 GitHub Release Copy (English)

> How to use: copy the whole block in section 2 (without the outer four backticks) into the GitHub Release body.
> Every number comes from the actual local artifact and test run.

**Where**: Repository → Releases → **Draft a new release**
**Tag**: `v1.6.6`
**Release title**: use section 1
**Body**: use section 2
**Asset**: upload only `dist\BBVoxi-1.6.6.exe` (the file name must end with `.exe`; the built-in updater only accepts exe assets)

---

## 1. Release title

```text
BBVoxi 1.6.6 — light icy-cyan translucent frosted-glass pill, brighter pastel dots bouncing to your real voice, and a full audit of fixes
```

---

## 2. Release body

````markdown
**A push-to-talk voice input method for Windows: hold the hotkey, speak, release — the text lands at the cursor.**

1.6.6 is a floating-bar visual and motion update: a **light icy-cyan translucent frosted-glass capsule** inspired by the provided reference, 13 brighter pastel dots that visibly bounce with real microphone volume, and a rounded five-tone pastel timer. It also includes a full audit and fixes across typing, config, audio, ASR and updates.

Tests: **354 → 363 passing, 0 failing, 9 ignored** (the hidden-window frosted-glass integration test was run separately and passed); `cargo clippy --all-targets -- -D warnings` is clean.

## Floating bar: light translucent frosted glass

- **No more dark teal block**: the base is now milky icy white-cyan `#D0DAEB` at 82% opacity over Haze-backed Windows system blur (extra frosting strength 5, down from 12); about 18% of the real desktop color still bleeds through.
- **Soft icy blue-violet gradient**: white sheen top-left, pale lavender top-right, icy cyan bottom-left, blue-violet bottom-right — all at low alpha over the blur.
- **Four-layer iridescent rim**: outer and mid soft glow, crisp rainbow main line, and a thin inner white glint; colors run cyan → ice blue → lavender → pink-violet → cream → mint → cyan around the capsule, with a white crystal highlight at the top-left.
- **Full capsule round ends**: system blur is clipped with a rounded geometric clip, so there are no square corners. The backdrop window is always click-through and does not change dragging, locking or typing.
- **Top white line removed**: the foreground now paints the full top row together with the rim, covering the transparent seam; true DWM per-pixel transparency now actually works (workaround for eframe/glutin clearing the foreground transparency flag on Windows glow).
- **Fade unchanged**: Esc still fades out in 0.18s, fading only the dots/timer, not the glass.

## Dot wave: it really moves now

- Root cause: the previous test build changed the whole row's diameter by only ~10% (less than 1px), which pixel snapping made invisible. The mapping is now driven by real volume.
- **Bounces with your voice**: all 13 dots stay circular, while recording makes them move vertically with real mic volume. At maximum speech the center dot reaches about ±5.8px (peak-to-peak ~10px); normal speech gives about a 3–7px swing; silence settles to zero.
- **Bigger and faster**: diameter ranges from ~3.5px in silence to ~5.3px at peak; two traveling waves (~2.1Hz + 3.3Hz) overlap with phase offsets between neighbors; the recording view repaints at ~60fps with faster smoothing.
- It never pushes the timer to the right; connecting/recognizing/fading still use gentle breathing. A boundary NaN on the last dot was also fixed.
- **Brighter colors**: the 13 dots keep the reference rainbow order but are brighter and more vivid; the five timer tones are lifted to bright pink → bright cream → bright mint colon → bright sky → bright violet, rendered with a rounded bold tabular font (a subset of M PLUS Rounded 1c ExtraBold, SIL OFL 1.1), custom two-dot colon, and a sub-1px soft indigo shadow.

## Fixes from the full audit

- **Stale audio level after stop**: tail frames are still flushed to ASR but no longer publish level; a release/acquire double check closes the race between stopping and a callback.
- **IME composition safety**: raw pinyin preedit can no longer be saved/exported as dictionary or sensitive-word tags; switching tabs, disabling or blurring an input discards the uncommitted preedit instead of leaving saving permanently blocked.
- **Overlay position persistence**: a failed disk write keeps the “unsaved” state instead of pretending the dragged position was saved.
- **Theme rollback on discard**: choosing “Don’t save” after a failed immediate theme write restores the saved theme visually as well.
- **Config protection**: if the config cannot be read and a backup copy also fails, the app refuses to start rather than overwriting the original file (and API keys) with defaults.
- **No dropped ASR frames**: when the bounded downstream queue is full the reader awaits backpressure instead of silently dropping final/error/close-related messages.
- **Tencent Cloud timeout**: the synchronous request global timeout is increased from 30s to 90s (connect timeout remains 10s).
- **Tail drain failures are reported**: exhausted budget, send errors or timeouts on leftover audio now set a failure, keeping the clipboard fallback and an honest message.
- **Safer update rollback/restart**: the old-version backup is no longer deleted too early; the new instance cleans it only after its first normal event-loop tick. If recording starts again while restart is being confirmed, the old process stays alive and warns instead of killing the session.

## Compatibility and upgrade

- **Config version stays 3**: overwrite the exe from 1.6.5 or earlier; all settings, hotkeys, credentials, dictionaries, theme, floating-bar and sound preferences are kept.
- **1.4.1 and later**: the built-in updater can update to 1.6.6; open Settings → Check for updates.
- If the bar looks unchanged after upgrading, fully exit the old app from the tray and run `BBVoxi-1.6.6.exe`. The log should contain the line confirming foreground DWM transparency was enabled.

## Known limitations (stated honestly)

- No automated real-desktop visual or microphone acceptance was performed; final appearance and motion should be judged on your machine. The glass tint varies with the desktop behind it; on pure white backgrounds the light glass and pale pastel text have lower contrast.
- The timer uses a close open-source rounded font subset, not the reference image’s original font; it contains digits and the colon only.
- System blur depends on Windows 10 `HostBackdropBrush` and an undocumented accent/composition path; if unavailable, the foreground falls back to a light icy-cyan rounded translucent fill and logs the reason.
- Existing platform limits remain: remembered floating-bar position is interpreted against the primary monitor and current DPI only; emoji/surrogate backspace behavior differs across target apps; corrupted history/stats files still start empty; an extremely early update failure keeps the backup for manual restore without an automatic rollback handshake.
- Config backups contain plaintext API keys; do not share them. The exe is unsigned, so Windows may show an unknown-publisher prompt. Tencent TokenHub is synchronous (recognition after release, no live streaming).

## Download and verification

- Single portable exe: `BBVoxi-1.6.6.exe`
- Size: 9,204,224 bytes (about 8.78 MB)
- Requirements: Windows 10 1809+ / Windows 11, x86_64, standard user
- SHA-256:
  `78043C256E8B9D104521AC3D20F5BEEA1C6B9A2042DB6E7273348CEC2471CF1D`

```powershell
Get-FileHash .\BBVoxi-1.6.6.exe -Algorithm SHA256
```

Full release notes: `docs/RELEASE_v1.6.6.md`; developer implementation and audit report: `docs/悬浮条浅色毛玻璃与全量审查实现报告-v1.6.6.md`; short introduction: `docs/v1.6.6-版本简介.md`.

**License:** MIT (bundled font subset: SIL OFL 1.1, full text in `assets/fonts/OFL.txt`).
````

---

## 3. One-line summary

```text
BBVoxi 1.6.6: a light icy-cyan frosted-glass pill with four-layer iridescent rim, 13 brighter pastel dots that really bounce with your voice at ~60fps, rounded pastel timer, plus a full audit of fixes for input, config, audio and updates.
```
