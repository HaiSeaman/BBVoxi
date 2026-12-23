# BBVoxi v1.8.2 Release Notes (English)

## BBVoxi v1.8.2 — Clean "Purple Mist" UI Refinement: Real Bold Typography, Card Grouping, "General Settings" Rename, and Full-Width Equal WebDAV Action Buttons

Release date: 2026-12-24　|　Windows 10 1809+ / 11 (x86_64)　|　GPL-3.0-or-later

BBVoxi is a push-to-talk Windows voice input tool: hold the hotkey, speak, release, and the recognized text is typed into the active window. v1.8.2 keeps all speech recognition and clipboard sync protocols unchanged and focuses on a visual/structural UI refinement, fixes the large empty area to the right of the WebDAV action buttons, and ships a full-codebase review with deduplication and robustness fixes.

### Highlights

#### 1. "Clean Purple Mist" visual refinement
- **Unified palette**: one primary purple (light `#5B21B6` / dark `#7A50EE`) + neutral grays + status colors only. Removed the tri-color gradient under the tabs and the colored circular badges in the stats pill; stats are now plain text (`duration | count | words`) with thin separators.
- **True bold typography**: loads Windows built-in Segoe UI / Segoe UI Bold / Microsoft YaHei regular & bold and registers a real bold font family. Brand name, card titles, row titles, selected tab, primary buttons and status pill now use real bold (egui's `.strong()` only changes color, which made the old UI look flat).
- **Shorter helper texts**: each row description is trimmed to one short sentence; full explanations moved to hover tooltips.
- **Visible scrollbar**: a slim 6px rounded lilac scrollbar (faint at rest, darker on hover) replaces the hidden one.
- **Dark title bar**: the native Windows title bar follows the dark theme (Windows 10 20H1+ / Windows 11).

#### 2. Clearer page structure
- Renamed the third tab **[通用] → [通用设置] (General Settings)**.
- Every page is split into **titled independent cards** (15px bold title + one-line muted description, 12px gaps):
  - Speech Service: Speech Service / Personal Dictionary / History;
  - Recognition Options: Common Recognition / Provider-specific settings (Qwen / Doubao / Tencent Cloud, changes with provider) / Config Backup;
  - General Settings: Recording Overlay / Hotkey & Devices / Startup & Appearance;
  - Device Link: LAN Device Link / WebDAV Cloud Sync.
- **Default window width 580 → 640** (minimum stays 520, still freely resizable).
- WebDAV card's **"Test Connection / Sync Now / Save Config" buttons now split the full content width equally into three** — flush with both edges, no more big empty gap on the right; reflows on resize.

#### 3. Full-codebase review & dedup fixes
- Merged the two nearly identical Windows clipboard listener implementations (P2P & WebDAV, ~200 duplicated lines) into one shared module; behavior unchanged.
- Unified corrupted-file backup naming (config/history/stats) through one storage helper and hardened the exhausted-slot fallback so the oldest backup is never overwritten.
- Deduplicated the WebDAV SHA-256 helper.
- Config save / backup import now trims leading/trailing whitespace from all three providers' API keys (previously a pasted key with spaces/newlines passed validation but failed auth).
- Prevented a potential egui panic when no Chinese system font is available (HUD font family no longer references a missing font).
- Verified all 23 direct dependencies are actually used; no dead code.

### Download
- `BBVoxi-1.8.2.exe`
  - Size: 10,819,072 bytes
  - SHA-256: `F867CC51C34CD6D8012505230C3F4ACFD57651862F31CAE004A0322ADCA15076`

### Known limitations
- Manual GUI verification was not performed by the developer; font weights, card spacing and the dark title bar should be judged on a real machine.
- Real bold relies on built-in Segoe UI Bold / Microsoft YaHei Bold; older systems may fall back to regular weight. Dark title bar requires Windows 10 20H1+ / Windows 11.
- No ASR protocol changes and no live API regression was run. The clipboard listener merge is covered by automated tests; a real phone sync test is still recommended.

### Upgrade
1. Quit the old BBVoxi from the tray menu.
2. Run `BBVoxi-1.8.2.exe` (replace the old file).
3. Config version remains 3: all API keys, hotkey, overlay, theme, history, stats, P2P pairings and WebDAV settings are kept. The bottom-right corner should show `v1.8.2`.
