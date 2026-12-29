# BBVoxi v1.10.6 Release Notes

## In one sentence

P0 + P1 UI polish and bug fixes: upgraded v2 palettes across all five themes (fixing color collisions, surface luminance inversion, and muddy tint blending), Windows 11 theme-matched title bars, centered action buttons and higher-contrast toggles, elevated card frames and clearer button hierarchy across all 10 modals, Chinese plugin permission/capability labels, plaintext API key warning for cloud restore, and four source-level UI bug fixes in the AI Translator plugin.

> The top-left rainbow V-microphone logo, 6-tab structure and card placement, 15px KPI typography and cumulative labels, recording overlay pill, and all ASR/sync/backup/update logic remain unchanged.

## What's new

### 1. v2 theme palettes and Windows 11 title bar sync

- Added explicit `ok_bg`, `warn_bg`, `danger_bg`, and `toggle_off` tokens: the top-right status pill and bottom status line now use clean semantic tints (eliminating the muddy blended warning pill in Light purple); granted permission chips use `ok_bg`.
- Fixed accent/semantic collisions: Light Green uses a spruce-teal accent (`ΔE ≥ 44.9` vs success green) and Beige deepens its coffee-brown accent (`ΔE ≥ 31.8` vs warning).
- Fixed surface luminance inversion on Light Blue, Beige, and Light Green so all light themes satisfy `card > bg > field` (Dark: `field > card > bg`). All enabled text/pill pairs are `≥ 5.25:1`, disabled field text (at `0.65` alpha) is `≥ 4.67:1`, borders are `≥ 1.45`, and OFF toggle knob-vs-track contrast is `≥ 3.04:1`.
- On Windows 11 (Build 22000+), the native title bar color and text follow all five theme palettes (`DWMWA_CAPTION_COLOR` / `DWMWA_TEXT_COLOR`); Windows 10 ignores them gracefully.

### 2. Controls, tabs, modals, and empty state

- Centered button text inside `top_down(Align::Min)` containers, fixing the 7px left offset on "清空" / "刷新"; disabled soft danger buttons now render opaque neutral `field` + `muted` text.
- Updated OFF toggle tracks to `toggle_off` with crisp white knobs on light themes and soft `#E4E1F0` knobs on dark mode.
- Increased active/inactive tab height (`30 → 32px`) and lowered the selected indicator line for better breathing room below CJK glyphs; unified corner radii to `12 / 8 / 6 / pill`.
- Added elevated `modal_frame` (`card` surface + soft shadow) to all 10 modals; demoted "立刻重启" to secondary when unsaved changes exist; switched "不保存" in the close prompt to `soft_danger_button`; mapped plugin enable/install dialogs to existing Chinese capability/permission labels; converted import and cloud-restore summaries to two-column grids and added a plaintext API key warning to cloud restore when keys are present.
- Added a recessed empty-state card with clock icon for empty history (virtual scrolling for non-empty lists is unchanged).

### 3. AI Translator plugin source bug fixes (plugin version remains 1.0.1)

- Fixed `close_confirm_modal` and `reset_confirm_modal` immediately closing on frame 1 when no button was clicked.
- Fixed `toggle_row` so the entire row is clickable with a pointing hand cursor.
- Fixed `warn_fg_color` (`danger → warn`) and added `Proportional` fallback to the bold font family.
- Note: only main-app `BBVoxi.exe` and `BBVoxi-Setup.exe` are uploaded for `1.10.6`; plugin `1.0.1` distribution artifacts were not rebuilt.

## Verification

- `rustfmt --check` on modified Rust files: passed
- `cargo clippy --all-targets --locked -- -D warnings` (main app and plugin): zero warnings
- Main app `cargo test --locked`: **793 passed / 0 failed / 21 ignored**
- AI Translator plugin `cargo test --locked`: **87 passed / 0 failed / 1 ignored**
- Local build artifacts:
  - Portable `dist\BBVoxi.exe`: **11,679,232 bytes**, SHA-256 `7D5A47959E2EED895ACB01CF5B1B13F96F6B1F6309271ABFE53EBBFDAF556182`
  - Installer `dist\BBVoxi-Setup.exe`: **6,043,452 bytes**, SHA-256 `3E3D06B4ED23C409D7D41F6C10C4D91C05751486110D74CDFFD8AF1F222ABE12`
- GitHub Release assets built by Actions (Rust 1.92.0) carry their own `sha256` digest used by auto-update.

## Compatibility

- Config version remains 3, `perf.json` version 4, `history.json` unchanged, 24 direct dependencies unchanged; `%APPDATA%\BBVoxi\` user data is preserved across upgrades and uninstalls.
- Clients on 1.10.3 / 1.10.4 / 1.10.5 can auto-update directly; clients on 1.10.2 or earlier should download manually.
- Per automation boundaries, no real GUI, install/uninstall, microphone, or SendInput tests were executed; binaries are unsigned.

> See `docs/v1.10.6-版本简介.md`, `docs/RELEASE_v1.10.6.md`, `docs/UI精修与插件Bug修复实现报告-v1.10.6.md`, and `docs/版本历史.md`.
