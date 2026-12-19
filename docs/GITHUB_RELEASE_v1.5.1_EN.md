# BBVoxi · GitHub Release Copy v1.5.1 (English, copy & paste)

> How to use: copy the whole block in section 2 (without the outer four backticks) into the GitHub Release body.
> Every number below comes from the actual artifact and the real test run.

**Where**: Repository → Releases → **Draft a new release**
**Tag**: `v1.5.1`
**Release title**: use section 1
**Body**: use section 2
**Asset**: upload `dist\BBVoxi-1.5.1.exe` only (the file name must end with `.exe`; the built-in updater only accepts exe assets)

---

## 1. Release title (English)

```text
BBVoxi 1.5.1 — Pick either official Qwen model from a dropdown, fix flaky hotkey triggers and dropped audio tails
```

---

## 2. Release body (English · copy the whole block)

````markdown
**A push-to-talk voice input method for Windows: hold the hotkey, speak, release — the text lands at the cursor.**

This is a patch and usability release after 1.5.0, focused on three things:
**a dropdown for the two official Qwen 3.1 models (custom model names still allowed)**, **fixing the hotkey that occasionally did not fire**, and **stopping the last bit of audio from being dropped on release**, plus a full code review pass.
Unit tests: **258 → 265 passing, 0 failing**. `cargo clippy --all-targets` is clean.

## Qwen model field: dropdown for two official models, custom input preserved

- The "Voice Service → Model" row now has a dropdown on the left with two official models:
  - `qwen-audio-3.1-asr-flash-streaming` (streaming, recommended, default)
  - `qwen-audio-3.1-asr-flash-message` (voice-message / short audio optimized)
- The text field on the right is still editable for any other model name; when the value is not a preset, the dropdown shows "Custom" instead of pretending it is one.
- Both models use the same WebSocket endpoint, so no URL changes are needed.

### `qwen-audio-3.1-asr-flash-message` adapted to the official docs

- **`intermediate_result_enabled`**: the message model defaults to not returning streaming partial results (default `false`). It is now explicitly set to `true` only for the message model, otherwise "type while speaking" would wait until release. The streaming model already returns partial results and still does not receive this parameter.
- **`special_word_filter` (sensitive words)**: officially listed only for the streaming model, not for the message model. The message model no longer receives it, and the "Advanced → Sensitive words" box is greyed out with the reason shown, so there is no switch that silently does nothing.
- **Speech smoothing**: the official `disfluency_removal_enabled` parameter exists in the message model docs. The toggle is now enabled for the message model and remains greyed out with an explanation for the streaming model.

## Flaky hotkey trigger fixed

- **Stuck modifier state**: when the desktop switches to the lock screen (Win+L), a UAC prompt, or another desktop, the low-level keyboard hook misses key-up events and a modifier stays "pressed" forever, so no hotkey combo can match. Now, on each key-down, if the hook state does not match the active hotkey but the live system key state (`GetAsyncKeyState`) does, the live state is adopted. The Win key swallowed by the hook keeps its own bookkeeping, so pressing Win before Ctrl still works.
- **Pure-modifier combos with key repeat**: holding `Ctrl + Win` no longer rewrites the "first swallowed key" record when the other modifier auto-repeats, so key-up events are not leaked to the system.
- **Invalid hotkey at startup**: when the hook falls back to the default `Ctrl+Win`, the settings window now shows the same value instead of an invalid string that does nothing.

## Last audio tail no longer lost

After the hotkey is released and before the audio stream is actually torn down, the sound card still delivers one last buffer of already-captured audio. The old code returned as soon as it saw "stopped" and threw that whole buffer away, cutting a few dozen milliseconds of speech from every recording. Now the buffer is processed normally first and the remaining partial frame is flushed afterwards. A unit test asserts exactly 100 samples before stop + 10 samples after stop = **110 samples**, with none missing.

## Other fixes from the full review

