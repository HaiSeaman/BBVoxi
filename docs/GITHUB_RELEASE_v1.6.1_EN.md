# BBVoxi · GitHub Release Copy v1.6.1 (English, copy & paste)

> How to use: copy the whole block in section 2 (without the outer four backticks) into the GitHub Release body.
> Every number below comes from the actual artifact and the real test run.

**Where**: Repository → Releases → **Draft a new release**
**Tag**: `v1.6.1`
**Release title**: use section 1
**Body**: use section 2
**Asset**: upload `dist\BBVoxi-1.6.1.exe` only (the file name must end with `.exe`; the built-in updater only accepts exe assets)

---

## 1. Release title (English)

```text
BBVoxi 1.6.1 — redesigned recording pill (symmetric padding + rainbow timer), crisp start "dong" / done "ding" chimes, sound toggle and 0–200% volume
```

---

## 2. Release body (English · copy the whole block)

````markdown
**A push-to-talk voice input method for Windows: hold the hotkey, speak, release — the text lands at the cursor.**

This release redesigns the **floating recording pill** (symmetric left/right and top/bottom padding, rainbow timer digits), adds crisp **chimes** (low "dong" when recording starts, high "ding" when text is ready) with a **sound toggle and a 0–200% volume slider** in the General tab, and includes a full code review with 33 fixes.
Unit tests: **286 → 302 passing, 0 failing**. `cargo clippy --all-targets` is clean.

## Recording pill redesign: symmetric padding + rainbow timer

- **Truly symmetric padding**: the width used to be hard-coded, so the waveform group was merely centered in the leftover space and the left gap was visibly wider than the right. The width is now computed from "left padding + 9 bars + gap + 5-digit timer + right padding" with the whole group centered, so both side paddings are always equal; vertical centering uses the measured ink center of the actual fonts.
- **Rainbow timer digits**: a 9-stop palette taken from the app logo (amber → orange-coral → coral → pink → violet → indigo → sky → cyan → mint). The animated bars run left-to-right from amber to mint; the timer uses the same rainbow **in the opposite direction** (left mint → right amber), so the whole pill is warm at both ends and cool in the middle.
- **Cleaner text**: the old dark outline was removed (it produced a dark halo around digits); text is now uniformly `#F5F3FF`, with double-draw bold kept for the monospaced digits.
- **Three size presets rebalanced**:

  | Item | Small | Medium (default) | Large |
  |---|---|---|---|
  | Height | 44 | 54 | 66 |
  | Side padding | 14 | 18 | 22 |
  | Bar width / gap / max height | 4 / 3 / 26 | 5 / 4 / 34 | 6 / 5 / 44 |
  | Gap between bars and timer | 10 | 13 | 16 |
  | Font size | 16 | 20 | 25 |
  | Corner radius | 15 | 18 | 22 |

- **"Recognizing…" dots**: coral / mint / coral; at silence the bars collapse into dots.
- **Dragging no longer saves unrelated edits**: moving the pill saves only its new position and never flushes unsaved settings from the settings window.

## Crisp chimes: start "dong", done "ding"

- **Start "dong"**: when the hotkey starts recording, a low G5 (784 Hz, ~0.30 s).
- **Done "ding"**: after releasing the hotkey and text is recognized, a high G6 (1568 Hz, ~0.26 s), one octave above.
- **No audio files**: synthesized at runtime with sine waves (fundamental + two partials, 2 ms attack, exponential decay, 5 ms fade-out) and played asynchronously through the Windows audio API, never blocking recording or recognition.
- **When it stays silent**: "Test recognition" in settings, empty results, cancelled sessions and failures.
- **Tip**: with external speakers the "dong" may be picked up by the microphone at the start of the recording (common to this class of tools); headphones are recommended.

## General tab: sound toggle + 0–200% volume slider

- **Sound toggle**: on by default; turning it off silences both the start and done chimes.
- **Volume slider**: **0%–200%**, default 100%; 0% is mute; the current percentage is shown next to the slider and can also be typed directly; the slider is disabled while the toggle is off.
- **Honest volume without clipping**: 100% maps to a 0.5 peak (about 1.6 dB quieter than the previous preview build), 200% maps to full scale 1.0 without clipping; WAVs are cached in 5% steps (inaudible difference).
- **Press Save to apply**, like other settings; the config stays backward compatible.

## Full review and fixes (33 items)

