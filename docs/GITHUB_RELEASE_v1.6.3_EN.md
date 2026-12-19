
> How to use: copy the whole block in section 2 (without the outer four backticks) into the GitHub Release body.
> Every number below comes from the actual artifact and the real test run.

**Where**: Repository → Releases → **Draft a new release**
**Tag**: `v1.6.3`
**Release title**: use section 1
**Body**: use section 2
**Asset**: upload `dist\BBVoxi-1.6.3.exe` only (the file name must end with `.exe`; the built-in updater only accepts exe assets)

---

## 1. Release title (English)

```text
BBVoxi 1.6.3 — streamlined settings UI, tag inputs for dictionary & sensitive words, slimmer footer, config backup/restore, equal-loudness chimes
```

---

## 2. Release body (English · copy the whole block)

````markdown
**A push-to-talk voice input method for Windows: hold the hotkey, speak, release — the text lands at the cursor.**

This release streamlines the settings UI (provider dropdown, Advanced merged into General), turns the personal dictionary and sensitive-word list into reusable tag inputs, removes the persistent "Recent recognition" strip in favor of an on-demand slim status line, adds config export/import, and fixes quiet end chimes and duplicated history tooltips.
Unit tests: **328 → 339 passing, 0 failing**. `cargo clippy --all-targets` is clean.

## Streamlined settings UI

- **Provider dropdown**: the provider selector is now a dropdown listing Qwen (Alibaba Cloud Bailian) / Doubao (Volcengine) / Tencent Cloud; selecting one shows its API key, model, resource ID and endpoint fields below.
- **"Advanced" merged into "General"**: four tabs remain — **Voice Service / Recognition Options / General / Overlay**; general settings appear on top and model-specific switches below.
- **Hotword toggle**: Recognition Options gains an "Enhance hotwords" switch (default on). Turning it off stops sending personal dictionary entries; it is disabled with an explanation under Tencent, whose sync API has no hotword parameter.
- **Instant hotword explanation**: the personal dictionary is labeled "(Instant hotwords)" with an info tooltip explaining the difference from Qwen precompiled hotwords (`vocabulary_id`); precompiled hotwords are not implemented in this release.

## "Recent recognition" removed; space goes to history

- The persistent bottom "Recent recognition" strip and its legacy snapshot fields were removed; recognized text is available in History.
- The bottom bar normally shows only action buttons; a slim status line appears only for errors, update progress, save/copy/export feedback, clipboard notices and test-recognition results, without pushing buttons off the window.
- The history list now extends further down and shows more entries per screen.

## Tag inputs for personal dictionary and sensitive words

- Both use the reusable `DictionaryTagInput` widget:
  - Each word is a rounded chip with a `×` delete button; chips wrap automatically and long ones truncate with a hover tooltip.
  - Type an English comma `,`, Chinese comma `，`, or press `Enter` to turn the current text into a chip; commas are not kept; values are trimmed, empty entries ignored and duplicates removed.
  - Press `Backspace` on an empty input to delete the last whole chip.
  - Pasting text containing commas or newlines splits it into multiple chips.
  - Windows IME friendly: IME preedit composition does not trigger separators, Enter or Backspace until committed.
- Config still stores a comma-joined string (`Vec<String> ↔ join(",")`) and remains compatible with old newline/Chinese-comma configs; pending uncommitted text is flushed on save/export.
- Sensitive words now split on commas too (old newline configs still work), no longer one word per line.

## Config export / import

- Recognition Options now has a "Config backup" row with **Export config** / **Import config** buttons.
- Export covers **all configuration** (API keys / endpoints / models for all three providers, hotkey, theme, overlay, sound, microphone, personal dictionary, sensitive words and all switches) — stats and history are not included.
- The fixed file is `bbvoxi-backup.json` next to the exe (overwritten on each export).
- Import first shows a summary confirmation (export time, source version, provider, word counts, whether keys are present); after confirming, the current config is saved to `config.before-import.json`, then the imported config is written atomically and applied immediately (UI, hotkey, theme, session thread and tag inputs refresh). Invalid format, corrupt files, bad hotkeys and newer format versions are rejected with clear messages.
- **Security note**: the backup contains plaintext API keys — do not share it.

## Equal-loudness chime fix

