
> How to use: copy the whole block in section 2 (without the outer four backticks) into the GitHub Release body.
> Every number below comes from the actual artifact and the real test run.

**Where**: Repository → Releases → **Draft a new release**
**Tag**: `v1.6.5`
**Release title**: use section 1
**Body**: use section 2
**Asset**: upload `dist\BBVoxi-1.6.5.exe` only (the file name must end with `.exe`; the built-in updater only accepts exe assets)

---

## 1. Release title (English)

```text
BBVoxi 1.6.5 — floating bar without white ring or exit flash, deep-purple primary buttons & switches, normal volume slider, no more ⓘ icons with fully aligned controls, amber “Unsaved” pill
```

---

## 2. Release body (English · copy the whole block)

````markdown
**A push-to-talk voice input method for Windows: hold the hotkey, speak, release — the text lands at the cursor.**

This release polishes the UI and the floating recording bar based on user feedback: the floating bar keeps only its thin colored border and no longer flashes white on exit; Save-style primary buttons and enabled switches return to solid deep purple, and the chime volume control is a normal progress slider again; every ⓘ info icon is removed and all inputs/buttons share the same alignment; the API-key Show/Hide button now lives inside the input field; unsaved edits turn the top-right status pill amber “未保存” right away. A full code audit was also done and all findings were fixed.
Unit tests: **349 → 354 passing, 0 failing**. `cargo clippy --all-targets` is clean.

## Floating bar: no white ring, no exit flash

- **Colored thin border only**: the old window margin reserved for the outer glow (5/6/7 DIP), both soft glow layers and the white top highlight are removed. The window size now equals the visible capsule (Small `182×40` / Medium `185×41` / Large `188×42`), the whole window is filled with the dark navy backdrop `#070B1C`, and the single pastel rainbow border is drawn inside the capsule. The pale-theme white halo around the capsule is gone.
- **No white flash on exit**:
  - The 0.25s completion brighten (white overlay plus brighter waveform/timer) is removed; the bar now hides immediately when recognition finishes.
  - Fixed the blank closing frame: during the up-to-100ms window before the viewport is destroyed, the painter now keeps drawing the previous frame (or a solid dark capsule if there is none) instead of returning an empty frame that gets filled with the pale-theme white clear color.
  - The 0.18s Esc-cancel fade stays, but it only fades the foreground content, never the dark backdrop.

## Main window: deep-purple primary buttons/switches, normal volume slider

- **Deep-purple primary buttons**: Save / Save & Close / Update Now / Restart Now / Import & Apply use a solid deep purple (`#5B21B6` light, `#7A50EE` dark) with white text, keeping hover/pressed/focus feedback.
- **Deep-purple enabled switches**: the on-state track is solid deep purple with a white knob; the off state keeps the neutral gray track.
- **Normal volume slider**: the chime volume slider is a standard slider again — pale track + accent-colored filled progress + outlined rounded handle, with a fixed-width right-aligned `100%` value on the right.
- **Rainbow gradient removed**: primary buttons, switches and the slider no longer use the seven-color gradient texture; the floating bar keeps its own pastel palette.

## All ⓘ icon hints removed, everything aligned

- **All ⓘ info icons removed**, together with their hover tooltips.
- **Form grid rebuilt**: rows are now “label column 56 + full-width control column to the card's right edge”, with no trailing hint column. Provider, API key, model, endpoint, language and other inputs/dropdowns share identical left/right edges (measured `x = 99..545` at 580px window width).
- **Everything shares one right edge**: switch tracks, Re-record, Refresh, theme selector, volume percentage, both config backup buttons, Reset position and the overlay size selector all end at the card's right edge.
- **Show/Hide button embedded in the API key field**: placed inside the input on the right (48px right text padding, 40px-wide rounded button, subtle hover/pressed fill), so the field keeps the same width as every other row; clicking toggles plain/masked display.

## Unsaved reminder: amber “未保存” pill at the top right

- When there are unsaved edits, the green “● 就绪” status pill turns amber “● 未保存” with a hover hint (“有改动还没保存：点右下角「保存」后才会生效”), and switches back to green “就绪” after saving.
- Priority: Recording / Recognizing / Error → Capturing hotkey → Not configured → **Unsaved** → Notice → Ready (Unsaved deliberately outranks a lingering Notice).
- The tiny hard-to-see dot on the Save button is removed; the header reserves width dynamically so nothing overflows at the narrowest 520px width.

