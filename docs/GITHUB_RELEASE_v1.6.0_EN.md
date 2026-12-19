# BBVoxi · GitHub Release Copy v1.6.0 (English, copy & paste)

> How to use: copy the whole block in section 2 (without the outer four backticks) into the GitHub Release body.
> Every number below comes from the actual artifact and the real test run.

**Where**: Repository → Releases → **Draft a new release**
**Tag**: `v1.6.0`
**Release title**: use section 1
**Body**: use section 2
**Asset**: upload `dist\BBVoxi-1.6.0.exe` only (the file name must end with `.exe`; the built-in updater only accepts exe assets)

---

## 1. Release title (English)

```text
BBVoxi 1.6.0 — rounded rainbow recording pill, Aurora fresh theme, longer pause threshold, and Esc to cancel
```

---

## 2. Release body (English · copy the whole block)

````markdown
**A push-to-talk voice input method for Windows: hold the hotkey, speak, release — the text lands at the cursor.**

This release brings four major changes:
**a rounded rainbow-waveform floating recording bar**, **a new "Aurora Fresh" dark/light theme derived from the app logo**, **2000 / 2500 ms long-pause sentence silence presets**, and **press Esc while recording to cancel and roll back live-typed preview text**.
Unit tests: **273 → 286 passing, 0 failing**. `cargo clippy --all-targets` is clean.

## Floating recording bar: rounded rectangle + 9 larger rainbow waveform bars

- **Default position**: bottom-center of the primary monitor work area during recording (72 px above the taskbar), out of the cursor's way.
- **Draggable & remembered**: while unlocked drag the whole bar; the position is saved on release; "Reset position" in the Overlay tab restores the default.
- **Lockable (click-through)**: tray menu "Lock overlay position / Unlock overlay position" or the Overlay settings tab. When locked, the position is fixed and mouse clicks pass straight through to the window below.
- **Three sizes**: Small / Medium / Large (Medium default); corner radius, waveform and font scale together.
- **Rounded-rectangle look**: the window itself is clipped with a Win32 rounded region, so even on drivers without per-pixel alpha there are no square corners. Inside: deep indigo translucent glass + thin bright border + subtle top highlight.
- **Clean content**: per feedback, the leftmost red recording dot and the icons after the timer were removed; only the 9 waveform bars and the timer remain. Cancel with `Esc`; lock/unlock from the tray or settings.
- **Bigger waveform amplitude**: 9 bars using the full logo rainbow (amber → coral → pink → violet → sky → cyan → mint), with higher max height and higher sensitivity so normal speech lifts most of the bar.
- **Clearer text**: the timer uses a monospaced font + fake-bold double draw + dark outline, with a much larger font size; "Recognizing…" is enlarged and bold too.
- **Low memory, never steals focus**: same-process egui viewport that only exists while recording/recognizing (destroyed when idle); RMS volume is computed inside the existing microphone callback and published lock-free via an atomic; no new threads or images. Window style keeps `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`; clicks never activate it and it stays out of the taskbar and Alt+Tab.

## Aurora Fresh palette (based on the logo)

- Three color families extracted from the app logo: indigo-violet microphone (primary), teal sound waves (secondary), coral-pink warm accent.
- **Dark theme**: deep blue-violet canvas `#0E1122` + indigo card `#171B34`; primary `#7C8CFF`, teal `#35E0CC`, coral `#FF8AA8`.
- **Light theme**: lavender-tinted white canvas `#F4F5FD` + pure white cards; primary `#4C55DD`, teal `#0E9E94`, coral `#E65B8A`.
- Low-saturation backgrounds and small bright accents keep it youthful without glare; the selected tab underline is now a three-stop indigo → teal → coral gradient.
- Both themes pass the WCAG contrast tests for body text, muted text, status pills, primary buttons, disabled controls and more.

## New 2000 / 2500 ms pause thresholds

- The "Advanced → Sentence silence" dropdown now includes `2000 ms (long pause)` and `2500 ms (extra-long pause)`; existing choices and the default are unchanged (default remains the official 800 ms).
- Verified against official docs: Qwen 3.1 punctuation prediction is always on and cannot be disabled (`punctuation_prediction_enabled`); `max_sentence_silence` accepts 200–6000 ms. Doubao `end_window_size` accepts 300–5000 ms. Both new presets are within the official safe ranges.
- Helps prevent mid-sentence pauses of 1–2 seconds from being split into two sentences with an extra period (e.g. "你在。干嘛？"). Releasing the hotkey still ends immediately; it does not wait for the full threshold.

