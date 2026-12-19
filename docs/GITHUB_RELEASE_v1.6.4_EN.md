
> How to use: copy the whole block in section 2 (without the outer four backticks) into the GitHub Release body.
> Every number below comes from the actual artifact and the real test run.

**Where**: Repository → Releases → **Draft a new release**
**Tag**: `v1.6.4`
**Release title**: use section 1
**Body**: use section 2
**Asset**: upload `dist\BBVoxi-1.6.4.exe` only (the file name must end with `.exe`; the built-in updater only accepts exe assets)

---

## 1. Release title (English)

```text
BBVoxi 1.6.4 — compact pastel HUD, responsive main window & aligned forms, rainbow save/toggle/slider, sharper high-DPI rendering
```

---

## 2. Release body (English · copy the whole block)

````markdown
**A push-to-talk voice input method for Windows: hold the hotkey, speak, release — the text lands at the cursor.**

This release rebuilds the floating recording bar as a compact pastel HUD without the microphone icon, fixes main-window resize overflow and clipped footer buttons, aligns form controls to one right-edge grid, turns the Save button / enabled switches / chime slider into the Logo rainbow gradient, and improves high-DPI sharpness plus a quick Esc-cancel fade.
Unit tests: **339 → 349 passing, 0 failing**. `cargo clippy --all-targets` is clean.

## Floating bar: compact pastel HUD

- **Waveform + timer only**: the left circular microphone button and double ring are removed; the HUD is now a compact capsule.
- **Three presets within the specified range**: Small `182×40`, Medium `185×41`, Large `188×42`, fully rounded (radius = height / 2), dark navy background with a thin pastel rainbow border and soft outer glow.
- **Fixed regions, no jitter**: left padding 18 → fixed waveform container 80/82/84 → gap 14 → fixed timer container 52/53/54 → right padding 18. Volume only changes dot height/brightness; it never shifts the timer.
- **Waveform**: 13 dots/rounded pills, dot diameter 3.8px, 6px center-to-center pitch (75.8px total, centered); silence collapses them into small dots and dims them.
- **Timer**: `00:00`–`99:59` tabular monospace, 16/16.5/17px, 0.5px tracking, 1 physical-pixel semi-bold stroke, snapped to physical pixels.
- **Pastel neon rainbow**: waveform, timer and border share `#FF9EB5 → #FFD38C → #A8F0C2 → #82E6FF → #B6B2FF → #E0A8FF`; the timer uses a brighter variant (not pure white) with a slightly more transparent colon.
- **States**: live timer while recording; low volume/silence dims the waveform and lowers timer opacity; connecting/recognizing uses a gentle pastel breathing wave with the timer frozen; completion flashes for 0.25s; **Esc cancel now fades out in 0.18s**; layout sizes never change.
- **Sharpness**: winit enables Per-Monitor V2 DPI awareness and egui renders vectors/glyphs live at physical pixels; the colored underlay and blurry text shadows are gone, with low-alpha tight glow kept only under the border/waveform.

## Responsive main window & aligned forms

- **Footer pinned to the bottom**: below the tabs the layout is now “fixed footer + flexible scroll area”; the panel matches the window width/height exactly, so window resizing no longer clips “Save” or the bottom action bar.
- **Hotword chips really wrap**: chips are pre-measured and custom-painted, wrapping automatically with pixel-based ellipsis and hover tooltips; the trailing input fills the remaining row or wraps to a full row. Right-side chips such as `gemini` no longer truncate or overflow.
- **Unified form grid**: label column 56 + flexible control column + right hint column 74; provider, API key, model, endpoint, language and other inputs/dropdowns share identical left/right edges, while the Show/Hide button and `i` tooltips sit on one vertical column; input/dropdown/button heights are unified around 30–31px; switch rows, config backup, theme, microphone, hotkey and overlay position rows all align to the card’s right edge.
- **Overlay size takes effect immediately**: clicking Small/Medium/Large now patches the shared config right away and saves only the new size to the saved-config copy (without carrying unsaved edits), so you no longer need to click Save first; this also fixes the old case where the clipped Save button made the three presets appear ineffective.

## Rainbow Save / switches / volume slider

- **Primary buttons (Save, update, restart, etc.)**: Logo seven-color rainbow gradient background + white text with a subtle dark shadow, hover brightening, pressed dimming, focus outline and an accessibility label.
- **Enabled switches**: the track uses the same rainbow gradient; disabled state keeps the neutral track, knob behavior unchanged.
- **Chime volume slider**: a faint full-track rainbow plus a bright rainbow progress trail, with the handle redrawn on top at the exact egui geometry; drag/keyboard/value-input behavior is unchanged; disabled state dims it.
- Other UI colors, radii and typography stay unchanged; the HUD pastel palette and the main-UI seven-color rainbow are intentionally separate.