## Audit fixes

- **Partially typed tags count as unsaved**: text typed in the dictionary / sensitive-words tag inputs without pressing comma/Enter now counts as unsaved (amber pill, close/quit confirmation, discarded on “Don't save”).
- **No stale dialogs after reopening**: the close-confirmation modal and the “restart blocked” hint are cleared when the settings window was hidden by a recording session and reopened later.
- **Consistent trimming**: saving and importing config backups share one trim helper, which now also trims the Qwen model name that was previously missed.

## Compatibility & upgrade

- **Config version stays 3**: no config fields changed; upgrade from 1.6.4 or earlier by simply replacing the exe. Config, hotkeys, credentials, dictionary, sensitive words, theme, overlay and chime settings are all preserved.
- **1.4.1+** can also use the built-in “Check for updates” button to upgrade to 1.6.5; roll back by swapping the old exe back.
- If an old dragged overlay position was saved, the window size now equals the capsule itself (no glow margin); click “Reset to default position” on the Overlay tab if it looks offset.

## Known limitations

- No manual GUI / multi-monitor DPI switch / real IME test was performed; please check the floating bar (no white ring, no exit flash), deep-purple buttons/switches, slider progress, aligned inputs and the amber “未保存” pill in both light and dark themes after upgrading.
- The floating bar now hides immediately when recognition finishes; the 0.25s completion brighten is gone.
- The volume percentage is display-only fixed-width text (no longer drag/click editable) to keep the row's right edge stable.
- “Not configured” still outranks “Unsaved” when no API key is set.
- Dictionary and history remain full-width section boxes starting at the card content left edge, right-aligned with the inputs.
- Other limits are unchanged from 1.6.4: config backups contain plaintext API keys; Tencent TokenHub sync API has no streaming and lacks some parameters; admin windows block simulated input; speaker playback may be picked up by the mic; the exe is unsigned.

## Miscellaneous

- Single portable exe: `BBVoxi-1.6.5.exe`, **8.71 MB**, Windows 10 1809+ / 11 (x86_64), standard user privileges
- ASR providers unchanged: Qwen / Doubao / Tencent Cloud TokenHub (no ASR parameter changes in this release)
- Tests: **354 passing / 0 failing / 8 ignored manual or live-network tests**; clippy clean

**Verify download integrity:**

```powershell
Get-FileHash .\BBVoxi-1.6.5.exe -Algorithm SHA256
```

> SHA-256: `56E935653C0FE5A27EAA597A451CF8E5DD89912D19D009A2F9ED047B3AA6A7DA`

See `docs/RELEASE_v1.6.5.md` for full release notes and `docs/界面优化与悬浮条闪白修复实现报告-v1.6.5.md` for implementation details (Chinese).

**License:** MIT
````

---

## 3. v1.6.5 pre-release 30-second checklist

| # | Check | Where |
|---|---|---|
| 1 | Release tag is **`v1.6.5`** | Releases → Draft a new release |
| 2 | Release title matches section 1 | Same |
| 3 | SHA-256 in the body matches `dist\BBVoxi-1.6.5.exe` (artifact hash) | `Get-FileHash .\dist\BBVoxi-1.6.5.exe -Algorithm SHA256` |
| 4 | `dist\BBVoxi-1.6.5.exe` is attached — **must end with `.exe`** | Same |
| 5 | Repo has no exe / target / config.json (`.gitignore` covers them) | Repo home |
| 6 | README latest version line shows v1.6.5 | Repo home |
| 7 | Code, docs and tag `v1.6.5` pushed to GitHub | Repo home / Tags |
| 8 | `Cargo.toml` version = `1.6.5` (must match the tag for the updater) | Local `Cargo.toml` |

---

## 4. One-line summary (chat / community)

```text
BBVoxi 1.6.5 released: the floating bar keeps only its thin colored border and no longer flashes white on exit; deep-purple primary buttons/switches and a normal progress volume slider are back; all ⓘ icons are removed with inputs/buttons fully aligned and the Show/Hide button embedded inside the API key field; unsaved edits show an amber “未保存” pill at the top right, plus a full audit pass of fixes.
```