## Press Esc while recording to cancel

- Press `Esc` during recording: stop capture, discard the audio and result, leave the clipboard untouched, and show no error.
- Live-typed preview text already injected into the target app is removed with the matching number of backspaces, so no half sentence is left behind. If the user switched windows or injection had failed, only bookkeeping is cleared — nothing is deleted in another app.
- Esc is intercepted only while recording; otherwise it passes through to the foreground app as usual.

## Fixes and hardening

- **Root cause of the white / square overlay background**: eframe/glutin transparency is a process-wide OpenGL config; because the root window did not request an alpha channel, the overlay's transparent clear was rendered opaque. Fixed by enabling transparency on the root viewport, clearing with alpha 0, plus the Win32 rounded window region as a second guarantee.
- **Prevent style loss causing focus steal**: toggling click-through via winit rewrites `GWL_EXSTYLE` and wipes custom bits; overlay style is now managed directly and verified every paint, restoring anything lost on the next frame.
- **No drag jitter**: drag deltas use Win32 global cursor coordinates instead of window-relative coordinates, avoiding feedback oscillation while the window moves.
- **Config sync**: dragged positions are kept in sync with the settings working copy so Save cannot overwrite them; lock/reset actions persist only their own field and never flush unsaved API keys.
- **No overlay flash in test mode**: `test_mode` is set right at session start.

## Compatibility and upgrade

- **Config version stays 3**: upgrading from 1.5.2 or earlier only requires replacing the exe; existing settings, hotkeys and credentials are preserved; overlay fields get their defaults automatically.
- **Already on 1.4.1+**: "Check for updates" can upgrade to 1.6.0; to roll back, restore the old exe.

## Known limitations (stated honestly)

- Overlay dragging is clamped to the primary monitor work area; moving across monitors is not supported yet.
- Per feedback the bar has no icons: cancel with `Esc`, lock/unlock from the tray menu or the Overlay settings tab.
- Rounded corners are clipped by a Win32 window region, so corner edges are not anti-aliased on some older systems.
- Longer pause thresholds mean a sentence takes longer to finalize during continuous speech (partial results still update live; releasing the hotkey ends immediately).
- Qwen punctuation is always on and cannot be disabled; raising the pause threshold mitigates mid-pause splits, but if the model itself predicts punctuation mid-sentence there is no official switch.
- The exe is **not code-signed**, so Windows may show "Unknown publisher" on first run.

## Other

- Single portable file: `BBVoxi-1.6.0.exe`, **8.52 MB**, Windows 10 1809+ / 11 (x86_64), standard user rights.
- Voice providers unchanged from 1.5.2: Qwen / Doubao / Tencent Cloud TokenHub.
- Tests: **286 passing / 0 failing / 8 manual or network tests marked ignore**; clippy clean.

**Verify the download:**

```powershell
Get-FileHash .\BBVoxi-1.6.0.exe -Algorithm SHA256
```

> SHA-256: `8C5B0B8C1D39E269C239679389B03CC301C30DD9CBBED030FCDF190C2972F30F`

Full release notes: `docs/RELEASE_v1.6.0.md`. Overlay and theme implementation details: `docs/悬浮录音条与极光主题实现报告-v1.6.0.md`.

**License:** MIT
````

---

## 3. Pre-release checklist (30 seconds)

| # | Check | Where |
|---|---|---|
| 1 | Tag is **`v1.6.0`** | Releases → Draft a new release |
| 2 | Title matches section 1 | same |
| 3 | SHA-256 in the body matches the real file | `Get-FileHash .\dist\BBVoxi-1.6.0.exe -Algorithm SHA256` |
| 4 | `dist\BBVoxi-1.6.0.exe` is attached (name must end with `.exe`) | same |
| 5 | No exe / target / config.json committed | repository home |
| 6 | README shows v1.6.0 as the latest version | repository home |
| 7 | `git add -A && git commit`, `git tag v1.6.0`, push (you run these) | local terminal |
| 8 | `Cargo.toml` version = `1.6.0`, matching the tag | local `Cargo.toml` |

---

## 4. About / Topics (no change needed)

The repository description and topic tags are project-level and do not change with a release.

---

## 5. One-paragraph version (social / chat)

```text
BBVoxi 1.6.0 is out: a rounded rainbow-waveform floating recording bar, a logo-derived Aurora Fresh dark/light theme, new 2000/2500 ms long-pause thresholds, and Esc to cancel recording while rolling back live preview text.
```
