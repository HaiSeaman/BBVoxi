# BBVoxi v1.10.7 Release Notes

## In one sentence

Fixed a critical bug where API keys and WebDAV settings appeared wiped after installing new releases (caused by a UI unit test clicking the real "Save" button against `%APPDATA%\BBVoxi\config.json`, not the installer), added hard test-directory isolation, and introduced rolling `config.prev.json` credential backups before overwrites.

## What's fixed and improved

### 1. Root-cause fix and hard test isolation

- Confirmed `installer/BBVoxi.iss` never touches `%APPDATA%\BBVoxi`. The real culprit was `price_entered_in_input_persists_and_shows_after_restart` (added in v1.10.2), which created `SettingsApp` with `Config::default()`, redirected only `perf.json`, and clicked the bottom "Save" button—overwriting the real `config.json`.
- Added `if cfg!(test)` panics to `storage::data_dir()` and `backup::default_path()` (zero extra warnings) so unit tests can never touch the real user data or program directory.
- Added `config_path` injection to `SettingsApp` and routed all 10 config save sites (including `config.before-import.json`, overlay quick-saves, theme, plugin voice hotkey/toggle, and `save`) through a single helper; fixed affected tests and added 4 regression tests.

### 2. Rolling credential snapshot protection (`config.prev.json`)

- Before overwriting the main `config.json`, if the existing file holds any non-empty ASR credentials or WebDAV fields and any plaintext credential/URL/username/remote path changes or `password_enc` drops from non-empty to empty (avoiding false triggers from DPAPI random salts), `Config::save_to` atomically writes the raw previous file to `config.prev.json`.
- If backing up fails when credentials/WebDAV would be cleared, the overwrite is aborted to protect the original file.
- `load_from` logs a recovery hint when loading an empty main `config.json` alongside an existing `config.prev.json`.

### 3. Backup location tooltip

- Added hover tooltips on the Export/Import buttons noting that `bbvoxi-backup.json` lives in the program directory (`LocalAppData\Programs\BBVoxi\` for installed builds) without changing layout height.

## Verification

- `rustfmt --check` on the 4 modified Rust files: passed
- `cargo clippy --all-targets --locked -- -D warnings`: zero warnings
- Main app `cargo test --locked --quiet`: **797 passed / 0 failed / 21 ignored** (zero warnings; real `%APPDATA%\BBVoxi\config.json` SHA-256 and mtime confirmed unchanged)
- Local build artifacts (Inno Setup 6.7.3):
  - Portable `dist\BBVoxi.exe`: **11,740,160 bytes**, SHA-256 `B492CF0CE80321282290B5DF2575B6CF0B5F2D642B3EFD8024AFF075270CA1ED`
  - Installer `dist\BBVoxi-Setup.exe`: **6,052,647 bytes**, SHA-256 `E7416A90695CA33BCC7955F9C92177D38F8F1056AEE11119F3AD237BCCA2933E` (PE `1.10.7`)
- GitHub Release assets built by Actions (Rust 1.92.0) carry their own `sha256` digest used by auto-update.

## Compatibility

- Config version remains 3, `perf.json` version 4, `history.json` unchanged, 24 direct dependencies unchanged, AI Translator plugin remains `1.0.1` (untouched); `%APPDATA%\BBVoxi\` user data is preserved across upgrades and uninstalls.
- Clients on 1.10.3 / 1.10.4 / 1.10.5 / 1.10.6 can auto-update directly; clients on 1.10.2 or earlier should download manually.
- Per automation boundaries, no real GUI, install/uninstall, microphone, or SendInput tests were executed; binaries are unsigned.

> See `docs/v1.10.7-版本简介.md`, `docs/RELEASE_v1.10.7.md`, `docs/配置丢失根因审查与修复报告-v1.10.7.md`, and `docs/版本历史.md`.
