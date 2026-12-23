# BBVoxi v1.9.0 Release Notes (English)

## BBVoxi v1.9.0 — New "Performance" Tab: Provider/Model Usage & Cost Estimate, Day/Week/Month/All Time Ranges, Per-Provider Recognition Stats, Microphone Diagnostics and Last Failure

Release date: 2026-12-24　|　Windows 10 1809+ / 11 (x86_64)　|　GPL-3.0-or-later

BBVoxi is a push-to-talk Windows voice input tool: hold the hotkey, speak, release, and the recognized text is typed into the active window. v1.9.0 adds a fifth top-level tab, **Performance Stats**, so you can see how long each provider/model was used, roughly how much it cost, how reliable each provider is, whether the microphone is currently healthy, and why the latest recognition failed. Both statistics cards support **Day / Week / Month / All** time ranges, and cost amounts are shown to **three decimal places**. Speech recognition, overlay, P2P and WebDAV sync protocols are unchanged.

### Highlights

#### 1. New "Performance Stats" tab (four cards)
- **Provider Usage & Cost Estimate**: provider dropdown plus four equal-width range buttons (Day / Week / Month / All); per "provider + model" rows show submitted audio duration (excluding connection and wait time), an editable hourly price field (CNY/hour, blank = not set, never treated as free), and estimated cost `audio_ms / 3,600,000 × hourly_price` formatted with **3 decimals** (e.g. `¥0.012`). Four summary cells show range duration, priced/unpriced model counts, and estimated cost (`≥ ¥x.xxx` when some models are unpriced, `—` when none are priced).
- **Recognition Performance**: provider dropdown defaults to the currently active provider (can switch to All or another provider) plus the same Day / Week / Month / All selector; six metrics — total recognition attempts, successes, failures (including empty results and connection failures), success rate, average first response, average final response. **Response-time averages only count successful tasks**; per-provider stats are kept separately.
- **Microphone Status**: idle probing only reads device info and never opens a second capture stream; shows current state (Normal / Not Selected / Unavailable / Start Failed / Capture Error), current microphone, sample rate / channels, and a plain-language diagnosis. While recording it shows a real input level bar and phrase; when idle it honestly says no real-time level is available. A Refresh button re-probes devices and clears stale faults.
- **Last Recognition Failure**: keeps only the latest real failure (new errors overwrite old ones): time, provider, model, sanitized reason, and a plain-language explanation/next step; shows "no failure record" when empty.

#### 2. Day / Week / Month / All time ranges
- **Definitions**: Day = last 24 hours, Week = last 7 days, Month = last 30 days, All = full accumulated total. Each of the two cards chooses independently (default All).
- **Data layout**: historical totals continue to serve "All"; a new **10-minute bucket** detail (kept for the latest 31 days, only buckets with sessions, empty buckets never written) serves Day / Week / Month. Pruning old buckets never reduces "All"; window boundary over-count is at most under 10 minutes.
- **Legacy data**: pre-1.9.0 stats have no timestamps and stay visible only under "All"; Day / Week / Month start accumulating new sessions from this version.

#### 3. Accounting rules & data safety
- Audio duration is derived from actually submitted 16 kHz mono samples ÷ 16; **test recognition counts too**; **Esc cancel** counts submitted duration/cost but neither success nor failure; **empty result counts as failure**; failures before any audio is submitted (credentials / mic / connection) add no usage time.
- New standalone data file `%APPDATA%\BBVoxi\perf.json` (schema version 3) with atomic writes and `.bad` backup on corruption; no audio, transcript text or API keys are stored; failure reasons/explanations are sanitized (secrets, URL signatures/tokens removed).
- Config version stays 3: all existing settings, history, stats, P2P pairings and WebDAV settings are preserved; no direct dependency changes.

#### 4. Full-codebase review fixes
- Fixed missing totals aggregation for "All providers" response-time averages (previously showed `—`).
- Fixed the time-range selector row overflowing the card at the narrowest 520px window (adaptive dropdown width + exact-width four-segment control; verified at 520/580/640 with equal widths, aligned right edges and identical positions across both cards).
- Fixed cancelled sessions with 0 ms audio leaving empty time buckets.
- Removed dead code and clippy warnings, added 49 new tests.

### Download
- `BBVoxi-1.9.0.exe`
  - Size: 10,998,784 bytes (local build)
  - SHA-256: `29B475A012C471957AC25AAB987CCB4A3E7A85F2B9A7144EAA93B212C158C242`

### Known limitations
- Manual GUI verification was not performed by the developer; card layout, range buttons, microphone status and level bar should be judged on a real machine.
- 10-minute bucket granularity: range boundaries may over-count by less than 10 minutes.
- Pre-1.9.0 stats appear only under "All"; Day / Week / Month accumulate from this version.
- Cost is only an estimate from user-entered hourly prices; provider minimum billing, per-request fees and connection-time billing are not included — official bills prevail.
- No ASR protocol changes and no live API regression was run.

### Upgrade
1. Quit the old BBVoxi from the tray menu.
2. Run `BBVoxi-1.9.0.exe` (replace the old file).
3. Config version remains 3: all API keys, hotkey, overlay, theme, history, stats, P2P pairings and WebDAV settings are kept. The bottom-right corner should show `v1.9.0`.
