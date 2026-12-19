# BBVoxi · GitHub Release Copy v1.5.2 (English, copy & paste)

> How to use: copy the whole block in section 2 (without the outer four backticks) into the GitHub Release body.
> Every number below comes from the actual artifact and the real test run.

**Where**: Repository → Releases → **Draft a new release**
**Tag**: `v1.5.2`
**Release title**: use section 1
**Body**: use section 2
**Asset**: upload `dist\BBVoxi-1.5.2.exe` only (the file name must end with `.exe`; the built-in updater only accepts exe assets)

---

## 1. Release title (English)

```text
BBVoxi 1.5.2 — Tencent Cloud now needs only an API Key, comma-separated personal dictionary, refreshed settings UI
```

---

## 2. Release body (English · copy the whole block)

````markdown
**A push-to-talk voice input method for Windows: hold the hotkey, speak, release — the text lands at the cursor.**

This release addresses three direct requests and fixes eleven real bugs found during two full review passes:
**Tencent Cloud now uses the TokenHub sync API (one API Key; model and endpoint are editable)**, **the personal dictionary is now comma-separated**, and **the settings window and button/key layout were redesigned**.
Unit tests: **265 → 273 passing, 0 failing**. `cargo clippy --all-targets` is clean.

## Tencent Cloud: one API Key, with editable model and endpoint

- Checked against Tencent Cloud TokenHub documentation: the endpoint authenticates with `Authorization: Bearer <API Key>`. **No App ID / Secret ID / Secret Key, and no local signing.**
- The "Voice Service → Tencent Cloud" page has three fields: **API Key**, **Model** (default `hy-asr-3.0`), and **Endpoint** (default `https://tokenhub.tencentmaas.com/v1/tenlai/asrproxy/hy/sentence_recognition`). The latter two have official defaults, so a normal user only needs the API Key; they can be edited when switching models/endpoints per the official docs.
- Also works with the official WAND sync endpoint: set model to `hy-asr-3.0-preview` or `wand-asr-v1` and endpoint to `https://tokenhub.tencentmaas.com/v1/wand/asrproxy/sync_transcribe`; the request body automatically omits `source_type` / `data_len` for that endpoint.
- Empty model, empty endpoint, or malformed endpoint is rejected before recording starts. Audio is buffered locally as 16 kHz / 16-bit / mono PCM, packed into WAV on release, split into **≤55 s** chunks and POSTed sequentially (default endpoint official limit: 60 s / 3 MB after Base64), then texts are joined with character-aware spacing (space between English/numeric boundaries, no extra space for Chinese). If a later chunk fails, earlier text is kept and reported.
- Old config fields (App ID etc.) are ignored without breaking the config.
- The TokenHub sync API has no punctuation / filler-word / ITN / language / hotword parameters and no streaming realtime results.
  Therefore Tencent disables or explains "live typing / punctuation / smoothing / ITN / language / personal dictionary" truthfully — no fake switches.
- The old signing dependencies `hmac`, `sha1`, and `percent-encoding` were removed (direct dependencies 21 → 18).

## Personal dictionary: English commas

- Instead of one word per line, enter `Pokemon,ZhangSanfeng,BBVoxi` separated by **English commas** — long lists no longer make the editor tall.
- The parser remains compatible with old newline-separated lists and Chinese commas `，`, so existing words are preserved.
- Sensitive words are still parsed one per line and are not affected.

## Refreshed settings UI and key/button layout

- **Palette**: cool mist canvas + white card + indigo accent + teal gradient highlight from the app icon; softer card shadow.
- **Tabs**: a recessed navigation rail; the active tab is a white card with accent text and a small indigo→teal underline; hover shows a tab description.
- **Hotkey keycaps**: `Ctrl + Win` is rendered as individual keycaps; extra-long combos fall back to one truncated keycap with the full text on hover; capture mode uses an accent-tinted prompt.
- **Buttons & controls**: clickable setting rows, toggles, segmented controls and buttons now have hover/pressed feedback; secondary buttons share one subtle outlined style.
- **Bottom bar**: secondary actions on the left; version and primary "Save" fixed at the far right; the failed-update "Manual download" button still fits at 520 px.
- **Recent result strip**: a 3 px status bar on the left (red for recording/error, amber for notice, teal for result, grey for empty) and aligned label column.
- **Dialogs**: unified primary/secondary button styles and palette-aware colors inside modals.

## Eleven real bugs fixed across two full review passes