- **Speech recognition**: Doubao last packet with both definite text and a pending tail no longer loses the tail; multiple pending utterances in one frame are joined instead of keeping only the last one; no redundant finish request after the server has already finished (saved a wasted 5 s wait); out-of-range Qwen silence values are clamped before sending; Tencent endpoint must be https, malformed responses are reported, and a single session is capped at 30 minutes; endpoints are trimmed of surrounding whitespace.
- **Input and hotkeys**: microphone error callbacks no longer write logs directly (avoiding audio-thread stalls); hotkeys containing Win can now be recorded (Win presses/releases are swallowed in pairs while capturing); the hook's modifier state is reset before capturing; capture ends automatically when a dialog opens or the tab changes; partial SendInput batches with an odd event count no longer cause duplicate paste fallback; clipboard writes restore the previous text if setting new data fails; failure messages now mention that a half sentence may remain in the target window.
- **Config and updates**: atomic config writes (create + write_all + sync_all + rename) prevent half-written files; when config parsing fails, the three API keys are salvaged; the updater backs up the old exe as `BBVoxi.bak.exe`, restores it on failure, and cleans it up after a successful start; tray "Quit" is blocked with a hint while recording/recognizing.
- **UI and session**: theme changes and overlay lock state sync to the shared config; when our own window is in the foreground, results go to the clipboard instead of typing into the settings window; Esc during the tail/cancel phase is handled; leftover commands no longer spawn a ghost session.
- **Build**: `build.rs` selects the newest rc.exe by numeric version segments; clippy is clean.

## Compatibility and upgrade

- **Config version stays 3**: upgrading from 1.6.0 or earlier only requires replacing the exe; existing settings, hotkeys and credentials are preserved; the two sound fields get defaults (on, 100%).
- **Already on 1.4.1+**: "Check for updates" can upgrade to 1.6.1; to roll back, restore the old exe.

## Known limitations (stated honestly)

- The start chime may be captured by the microphone when using speakers; headphones are recommended. Test recognition is silent.
- Volume is played in 5% steps (inaudible difference); the slider still displays and accepts 1% steps.
- Per previous feedback the pill shows no icons: press `Esc` to cancel, lock/unlock from the tray or the Overlay settings tab.
- Overlay dragging is clamped to the primary monitor work area.
- The exe is not code-signed; Windows may show an "unknown publisher" prompt on first launch.

## Other

- Single-file portable exe: `BBVoxi-1.6.1.exe`, **8.59 MB**, Windows 10 1809+ / 11 (x86_64), standard user privileges
- All three speech providers are unchanged from 1.6.0: Qwen / Doubao / Tencent Cloud TokenHub
- Tests: **302 passing / 0 failing / 8 manual or online cases marked ignore**; clippy clean

**Verify the download:**

```powershell
Get-FileHash .\BBVoxi-1.6.1.exe -Algorithm SHA256
```

> SHA-256: `C1F76CF87DBF086870690851175B6AB70E43FADA9E6E14041BC13BD096E85F28`

Full details in `docs/RELEASE_v1.6.1.md`; implementation notes for the pill redesign and chimes in `docs/悬浮条重做与提示音实现报告-v1.6.1.md`.

**License:** MIT
````

---

## 3. v1.6.1 pre-release 30-second checklist

| # | Check | Where |
|---|---|---|
| 1 | Release tag is **`v1.6.1`** | Releases → Draft a new release |
| 2 | Release title matches section 1 | Same |
| 3 | SHA-256 in the body matches `dist\BBVoxi-1.6.1.exe` | `Get-FileHash .\dist\BBVoxi-1.6.1.exe -Algorithm SHA256` |
| 4 | Uploaded `dist\BBVoxi-1.6.1.exe` — **file name must end with `.exe`** | Same |
| 5 | Repository tree contains no exe / target / config.json (`.gitignore` covers them) | Repository home |
| 6 | README top "latest version" shows v1.6.1 | Repository home |
| 7 | Code, docs and tag `v1.6.1` pushed to GitHub (done for the maintainer) | Repo home / Tags |
| 8 | `Cargo.toml` `version` = `1.6.1` (matches the tag, otherwise the updater cannot see the new version) | Local `Cargo.toml` |

---

## 4. One-line summary (chat / social)

```text
BBVoxi 1.6.1: redesigned recording pill (symmetric padding + rainbow timer), start "dong" / done "ding" chimes, a sound toggle and 0–200% volume slider in General, plus 33 fixes from a full review.
```