## Fixes

- Fixed hotword chips inside `horizontal_wrapped` never wrapping and expanding the panel to ~818px wide, which truncated right-side chips and pushed the Save button off-window.
- Fixed the footer horizontal row underestimating its height by 4px, which stretched the panel and pushed buttons into the bottom margin.
- Fixed mismatched Show/Hide button width, the extra 8px switch-row indent, and right-edge misalignment of config backup / reset-position buttons.
- Fixed the timer’s double-draw faux bold collapsing or blurring at some DPI scales, and the blurry colored underlay at small font sizes.
- Fixed overlay size preset clicks having no effect.
- Added a real click regression test for the tag `×` delete button.

## Compatibility & upgrade

- **Config version stays 3**: no config fields changed; upgrade from 1.6.3 or earlier by simply replacing the exe. Config, hotkeys, credentials, dictionary, sensitive words, theme, overlay and chime settings are all preserved.
- **1.4.1+** can also use the built-in “Check for updates” button to upgrade to 1.6.4; roll back by swapping the old exe back.

## Known limitations

- Overlay width is constrained to 180–190 and height to 40–42, so the three presets differ only slightly (3px width, 1px height); a more noticeable size difference would require widening those constraints.
- Dot spacing is implemented as a 6px center pitch (12–14 dots with 5–6px edge gaps cannot fit in an 80–84px container).
- The timer caps at 99:59; there is no microphone icon/ring; recognition failure keeps the “brief completion flash then hide” behavior without extra text/icon to preserve the two-element layout.
- No manual GUI / multi-monitor DPI switch / real IME test was performed; please check the pastel HUD and rainbow controls visually in light and dark themes after upgrading.
- If an old dragged overlay position was saved, the top-left anchor stays fixed after resizing and may look slightly offset; click “Reset to default position” on the Overlay tab.
- Other limits are unchanged from 1.6.3: config backups contain plaintext API keys; Tencent TokenHub sync API has no streaming and lacks some parameters; admin windows block simulated input; speaker playback may be picked up by the mic; the exe is unsigned.

## Miscellaneous

- Single portable exe: `BBVoxi-1.6.4.exe`, **8.72 MB**, Windows 10 1809+ / 11 (x86_64), standard user privileges
- ASR providers unchanged: Qwen / Doubao / Tencent Cloud TokenHub (no ASR parameter changes in this release)
- Tests: **349 passing / 0 failing / 8 ignored manual or live-network tests**; clippy clean

**Verify download integrity:**

```powershell
Get-FileHash .\BBVoxi-1.6.4.exe -Algorithm SHA256
```

> SHA-256: `F0FEAB3254C9A0ACFED345EA4212BAF611AF59BD9B4653B8B5F182D6B37EDE03`

See `docs/RELEASE_v1.6.4.md` for full release notes and `docs/悬浮条与界面视觉优化实现报告-v1.6.4.md` for implementation details (Chinese).

**License:** MIT
````

---

## 3. v1.6.4 pre-release 30-second checklist

| # | Check | Where |
|---|---|---|
| 1 | Release tag is **`v1.6.4`** | Releases → Draft a new release |
| 2 | Release title matches section 1 | Same |
| 3 | SHA-256 in the body matches `dist\BBVoxi-1.6.4.exe` (artifact hash) | `Get-FileHash .\dist\BBVoxi-1.6.4.exe -Algorithm SHA256` |
| 4 | `dist\BBVoxi-1.6.4.exe` is attached — **must end with `.exe`** | Same |
| 5 | Repo has no exe / target / config.json (`.gitignore` covers them) | Repo home |
| 6 | README latest version line shows v1.6.4 | Repo home |
| 7 | Code, docs and tag `v1.6.4` pushed to GitHub | Repo home / Tags |
| 8 | `Cargo.toml` version = `1.6.4` (must match the tag for the updater) | Local `Cargo.toml` |

---

## 4. One-line summary (chat / community)

```text
BBVoxi 1.6.4 released: compact pastel HUD with waveform + timer only (fixed regions, pixel-aligned high-DPI rendering, 0.18s Esc-cancel fade), responsive main window with pinned footer and truly wrapping tag chips, unified right-aligned form grid, and rainbow Save/switches/chime slider with immediate overlay-size switching.
```