1. **Hotkey auto-repeat leak**: after releasing a modifier first while still holding the trigger key, auto-repeat keydowns leaked to the foreground app (extra `1111` or stuck modifier) → repeats and key-up of a swallowed `held_vk` are now swallowed.
2. **Discard did not roll back the session config**: after clicking "Test recognition" and choosing "Don't save" on close, the session thread still used the discarded config → `discard_changes` now rolls back `shared_cfg`.
3. **Successful update restart reported as failure / hidden window never handled `RestartOk`**: the channel disconnect after `RestartOk` was treated as a failure, and `poll_update` only ran in `ui()` → `RestartOk` now resets to Idle, and `main::logic` also polls updates.
4. **Error/notice hid the recent result**: text in `result_strip` was hidden while messages told the user to look there → result is appended on the same line, selectable, and full text appears on hover.
5. **Broken link could hang 10 s during teardown**: `close()` was still called after `link_broken` → now skipped.
6. **"Recognizing" was shown as "Recording"**: during the Tencent sync HTTP wait after the mic was released, the UI/tray still showed "Recording" with a running timer → a separate `recognizing` state shows "Recognizing", disables Test, and still blocks restart.
7. **Tray "Quit" bypassed the unsaved-changes guard**: unsaved settings were silently lost → now the settings window is shown with a clear message to save first.
8. **Incomplete endpoint validation**: inputs like `https://` or addresses with spaces previously showed "Ready" and failed only after recording the whole sentence → a shared `valid_endpoint` check rejects bad endpoints for Tencent and Qwen before recording starts.
9. **Microphone enumeration failure claimed the device was offline**: when listing devices failed, the UI falsely said the selected mic was unplugged/disabled → now it reports "failed to read microphone list, cannot confirm".
10. **Chunked Tencent results could glue words together**: English/mixed speech split at 55 s could become `helloworld` → character-aware joining adds a space between English/numeric boundaries and concatenates Chinese directly.
11. **Blank `message_zh` hid the real error**: an empty `message_zh` in an error body masked the actual `message` → each candidate is filtered for non-empty before falling back.

## Compatibility and upgrade

- **Config version stays 3**: upgrading from 1.5.1 or earlier only requires replacing the exe; other providers' config and hotkeys are preserved.
- **Tencent Cloud users**: enter a TokenHub API Key in "Voice Service → Tencent Cloud" after upgrading; model and endpoint already default to the official values and normally need no change.
- **Already on 1.4.1+**: "Check for updates" can upgrade to 1.5.2; to roll back, restore the old exe.

## Known limitations (stated honestly)

- Tencent TokenHub sync API does not support live typing (result returns once on release) and has no punctuation / filler / ITN / language / hotword parameters; the UI states this plainly.
- The default Tencent endpoint's official per-request limit is 60 s / 3 MB after Base64; the app splits at 55 s, so very long recordings use multiple sequential requests.
- If you change the model to a WAND sync model such as `hy-asr-3.0-preview`, also change the endpoint to `https://tokenhub.tencentmaas.com/v1/wand/asrproxy/sync_transcribe`; the async endpoints (`create_rec_task`) are not supported because the app expects a synchronous response.
- Doubao high-accuracy mode has no live typing partial results; Qwen message model partial results support only some languages; Qwen `language_hints` is still not wired up.
- The exe is **not code-signed**, so Windows may show "Unknown publisher" on first run.

## Other

- Single portable file: `BBVoxi-1.5.2.exe`, **8.42 MB**, Windows 10 1809+ / 11 (x86_64), standard user rights.
- Providers: Qwen and Doubao APIs unchanged; Tencent Cloud switched to the TokenHub sync API (API Key only, editable model/endpoint).
- Tests: **273 passing / 0 failing / 8 manual or network tests marked ignore**; clippy clean.

**Verify the download:**

```powershell
Get-FileHash .\BBVoxi-1.5.2.exe -Algorithm SHA256
```

> SHA-256: `E49C4DACABC5AC1795714A3A9ED06543416CF5FDC183CC5651017367BA07E321`

Full release notes: `docs/RELEASE_v1.5.2.md`. Tencent TokenHub and switch design notes: `docs/AI语音模型功能开关模块开发方案.md` §12.

**License:** MIT
````

---

## 3. Pre-release checklist (30 seconds)

| # | Check | Where |
|---|---|---|
| 1 | Tag is **`v1.5.2`** | Releases → Draft a new release |
| 2 | Title matches section 1 | same |
| 3 | SHA-256 in the body matches the real file | `Get-FileHash .\dist\BBVoxi-1.5.2.exe -Algorithm SHA256` |
| 4 | `dist\BBVoxi-1.5.2.exe` is attached (name must end with `.exe`) | same |
| 5 | No exe / target / config.json committed | repository home |
| 6 | README shows v1.5.2 as the latest version | repository home |
| 7 | `git add -A && git commit`, `git tag v1.5.2`, push (you run these) | local terminal |
| 8 | `Cargo.toml` version = `1.5.2`, matching the tag | local `Cargo.toml` |

---

## 4. About / Topics (no change needed)

The repository description and topic tags are project-level and do not depend on the release.

---

## 5. One-paragraph version (social / chat)

```text
BBVoxi 1.5.2 is out: Tencent Cloud now needs just a TokenHub API Key, the personal dictionary uses English commas, the settings UI and key/button layout are refreshed, and five real stability bugs were fixed.
```
