# GitHub Release copy-paste · v1.7.0 (English)

## Release title

```
BBVoxi 1.7.0 — Real-time Tencent Hy-ASR, Qwen context prompts and pickup mode, Doubao hotword fixes
```

## Release body

```markdown
**BBVoxi 1.7.0** is a speech-recognition upgrade: Tencent Cloud now streams text while you speak, Qwen gains history-based context prompts and pickup-mode control, Doubao hotwords work again, and another round of audit fixes is included.

## Highlights

### 1. Tencent Cloud: real-time Hy-ASR streaming
- Uses Tencent's official realtime WebSocket API: 16 kHz mono PCM is uploaded while recording and text appears while speaking; release sends the end command and waits for the final result.
- Voice Service panel asks for **AppID / SecretID / SecretKey** from the speech-recognition console (not a TokenHub API Key); the engine is fixed to **`Hy-ASR`**.
- Fixes the live 4001 error `Not support [engine_model_type: hy-asr-3.0]`: `hy-asr-3.0` is the TokenHub sync model name, while the realtime engine is `Hy-ASR`. Legacy values in old configs/backups are normalized automatically.
- Realtime typing and hotword enhancement are restored for Tencent. A single session is limited to 5 minutes; the app safely finishes at 290 seconds.

### 2. Qwen: context prompt, pickup mode and parameter mappings
- New **Context prompt** switch (default off, message model only) + **Take last N** numeric box (default 3, range 1–5): the last N confirmed input texts are sent as user `input_text` context items; newly finalized sentences during recognition update context via `continue-task`; each text is capped at 400 characters (truncated from the end). Greyed out for `streaming`.
- New **Pickup mode** dropdown: near-field `near_meeting_16k` (default) / far-field `far_field_meeting_16k`, mapped to `vad_model`.
- Existing **Live typing** switch maps to `intermediate_result_enabled` (true when on, false when off) for the message model; no duplicate switch.
- Existing **Disfluency removal** switch maps to `disfluency_removal_enabled`, default changed to false, labelled “final results only”.
- Partial results replace the whole sentence by `sentence_id`; `sentence_end=true` replaces that sentence with the final text. Hotwords (`vocabulary`) stay independent from context prompts.

### 3. Doubao fixes
- Hotwords now go to the official `request.corpus.context`; language goes to `audio.language`.
- Two-pass responses keep the partial tail when a definite snapshot changes in the same frame; a retracted tail clears the old preview; English sentence boundaries get a space.

### 4. Audit fixes
- Esc cancels and retracts live preview even while waiting for the final result; half-dead links finish faster.
- Tencent SecretID/SecretKey show/hide buttons have independent IDs and toggle once.
- Invalid language selection is greyed out for Qwen/Tencent; backups and imports keep legacy TokenHub fields and new options.

### 5. Upgrade notes
- Run the new exe, enter the AppID / SecretID / SecretKey from the speech-recognition console, confirm the engine shows `Hy-ASR`, and try “Test recognition (5 s)”. Old TokenHub API Keys cannot authenticate the realtime API.
- An explicitly saved “Disfluency removal = on” is preserved; turn it off once if you want the new default.

### 6. Verification
- Tests: **396 passed / 0 failed / 9 ignored**; `cargo clippy --all-targets -- -D warnings` clean; release build succeeded.
- Asset: `BBVoxi-1.7.0.exe`, 9,241,088 bytes, SHA-256 `32b4ae14ba911e7a829d7b67c7166adc2e512a819d619d50685e7e81c20045a5`.

## Upgrade
- Download `BBVoxi-1.7.0.exe` and replace the old exe; config under `%APPDATA%\BBVoxi` is preserved.
- Or upload the asset to GitHub Releases and use “Check for updates” in older versions.

## Known limitations
Tencent Hy-ASR is limited to 5 minutes per session (client finishes at 290 seconds; no automatic reconnect). Qwen context prompts are enabled for `message` only per request and greyed out for `streaming` (official streaming docs also support it and this can be relaxed later). Enabling context sends the last N confirmed history texts to Alibaba Cloud Model Studio; turn it off or reduce N if undesired. No live API test with maintainer credentials and no manual GUI/microphone acceptance were performed.

**Full notes:** [RELEASE_v1.7.0.md](docs/RELEASE_v1.7.0.md) ｜ [Implementation report (Chinese)](docs/语音识别实时流式与千问上下文升级实现报告-v1.7.0.md)
```