- **Save ordering**: previously the new hotkey was applied to the hook before the config was written. If writing failed, the hook used the new key while the file kept the old one. Now the config is validated and saved first, then the hook is switched.
- **Update restart feedback**: when "Restart now" in the "Update installed" dialog was blocked (recording in progress or unsaved changes), the reason used to be written only to the bottom status strip, hidden behind the modal. It is now shown inside the dialog.
- **Dependency and dead-code audit**: all 21 direct Cargo dependencies and all 10 `windows` features are actually used. rustc and `cargo clippy --all-targets` report zero warnings; no leftover `unwrap/expect/panic` in non-test code. No dependencies were added or removed.

## Compatibility and upgrade

- **Config version stays 3, no migration**: users on 1.5.0 or earlier can replace the exe directly; existing config is compatible.
- **Already on 1.4.1+**: "Check for updates" at the bottom of the settings window will pick up 1.5.1.
- To roll back, restore the old exe; the config structure is unchanged.

## Known limitations (stated honestly)

- The message model's intermediate results support only a subset of languages (officially: Chinese, English, Japanese, Korean, Portuguese, Spanish, Indonesian and combinations); other languages only return final results.
- The message model does not support sensitive-word filtering (not in the official parameter list); the UI greys it out and explains why.
- Qwen `language_hints` is still not wired up (some languages stop returning intermediate results, which would break live typing).
- Qwen streaming speech smoothing (`disfluency_removal_enabled`) is still not listed in the official streaming docs; this release keeps the 1.5.0 behavior (parameter sent, toggle greyed out with explanation).
- The exe is **not code-signed**, so Windows may show "Unknown publisher" on first run.

## Other

- Single portable file: `BBVoxi-1.5.1.exe`, **8.40 MB**, Windows 10 1809+ / 11 (x86_64), standard user rights.
- Providers (Qwen / Doubao / Tencent) and audio specs are unchanged.
- Tests: **265 passing / 0 failing / 8 manual or network tests marked ignore**.

**Verify the download:**

```powershell
Get-FileHash .\BBVoxi-1.5.1.exe -Algorithm SHA256
```

> SHA-256: `5C22A258F7C5764D25BA01DB32BE0FF01950F04DDE5F93CDB0B201006637B43E`

Full release notes: `docs/RELEASE_v1.5.1.md`. Design rationale: `docs/AI语音模型功能开关模块开发方案.md`.

**License:** MIT
````

---

## 3. Pre-release checklist (30 seconds)

| # | Check | Where |
|---|---|---|
| 1 | Tag is **`v1.5.1`** | Releases → Draft a new release |
| 2 | Title matches section 1 | same |
| 3 | SHA-256 in the body matches the real file | `Get-FileHash .\dist\BBVoxi-1.5.1.exe -Algorithm SHA256` |
| 4 | `dist\BBVoxi-1.5.1.exe` is attached (name must end with `.exe`) | same |
| 5 | No exe / target / config.json committed | repository home |
| 6 | README shows v1.5.1 as the latest version | repository home |
| 7 | `git add -A && git commit`, `git tag v1.5.1`, push (you run these) | local terminal |
| 8 | `Cargo.toml` version = `1.5.1`, matching the tag | local `Cargo.toml` |

---

## 4. About / Topics (no change needed)

The repository description and topic tags are project-level and do not depend on the release.

---

## 5. One-paragraph version (social / chat)

```text
BBVoxi 1.5.1 is out: a push-to-talk voice input method for Windows.
The Qwen model field now has a dropdown for the two official 3.1 models (streaming / voice-message), and custom model names still work.
The message model now enables streaming partial results per the official docs and no longer receives the sensitive-word parameter that only exists for the streaming model.
Also fixed flaky trigger presses (stuck modifier state after lock screen / UAC), the last audio buffer being dropped on release, save ordering, and the update-restart message.
265 unit tests pass, zero config migration, single portable exe, 8.40 MB.
```
