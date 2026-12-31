# BBVoxi v1.11.0 Release Notes

## In one sentence

Added support for Alibaba Cloud Model Studio's `qwen-audio-4-asr-streaming` real-time ASR model with text-polishing level/prompt controls (strictly mutually exclusive), and separated the WebSocket endpoints for Qwen 3.1 and Qwen 4.0 so switching models never overwrites either URL.

## What's new

### 1. Qwen 4.0 streaming model support

- Added **`qwen-audio-4-asr-streaming`** to the Qwen model dropdown while keeping `qwen-audio-3.1-asr-flash-streaming` as the default so existing users keep their current model and billing.
- Aligned protocol handling with official Model Studio docs:
  - Explicitly sends `intermediate_result_enabled` (bound to Live Typing), preventing the silent loss of partial results caused by 4.0's `false` default.
  - Enables `disfluency_removal_enabled`, `vad_model`, `keep_dialect`, and `input.context` / `continue-task` for 4.0 streaming.
  - Excludes non-streaming HTTP model IDs (`qwen-audio-4-asr`).

### 2. Text-polishing tuning (`smooth_level` & `smooth_prompt`)

- Added `options.qwen_smooth_level` (`0` = server default / omitted, `1–4` = preset levels) and `options.qwen_smooth_prompt` (one-sentence custom instruction), backwards compatible via `#[serde(default)]`.
- Enforces official mutual exclusion in both the protocol layer and UI: when `smooth_prompt` is non-blank, the level dropdown shows overridden and only `smooth_prompt` is sent (never both).

### 3. Separate endpoints for Qwen 3.1 vs Qwen 4.0

- Kept `base_url` defaulting to `wss://dashscope.aliyuncs.com/api-ws/v1/inference` for both Qwen 3.1 models and legacy/custom models.
- Added an independent `base_url_v4` field (blank by default) for `qwen-audio-4-asr-streaming`, where users enter their workspace-specific domain (e.g. `wss://{WorkspaceId}.cn-beijing.maas.aliyuncs.com/api-ws/v1/inference`).
- Blocks readiness when `base_url_v4` is blank, warns clearly if `dashscope.aliyuncs.com` is entered for 4.0 (case-insensitive exact-host check, fixed during review), masks `base_url_v4` in `Provider::secrets()`, and updates `request_spec()` and `QwenIdentity` to follow `active_url()`.

## Verification

- `rustfmt` on the 5 modified Rust files: clean
- `cargo clippy --all-targets --locked -- -D warnings`: zero warnings
- Main app `cargo test --locked --quiet`: **800 passed / 0 failed / 21 ignored** (real `%APPDATA%\BBVoxi\config.json` unchanged)
- Local build artifacts (Inno Setup 6.7.3):
  - Portable `dist\BBVoxi.exe`: **11,755,008 bytes**, SHA-256 `F1CB2D10B0E2D0403617BC5AAC4DA9AD4817308F1DB30FE64A09DD2C98BE5D13`
  - Installer `dist\BBVoxi-Setup.exe`: **6,054,895 bytes**, SHA-256 `6342B22972B09485F721A3B0F001A6F6302CAEAD0B0A8D4395EED449D6FA7A59` (PE `1.11.0`)
- GitHub Release assets built by Actions (Rust 1.92.0) carry their own `sha256` digest used by auto-update.

## Compatibility

- Config version remains 3, `perf.json` version 4, `history.json` unchanged, 24 direct dependencies unchanged, AI Translator plugin remains `1.0.1` (untouched); `%APPDATA%\BBVoxi\` user data is preserved across upgrades and uninstalls.
- Clients on 1.10.3–1.10.7 can auto-update directly; clients on 1.10.2 or earlier should download manually.
- Per automation boundaries, no real GUI, install/uninstall, microphone, or SendInput tests were executed; binaries are unsigned. Invitation-only `speaker_diarization_enabled` is intentionally excluded.

> See `docs/v1.11.0-版本简介.md`, `docs/RELEASE_v1.11.0.md`, `docs/千问4.0流式模型接入与双地址隔离实现报告-v1.11.0.md`, and `docs/版本历史.md`.
