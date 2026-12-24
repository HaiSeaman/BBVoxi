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

### 4. First official business plugin: AI Translator (`bbvoxi-ai-translator` 1.0.1)

- Separate Cargo project (`plugin.exe` + `settings.exe`), **not bundled inside the main exe**; install it from Plugin Manager via "Install local plugin" pointing to `dist\plugins\bbvoxi-ai-translator` (or the extracted `bbvoxi-ai-translator-1.0.1.zip`), enable & authorize, then select it in Details → "Current text-processing plugin" and use `Win + Alt`.
- **New "Force disable AI thinking" toggle (ON by default)**: Settings → API Service → directly below Model Name. Sends provider-appropriate thinking-off parameters based on the API base URL (DashScope/Qwen `enable_thinking:false`; local/LAN vLLM/SGLang/llama.cpp/LM Studio combined `enable_thinking:false` + `chat_template_kwargs`; Ollama `reasoning_effort:"none"` + `think:false`; OpenRouter `reasoning_effort:"none"`; Volcengine Ark/Zhipu `thinking:{"type":"disabled"}`). When a server explicitly rejects a parameter (400/422), the plugin falls back to the next style and caches the working style; if all are rejected it still translates with a plain request; `<think>…</think>` blocks are stripped from output; "Test Connection" shows a yellow warning when thinking content is still returned.
- **New LAN API address support**: URLs such as `http://192.168.1.8:17864/v1` are accepted for validation, saving, connection test and translation. Allows loopback, private IPv4 (`10.x`, `172.16–31.x`, `192.168.x`, `169.254.x`, `100.64–127.x`), IPv6 ULA/link-local, `.local`/`.lan` internal domains and single-label LAN hostnames; public hosts still require `https://`; plain `http://` is intended for trusted LANs only and transmits the API key in cleartext (the UI warns about this).
- Existing capabilities unchanged: OpenAI Chat Completions compatible API; 12 built-in target languages + custom; 3 modes (fixed / smart bidirectional / smart detect); 5 styles + custom prompt; glossary; connection test; standalone translation test; API key protected with Windows DPAPI and never logged; failure/timeout/cancel always keeps the original text.
- Independent settings window (light/dark theme following system, 125%/150% DPI, unsaved-changes close confirmation, single instance).

### 5. Plugin Manager page layout refinement

- **"插件管理" card**: equal-width action buttons, right-aligned vertically centered summary (wraps on narrow windows), the purple notice is now a soft rounded banner, consistent spacing.
- **"已安装插件" card**: name/version left and status pill right; metadata in a two-column aligned key/value grid (muted keys, body-color values, ellipsis with hover tooltip); capabilities/events/permissions shown in Chinese; permissions as green/gray chips with "已全部授予 / 尚未授权 / 已授予 n/m"; action buttons grouped in two rows (state operations equal-width in row one; settings/config directory left and danger "卸载…" right in row two); thin divider between info and actions.

### 6. Commit message convention & release synchronization

- Commit message subject now contains only the version number (e.g. `1.10.0`), with details moved to the commit body; regular fix/feature commits also use the current target version number as their first line, so the GitHub repository file list only displays clean version numbers.
- `main` is aligned with the `1.10.0` tag / GitHub Release; the release asset is replaced with the freshly built `BBVoxi-1.10.0.exe` and also includes `bbvoxi-ai-translator-1.0.1.zip`.

## Verification

- `cargo test --locked` (main app): **661 passed / 0 failed / 14 ignored**
- `cargo test --release --bin bbvoxi -- --ignored ai_translator`: **2 passed**
- AI Translator plugin project: 53 unit + 23 mock-API integration + 9 protocol E2E = **85 passed** (1 perf probe ignored)
- `cargo clippy --all-targets --locked -- -D warnings` on both main app and plugin: clean; `cargo fmt`: clean
- Release asset: `BBVoxi-1.10.0.exe`, 11,537,920 bytes, SHA-256 `EB3B19920128979B86A91FD0658D45E12250D8B68AC69770D3EF0C321B63CE98`
- Plugin 1.0.1: `plugin.exe` 1,861,632 bytes, `settings.exe` 7,848,448 bytes; package `bbvoxi-ai-translator-1.0.1.zip`

## Compatibility & Upgrade

- Config version stays 3; existing credentials, history, perf stats, P2P/WebDAV settings are preserved. `config.json` gains `plugin_voice` defaults (`enabled=true`, `hotkey="win+alt"`).
- ASR protocols/parameters for Qwen / Doubao / Hunyuan (Tencent Cloud) are unchanged; `perf.json` stays v4; direct dependencies stay at 23.
- AI Translator plugin config version stays 1 and gains `api.disable_thinking` (default on; old configs automatically treated as on); plugin version is now 1.0.1 with host protocol `api_version = 1` unchanged.
- After upgrading, normal `Ctrl + Win` outputs raw text only; use the plugin voice hotkey (`Win + Alt` by default) for AI translation. Reinstall/overwrite the old plugin with 1.0.1.
- Quit the old BBVoxi from the tray first, then run `BBVoxi-1.10.0.exe`; the bottom-right version label should show `v1.10.0`.

## Known Limitations

- No hands-on real-device click-through was performed for this release (hotkey recording feel, real `Win+Alt+*` system conflicts, real microphone/ASR rapid alternation, real translation API latency, 125%/150% DPI details page).
- No live test against a real translation API key or the real LAN server `192.168.1.8:17864` was performed; compatibility is validated against the OpenAI Chat Completions format with local mock servers. Use "Test Connection" / "Translation Test" in the settings window for real providers.
- Forcing thinking off depends on the provider honoring the parameters; thinking-only models or servers ignoring these fields cannot be forced off by the client — the yellow Test Connection warning helps detect this; switch to a non-thinking model if needed.
- LAN `http://` is for trusted LANs only and sends the key in cleartext; system-level hotkey conflicts cannot be exhaustively detected; only one active text-processing plugin is supported (no chaining).

> See `docs/v1.10.0-版本简介.md`, `docs/RELEASE_v1.10.0.md`, `docs/插件语音输入与自定义快捷键实现报告.md` and `docs/插件系统开发文档.md` for full details.
