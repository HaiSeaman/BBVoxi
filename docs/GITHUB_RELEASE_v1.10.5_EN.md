# BBVoxi v1.10.5 Release Notes

## In one sentence

BBVoxi now ships two editions from one version and one GitHub Release: portable `BBVoxi.exe` and Windows installer `BBVoxi-Setup.exe`. The app detects its own edition, downloads only the matching asset, enforces SHA-256 verification, and upgrades the installed edition safely without touching user data.

## What's new

### 1. Dual-edition releases: portable and Windows installer

- Every release provides two fixed asset names:
  - **`BBVoxi.exe`** — portable single executable; run it from any writable folder;
  - **`BBVoxi-Setup.exe`** — Windows installer built with Inno Setup 6; installs per-user to `%LOCALAPPDATA%\Programs\BBVoxi` by default with no administrator privileges required, creates a Start Menu shortcut and an optional desktop shortcut.
- Both editions share the same Rust binary, version number, GitHub Release notes, and `%APPDATA%\BBVoxi\` user data directory, so switching between them loses no settings.

### 2. Reliable edition detection and asset selection

- The installer writes a marker file `BBVoxi.install` next to the executable. BBVoxi detects its edition solely by the presence of that marker — no path-string guessing, no admin privileges, no changes to the user data directory. Existing portable installations have no marker and remain portable.
- **Portable auto-update**: selects only `BBVoxi.exe` (with legacy `BBVoxi-<version>.exe` and single-exe fallbacks), downloads next to the executable, verifies SHA-256, atomically backs up to `BBVoxi.bak.exe`, uses `self-replace`, starts the new process with `--updated --settings`, and keeps the 500 ms liveness check and rollback. It never picks the installer.
- **Installed auto-update**: selects only `BBVoxi-Setup.exe`; if missing it shows a clear Chinese error and never falls back to the portable executable. Downloads to `%TEMP%\BBVoxi\`, enforces SHA-256, never calls `self-replace`, and never writes into the install directory / Program Files.
- Update dialogs and status lines adapt to the detected edition automatically; users never pick an edition manually. Failures show clear Chinese messages and a manual-download button.

### 3. Safe overwrite upgrade for the installed edition

- Clicking restart in the UI only records a restart request. The main process re-checks for active recording/recognition and unsaved changes before exiting; if blocked, the "Update ready" dialog is restored and no waiting installer process is left behind. Duplicate installer launches are not possible.
- The main process launches the silent installer (`/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /SP- /UPDATEMODE=1 /RESTARTAPP=1 /OLDPID=<old pid>`). If launching fails, the old app keeps running and shows a Chinese error.
- After a successful launch, the main process flushes persistence, shuts down P2P/WebDAV/plugins, drops the tray icon, and exits.
- The installer waits for the old process object to actually exit and the single-instance mutex to be released, then retries until the old EXE is writable (up to 15 s). Timeout aborts safely without force-closing the old app or modifying files.
- Before overwriting, the old EXE is atomically backed up to `BBVoxi.exe.rollback` (backup failure aborts the install). On success the backup is removed; on failure the old EXE is restored, and the backup is kept if restore fails.
- After installation, the new version is started via `[Run]` with `--updated --settings` (so it acquires the single-instance lock and does not merely wake the old instance). Temporary installers are cleaned up on next start when locked.
- Custom install directories and the `{app}\plugins` program-plugin directory are preserved across upgrades.

### 4. User data and uninstall behavior

- API keys, WebDAV settings, history, performance statistics, P2P identity/peers, plugin user configs, and logs remain in `%APPDATA%\BBVoxi\`; install/upgrade/uninstall never delete or overwrite them.
- Uninstall removes only program files, the install marker, shortcuts, `{app}\plugins` program plugins, and rollback leftovers; the HKCU Run autostart entry is removed only when it points to the current install directory. `%APPDATA%\BBVoxi\` is never removed.
- Config version remains 3, `perf.json` version 4, `history.json` format unchanged; ASR protocols unchanged; plugin API `api_version = 1` and AI Translator 1.0.1 unchanged; direct dependencies remain 24 (no additions/removals).

### 5. Review fixes

- Three review rounds fixed installer backup/rollback error handling, old-process exit and writable-EXE waits, and installer launch / main-exit ordering races. The final read-only acceptance round found no remaining P0/P1 issues.
- `src/clipboard_sync/shared_echo.rs` only extracts a pure helper to isolate a flaky parallel test; production clipboard echo suppression behavior is unchanged.

## Verification

- `cargo test --locked`: **786 passed / 0 failed / 21 ignored**
- `cargo clippy --all-targets --locked -- -D warnings`: zero warnings
- `rustfmt --check` on modified Rust files: passed
- `cargo build --release --locked`: passed; local `dist\BBVoxi.exe` **11,659,776 bytes**, SHA-256 `82D117BC7FB27E16AE63E41A8986B2BC16D3D6FE4088DCDC491383A8017AC0E8`
- Inno Setup 6.7.3 compile of `installer\BBVoxi.iss /DAppVersion=1.10.5`: passed; local `dist\BBVoxi-Setup.exe` **6,038,576 bytes**, SHA-256 `A6CFBD7FB3D07443A04181A9DF2599A9D0178A0A56C61AB4DE130E610A583FE8`

## Compatibility and upgrade

- Auto-update: existing 1.10.3/1.10.4 portable clients can update directly to 1.10.5; clients at **1.10.2 or earlier** rely on the single-EXE fallback and need a manual download for dual-asset releases.
- Portable manual upgrade: quit the old version from the tray, then run the new `BBVoxi.exe`; the bottom-right label should read `v1.10.5`.
- Installed edition: run `BBVoxi-Setup.exe` (per-user, no admin required; preserves the previous install directory); the bottom-right label should read `v1.10.5`.
- All existing API keys, history, performance statistics, shortcuts/gestures, themes, P2P/WebDAV settings, and plugin configs are preserved.

## Known limitations

- Per project automation boundaries, no real desktop GUI, real install/overwrite/uninstall, microphone, or SendInput acceptance tests were run; the new Inno Setup Win32 calls are compile- and statically-verified and should be validated on a real desktop when releasing.
- Silent internal installer failures may not show a dialog (the old EXE remains/rollback is kept); power loss or forced termination during installation may leave `.rollback` for manual recovery or next-install cleanup; temporary installers may remain until next launch when locked.
- No code signing; Windows may show an unknown publisher prompt.

> See `docs/v1.10.5-版本简介.md`, `docs/RELEASE_v1.10.5.md`, `docs/双版本更新系统实现与审查报告-v1.10.5.md`, and `docs/版本历史.md`.
