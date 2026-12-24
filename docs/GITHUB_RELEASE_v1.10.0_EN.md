# BBVoxi v1.10.0 Release Notes

BBVoxi is a Windows push-to-talk voice input method: hold the hotkey, speak, release — the recognized text is typed into the active window.

## Highlights

### 1. Fixed random Chinese / English output on normal voice input

- **Root cause**: in earlier builds, enabling a plugin's "process recognition result" switch intercepted the final text of *every* voice session, including normal `Ctrl + Win` dictation. The AI translator returned English on success and the host fell back to the original Chinese on failure/timeout, so the same hotkey alternated between Chinese and English.
- **Fix**: the input mode is fixed when the session is created (`Normal` / `Plugin`) and never changes mid-session. Normal voice input never calls any business plugin and always outputs the raw recognition text; only the plugin voice hotkey hands the text to the selected plugin. The old global "process recognition result" switch has been removed.

### 2. Generic, customizable plugin voice hotkey (default `Win + Alt`)

- Configured in **Plugin Manager → Installed Plugins → Details → Plugin Voice Input** (not in System Settings and not in the translator's own settings window). It is not bound to any plugin ID.
- Enable/disable toggle, current hotkey keycaps with Default/Custom badge, **Change Hotkey** (press new combo → shows detected combo and validation → Confirm to save & apply immediately / Cancel), **Restore Default** (`Win + Alt`), and a **Current text-processing plugin** dropdown (only plugins with `text_transform` that are enabled and authorized; single active plugin, no chaining).
- Recording a hotkey pauses the global keyboard hook so it never starts voice input. Conflicts with the normal hotkey (order-independent), invalid combos, Windows-reserved combos (`Win+L`, `Ctrl+Alt+Delete`) and common system combos (`Win+E`, `Win+Alt+R`, ...) are rejected while keeping the previous setting; write failures roll back; settings persist across restarts. The UI honestly notes that system-level conflicts cannot all be detected.
- While a plugin is processing, the status pill / tray / overlay show the generic "插件处理中" (never "翻译中"). Plugin-voice overlay dots are slightly blue-violet; the normal overlay look is unchanged. Plugin failure/timeout falls back to original text; `Esc` cancels and outputs nothing; with no usable plugin a clear prompt is shown and the app never silently falls back to normal voice input.

### 3. Plugin system (general availability)

- Out-of-process plugins over NDJSON stdio (`api_version = 1`) with Windows Job Object cleanup, least-privilege authorization (`receive_events`, `read_input_text`, `return_text`, `own_config`), on-demand launch with idle auto-exit, a Plugin Manager page (enable/disable/details/start/stop/health check/install local plugin/uninstall/open config dir/refresh).
- Protocol, manifest fields and permission whitelist are unchanged; existing plugins need no recompile.

### 4. First official business plugin: AI Translator (`bbvoxi-ai-translator` 1.0.0)

- Separate Cargo project (`plugin.exe` + `settings.exe`), **not bundled inside the main exe**; install it from Plugin Manager via "Install local plugin" pointing to `dist\plugins\bbvoxi-ai-translator`, enable & authorize, then select it in Details → "Current text-processing plugin" and use `Win + Alt`.
- OpenAI Chat Completions compatible API; 12 built-in target languages + custom; 3 modes (fixed / smart bidirectional / smart detect); 5 styles + custom prompt; glossary; connection test; standalone translation test; API key protected with Windows DPAPI and never logged; failure/timeout/cancel always keeps the original text.
- Independent settings window (light/dark theme following system, 125%/150% DPI, unsaved-changes close confirmation, single instance).

## Verification

- `cargo test --bin bbvoxi`: **660 passed / 0 failed / 14 ignored**
- `cargo test --release --bin bbvoxi -- --ignored ai_translator`: **2 passed**
- AI Translator plugin project: 46 unit + 19 mock-API integration + 9 protocol E2E tests passed
- `cargo clippy --bin bbvoxi --all-targets -- -D warnings`: clean; `cargo fmt`: clean
- Release asset: `BBVoxi-1.10.0.exe`, 11,526,144 bytes, SHA-256 `1C8F4DA58F1E0DE1B30E150B6B94375E8E5586E6E2DF16E1BE14005A50389EB4`

## Compatibility & Upgrade

- Config version stays 3; existing credentials, history, perf stats, P2P/WebDAV settings are preserved. `config.json` gains `plugin_voice` defaults (`enabled=true`, `hotkey="win+alt"`).
- ASR protocols/parameters for Qwen / Doubao / Hunyuan (Tencent Cloud) are unchanged; `perf.json` stays v4; direct dependencies stay at 23.
- After upgrading, normal `Ctrl + Win` outputs raw text only; use the plugin voice hotkey (`Win + Alt` by default) for AI translation.
- Quit the old BBVoxi from the tray first, then run `BBVoxi-1.10.0.exe`; the bottom-right version label should show `v1.10.0`.

## Known Limitations

- No hands-on real-device click-through was performed for this release (hotkey recording feel, real `Win+Alt+*` system conflicts, real microphone/ASR rapid alternation, real translation API latency, 125%/150% DPI details page).
- No live test against a real translation API key was performed; compatibility is validated against the OpenAI Chat Completions format with local mock servers. Use "Test Connection" / "Translation Test" in the settings window for real providers.
- System-level hotkey conflicts cannot be exhaustively detected; only one active text-processing plugin is supported (no chaining).

> See `docs/v1.10.0-版本简介.md`, `docs/RELEASE_v1.10.0.md`, `docs/插件语音输入与自定义快捷键实现报告.md` and `docs/插件系统开发文档.md` for full details.
