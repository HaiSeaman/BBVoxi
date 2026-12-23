# BBVoxi v1.9.1 Release Notes (English)

## BBVoxi v1.9.1 — Per-Card "Clear All" in Performance Stats, Total Recognitions/Characters, System Settings Tab, Compact Device Sync Layout and Hunyuan Brand Name

Release date: 2026-12-24　|　Windows 10 1809+ / 11 (x86_64)　|　GPL-3.0-or-later

BBVoxi is a push-to-talk Windows voice input tool: hold the hotkey, speak, release, and the recognized text is typed into the active window. v1.9.1 refines the Performance Stats tab introduced in v1.9.0: each of the two statistics cards now has its own "Clear All" button with a confirmation dialog, the usage summary shows total recognition counts and total recognized characters, the top-bar stats pill is removed, "General" is renamed "System Settings" and moved to the far right, the Device Sync page is reorganized into compact aligned rows and two-column pairing cards, and the Tencent provider is branded as **Hunyuan (混元)**. Speech recognition, overlay, P2P and WebDAV sync protocols are unchanged.

### Highlights

#### 1. Performance Stats: per-card "Clear All" with confirmation
- Both the "Provider Usage & Cost Estimate" card and the "Recognition Performance" card now have a "Clear All" button at the top-right (above each card's "All" time-range button).
- Clicking opens a confirmation dialog (Cancel/Esc/backdrop clicks do nothing); each button only clears its own card:
  - Card 1: model usage durations, saved hourly prices, total recognition counts and characters (including time-bucket detail).
  - Card 2: success/failure counts, response-time totals, per-provider stats and the last failure record.
- The two cards are independent and never touch history, personal dictionary or configuration; a failed disk write rolls back in memory and reports an error.

#### 2. New summary cells: total recognition count / total recognized characters
- Removed the "Priced models" and "Unpriced models" cells; the four summary cells are now: range duration, **total recognitions**, **total recognized characters**, estimated cost.
- Same accounting as Recognition Performance: both hotkey recognition and test recognition count; Esc-cancelled sessions do not. **Count = successes + failures** (every request to the AI model, success or failure); **characters = only successfully recognized characters**.
- Filterable by provider (All providers / Qwen / Doubao / Hunyuan) and Day/Week/Month/All time ranges; the model table stays five columns (no extra columns added).
- `perf.json` schema version bumped 3 → 4 (`messages` / `chars` added, old files default to 0); these two totals start accumulating from v1.9.1.

#### 3. Cleaner top bar + "System Settings" moved to the far right
- The top-bar "Duration | Count | Characters" stats pill has been removed; only the status pill remains (Ready / Unsaved / Recording / Recognizing / Error, etc.). Cumulative data lives in the Performance Stats page.
- The "General" tab is renamed **System Settings** and moved to the far right: **Speech Service / Recognition Options / Device Sync / Performance Stats / System Settings**. Related hint texts are updated accordingly.

#### 4. Compact Device Sync page
- New aligned two-column info rows (fixed label column, long values elided with full-text hover): Device name + Local device ID on one row, Sync status + Listening status on one row; WebDAV Connection status + Last sync time on one row, Last sync result + Last sync content on one row.
- Pairing area split into two columns: "Generate pairing code on PC" on the left and "Enter the phone's pairing code" on the right (input placeholder "e.g. 482 719").
- Paired devices now use compact cards: row 1 has a status dot, device name, Online/Nearby/Offline and an inline "Unpair" button (turns into "Confirm unpair / Cancel"); row 2 shows device ID / last seen / last address on a single elided line with full-text hover.

#### 5. Provider brand renamed to Hunyuan
- Speech Service provider dropdown: **混元 (腾讯云)** (one space between 混元 and the parentheses, matching the Qwen/Doubao style).
- Performance Stats dropdowns, model table and last-failure card: **混元 Hunyuan**; Recognition Options card title: **混元专属设置**.
- Config/backup internal key remains `tencent`, fully backward compatible.

#### 6. Cleanup & bug fixes
- Removed the obsolete `src/stats.rs` module (the old top-bar stats wrote `stats.json` with no reader after the pill was removed and duplicated the new Performance Stats counters). Legacy `stats.json` files are left untouched and no longer read/written.
- Fixed whitespace handling on the "Test recognition" path: pasted API keys or endpoint URLs with leading/trailing spaces/newlines used to pass validation but fail to connect; `sync_to_shared` now applies the same `trim_text_fields` as Save, with a regression test.
- Dependency/dead-code audit: all 23 direct dependencies (and Windows features) are in use; clippy on production and all targets reports zero warnings; new tests cover clear-all interaction, 580/520 layout alignment, inline unpair confirmation, brand names and credential trimming.

### Download
- `BBVoxi-1.9.1.exe`
  - Size: 11,011,072 bytes (local build)
  - SHA-256: `06A214F005F34CC8130A51CD64D014AE84EDDD44CF4BD22ABABF2A9D0D94F04C`

### Known limitations
- Manual GUI verification was not performed; new summary cells, clear buttons and Device Sync layout should be visually checked on a real machine.
- Previous versions did not record per-message counts/characters; total recognitions and characters accumulate from v1.9.1.
- 10-minute time buckets: Day/Week/Month boundaries may over-count by less than 10 minutes.
- Cost is only an estimate from user-entered hourly prices; provider minimum billing, per-request fees and connection-time billing are not included — official bills prevail.
- No ASR protocol changes and no live API regression was run.

### Upgrade
1. Quit the old BBVoxi from the tray menu.
2. Run `BBVoxi-1.9.1.exe` (replace the old file).
3. Config version remains 3: existing API keys, hotkey, overlay, theme, history, performance stats, P2P pairings and WebDAV settings are kept. The bottom-right corner should show `v1.9.1`.

Full details: [Release Notes (Chinese)](docs/RELEASE_v1.9.1.md) | [Version Summary (Chinese)](docs/v1.9.1-版本简介.md) | [Implementation Report (Chinese)](docs/性能统计与设备互联界面优化实现报告-v1.9.1.md) | [Version History (Chinese)](docs/版本历史.md)
