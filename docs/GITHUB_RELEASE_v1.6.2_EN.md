
> How to use: copy the whole block in section 2 (without the outer four backticks) into the GitHub Release body.
> Every number below comes from the actual artifact and the real test run.

**Where**: Repository → Releases → **Draft a new release**
**Tag**: `v1.6.2`
**Release title**: use section 1
**Body**: use section 2
**Asset**: upload `dist\BBVoxi-1.6.2.exe` only (the file name must end with `.exe`; the built-in updater only accepts exe assets)

---

## 1. Release title (English)

```text
BBVoxi 1.6.2 — usage stats capsule (duration / sessions / characters), transcription history (copy & clear), header capsule and tray left-click redesign
```

---

## 2. Release body (English · copy the whole block)

````markdown
**A push-to-talk voice input method for Windows: hold the hotkey, speak, release — the text lands at the cursor.**

This release adds a **usage stats capsule** (recording duration in minutes, session count, total recognized characters), a **transcription history panel** (up to 500 entries, scrollable, one-click copy, confirmed clear), redesigns the header capsules, improves tray interaction (left-click opens the settings window directly; right-click opens the menu), and includes a full code review with fixes.
Unit tests: **302 → 328 passing, 0 failing**. `cargo clippy --all-targets` is clean.

## Usage stats capsule: duration / sessions / characters