- "Dong" (784 Hz, slower decay) and "Ding" (1568 Hz, faster decay) were peak-normalized; at equal peak, Dong's RMS was ~0.247 vs Ding's ~0.204, making Ding sound about 20% quieter at max volume.
- Both are now RMS-normalized: 100% = 0.10, 200% = 0.20; at 200% Ding peaks ~0.98 and Dong ~0.81, both without clipping, and the two chimes sound equally loud.

## Fixes

- **Duplicate hover tooltips in History**: egui's `Label::truncate()` shows its own full-text tooltip by default and the code added another `on_hover_text`, resulting in two identical popups; the built-in tooltip is disabled and a regression test was added.
- **Duplicate tooltip on the new status line** fixed the same way.
- **Sensitive-word parsing** now uses the shared comma parser (`,` `，`, newline, CR) while keeping old newline compatibility.
- Also fixed stale import confirmation dialogs after hiding the window, stale test results mixed with new errors, and aborting import if backing up the current config fails.

## Compatibility & upgrade

- **Config version stays 3**: upgrade from 1.6.2 or earlier by replacing the exe; `hotwords_enabled` defaults to `true`, and existing config, hotkeys, credentials, dictionary, sensitive words, overlay and chime settings are preserved.
- **1.4.1+** can also use the built-in "Check for updates" button to upgrade to 1.6.3; rollback by swapping the old exe back.

## Known limitations

- Config backup contains configuration only (no stats/history); Windows auto-start lives in the registry and is not included.
- Fixed backup filename `bbvoxi-backup.json`, overwritten each export; contains plaintext API keys — do not share; export/import reports an error if the exe folder is not writable.
- Qwen precompiled hotwords (`vocabulary_id`) are not implemented; Tencent TokenHub sync API has no hotword parameter.
- After equal-RMS normalization, Dong at max volume is about 1.5 dB quieter than before so both chimes sound equal without clipping.
- No manual GUI / real IME listening test was performed; IME behavior is covered by simulated event tests.
- Other limits are the same as 1.6.2: admin windows cannot receive simulated input, Tencent TokenHub sync API is non-streaming and lacks some parameters, speaker playback may be picked up by the microphone, the exe is unsigned, etc.

## Miscellaneous

- Single portable exe: `BBVoxi-1.6.3.exe`, **8.70 MB**, Windows 10 1809+ / 11 (x86_64), standard user privileges
- ASR providers unchanged from 1.6.2: Qwen / Doubao / Tencent Cloud TokenHub
- Tests: **339 passing / 0 failing / 8 ignored manual or live-network tests**; clippy clean

**Verify download integrity:**

```powershell
Get-FileHash .\BBVoxi-1.6.3.exe -Algorithm SHA256
```

> SHA-256: `14FF667592FFB790DA5EC25EE04AA9AE865D6A439528501E9105B9153D6C4605`

See `docs/RELEASE_v1.6.3.md` for full release notes and `docs/UI改版与配置备份实现报告-v1.6.3.md` for implementation details (Chinese).

**License:** MIT
````

---

## 3. v1.6.3 pre-release 30-second checklist

| # | Check | Where |
|---|---|---|
| 1 | Release tag is **`v1.6.3`** | Releases → Draft a new release |
| 2 | Release title matches section 1 | Same |
| 3 | SHA-256 in the body matches `dist\BBVoxi-1.6.3.exe` | `Get-FileHash .\dist\BBVoxi-1.6.3.exe -Algorithm SHA256` |
| 4 | `dist\BBVoxi-1.6.3.exe` is attached — **must end with `.exe`** | Same |
| 5 | Repo has no exe / target / config.json (`.gitignore` covers them) | Repo home |
| 6 | README latest version line shows v1.6.3 | Repo home |
| 7 | Code, docs and tag `v1.6.3` are pushed to GitHub | Repo home / Tags |
| 8 | `Cargo.toml` version = `1.6.3` (must match the tag for the updater) | Local `Cargo.toml` |

---

## 4. One-line summary (chat / community)

```text
BBVoxi 1.6.3 released: four-tab streamlined settings (provider dropdown, Advanced merged into General), reusable tag inputs for dictionary & sensitive words, slimmer footer freeing history space, config export/import, and fixes for quiet end chimes and duplicate history tooltips.
```