- **Location**: top-right of the settings window, to the left of the "Ready" pill: `时长 0min ｜ 条数 0 ＋ 识别 0`.
- **What counts**: only formal push-to-talk sessions that were successfully recognized and delivered. "Test recognition", Esc-cancelled recordings and failed sessions are excluded.
- **Duration in whole minutes**: measures only actual recording time (from speaking start to key release, excluding recognition wait), accumulated in milliseconds and displayed rounded down to whole minutes (`0min` under one minute).
- **Sessions and characters**: +1 session per successful recognition; character count is the final recognized text length (punctuation counts as 1, matching the log's "识别完成 N 字").
- **Persisted across restarts**: stored in `%APPDATA%\BBVoxi\stats.json`, separate from the config file; missing or corrupted files start from zero without blocking startup.

## Header capsule redesign

- **Shorter subtitle**: the trailing "，松开自动输入" was removed; it now reads `按住 <hotkey> 说话`, freeing space for the capsules.
- **Two-section stats capsule with colored badges**:
  - Soft coral circular **microphone badge** + `时长` ｜ `条数`
  - Blue-violet circular **T badge** + `识别` characters
- **Larger typography and controls**: capsules are 32 px tall (pill radius), labels 12 px, numbers 14.5 px bolded, and the status pill is also 32 px tall with 13 px text and an 8 px dot; header spacing is 10 px, logo 40 px, title 22 px.
- **Alignment and narrow windows**: both pills share the same height and baseline; widths are measured before painting and pushed to the right edge, so 520 px windows and long hotkeys never overflow.

## Tray icon: left-click opens the full settings UI

- **Left-click (or double-click)** the tray icon → directly shows and focuses the whole settings window.
- **Right-click** → opens the context menu (Open settings / Start recording / Lock overlay / Quit) only.
- The library default "left-click also opens the menu" is disabled; mouse-down does not trigger it, avoiding accidental pop-ups while dragging.

## Transcription history: up to 500 entries, copy and clear

- **Location**: in the "Voice Service" tab, below the personal dictionary box.
- **Each entry shows**: local time, recording duration, recognized text, and a Copy button. Times include dates when not from today (`HH:MM:SS` today, `MM-DD HH:MM` earlier this year, full date across years); durations show `0.8s` under a minute and `2分05秒` for longer ones.
- **Compact single-line layout**: the space-consuming "转写结果" label was removed. Each row is `clock + time + duration + text (single-line ellipsis, hover for full text) + [Copy]`, fitting far more entries on screen.
- **Fills remaining space**: the list automatically extends to the bottom of the page instead of leaving a large blank area below the card; a scrollbar appears when needed; a minimum height is kept on very short windows with page scrolling.
- **Copy**: writes to the clipboard and reads it back to verify, reporting success or failure in the bottom status strip.
- **Clear**: asks for confirmation (showing the number of entries) before deleting; disabled when empty.
- **Persisted**: stored in `%APPDATA%\BBVoxi\history.json`, capped at 500 entries (oldest dropped automatically); only formal successful recognitions are recorded.

## Full review and fixes (9 items)

- **Concurrent history writes**: recording a new entry while the UI clears history could write a stale list back to disk and resurrect deleted entries after restart — fixed with a write lock serializing memory updates and disk writes.
- **Unsaved settings clobbered**: after using "Test recognition", switching theme / toggling overlay lock / resetting overlay position overwrote the whole shared config and dropped unsaved edits — now patches only the affected field.
- **Atomic write deduplication and cleanup**: three duplicated atomic-write implementations for config / stats / history were merged into `storage.rs`; any failure now removes temporary files, and a failed config write no longer leaves a temp file containing a plaintext API key.
- **Stale confirmation dialog**: a hidden-window "Clear history" dialog no longer reappears the next time settings is opened.
- **Poisoned lock handling**: shared-config writes now recover poisoned lock data instead of silently skipping.
- **Resource leak**: the overlay rounded-region GDI handle is released when `SetWindowRgn` fails.
- **Cleanup**: removed a redundant wrapper function, deduplicated text-width measurement, fixed misplaced test comments.

## Compatibility and upgrade

- **Config version stays 3**: upgrading from 1.6.1 or earlier only requires replacing the exe; existing settings, hotkeys, credentials, overlay and sound preferences are preserved.
- Stats and history are new standalone files (`stats.json` / `history.json`) starting from zero / empty.
- **Already on 1.4.1+**: "Check for updates" can upgrade to 1.6.2; to roll back, restore the old exe.

## Known limitations (stated honestly)

- Stats count only formal push-to-talk sessions that were successfully delivered; test recognition, Esc-cancelled sessions and failures are excluded.
- Duration is displayed rounded down to whole minutes (milliseconds are still kept in the file).
- History stores up to 500 entries; text is shown single-line with ellipsis, hover for full text, Copy gets the complete text.
- Stats and history stay on the local machine under `%APPDATA%\BBVoxi\`; no network access, no telemetry.
- Other limitations are unchanged from 1.6.1: admin windows cannot receive input (UIPI), Tencent TokenHub sync endpoint has no live streaming and some parameters are unsupported, speaker playback of chimes may be picked up by the microphone, the exe is unsigned, etc.

## Other

- Single-file portable exe: `BBVoxi-1.6.2.exe`, **8.63 MB**, Windows 10 1809+ / 11 (x86_64), standard user privileges
- All three speech providers are unchanged from 1.6.1: Qwen / Doubao / Tencent Cloud TokenHub
- Tests: **328 passing / 0 failing / 8 manual or online cases marked ignore**; clippy clean

**Verify the download:**

```powershell
Get-FileHash .\BBVoxi-1.6.2.exe -Algorithm SHA256
```

> SHA-256: `6CFF06E17B0FCE518AD87FE93039ADE54300929C5A268145542DB06AC237DA2A`

Full details in `docs/RELEASE_v1.6.2.md`; implementation and review notes in `docs/统计与历史记录实现报告-v1.6.2.md`.

**License:** MIT
````

---

## 3. v1.6.2 pre-release 30-second checklist

| # | Check | Where |
|---|---|---|
| 1 | Release tag is **`v1.6.2`** | Releases → Draft a new release |
| 2 | Release title matches section 1 | Same |
| 3 | SHA-256 in the body matches `dist\BBVoxi-1.6.2.exe` | `Get-FileHash .\dist\BBVoxi-1.6.2.exe -Algorithm SHA256` |
| 4 | Uploaded `dist\BBVoxi-1.6.2.exe` — **file name must end with `.exe`** | Same |
| 5 | Repository tree contains no exe / target / config.json (`.gitignore` covers them) | Repository home |
| 6 | README top "latest version" shows v1.6.2 | Repository home |
| 7 | Code, docs and tag `v1.6.2` pushed to GitHub (done for the maintainer) | Repo home / Tags |
| 8 | `Cargo.toml` `version` = `1.6.2` (matches the tag, otherwise the updater cannot see the new version) | Local `Cargo.toml` |

---

## 4. One-line summary (chat / social)

```text
BBVoxi 1.6.2: usage stats capsule (duration / sessions / characters), transcription history (up to 500 entries, copy & clear), redesigned header capsules, tray left-click opens settings directly, and a full review with fixes.
```
