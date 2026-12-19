# BBVoxi · GitHub Release Copy v1.5.0 (English, copy & paste)

> How to use: copy the whole block in section 2 (without the outer four backticks) into the GitHub Release body.
> Every number below comes from the actual artifact and the real test run.

**Where**: Repository → Releases → **Draft a new release**
**Tag**: `v1.5.0`
**Release title**: use section 1
**Body**: use section 2
**Asset**: upload `dist\BBVoxi-1.5.0.exe` only (the file name must end with `.exe`; the built-in updater only accepts exe assets)

---

## 1. Release title (English)

```text
BBVoxi 1.5.0 — Real model switches: 3 fake toggles removed, 8 official ones added, plus a new Advanced tab
```

---

## 2. Release body (English · copy the whole block)

````markdown
**A push-to-talk voice input method for Windows: hold the hotkey, speak, release — the text lands at the cursor.**

This release is about making the switches tell the truth. Three toggles looked functional but did nothing;
they are now either removed or disabled with an honest explanation. Eight toggles that are actually supported
by the three ASR providers have been wired up, and a fourth tab, **Advanced**, was added.

Unit tests: **258 passing, 0 failing** (up from 239). Page layouts were measured for all three providers.

## Three fake toggles fixed

- **Qwen "auto punctuation"**: the official docs state punctuation is always on and cannot be changed.
  The parameter we used to send, `semantic_punctuation_enabled`, is actually Paraformer's
  *semantic segmentation* switch, not a punctuation switch. We stopped sending it; the toggle is now
  greyed out with the real reason.
- **Qwen intermediate results**: `intermediate_result_enabled` belongs to the short-audio (Message) model.
  The streaming model already returns intermediate results, so the parameter was a no-op. Removed.
- **Qwen "speech smoothing"**: the parameter does not exist in the official streaming docs
  (only in the short-audio docs). The UI now says so; the parameter is temporarily kept pending a
  live test, so we do not delete an effect that might actually work.

The Tencent punctuation row was also corrected: Tencent can only filter the trailing full stop
(`filter_punc`), it cannot disable punctuation as a whole.

## Eight new switches (all from official docs)

| Switch | Qwen | Doubao | Tencent |
|---|---|---|---|
| Number normalization ("nineteen seventy" → "1970") | no official switch (greyed out) | yes | yes |
| Pause threshold (500 / 800 / 1000 / 1500 ms) | yes | yes | — |
| Keep dialect expressions | yes (3.1) | — | — |
| Traditional Chinese output (Mainland / Taiwan / Hong Kong) | — | yes | — |
| First-word acceleration (faster first character, lower accuracy) | — | yes | — |
| Sensitive-word masking (passwords, ID numbers → `*`) | yes (up to 32) | yes | — |
| Filler-word filter strength (partial / strict) | — | — | yes |
| Drop trailing full stop | — | — | yes |

## New "Advanced" tab

- A fourth tab, **Advanced**, groups model-specific switches and shows only what the current provider supports.
- Unsupported items are greyed out **with the official reason written next to them** — no more switches that look usable but do nothing.
- Doubao's "high accuracy" mode moved here too, so the Options tab is back to six rows
  and no longer needs scrolling in a 560 px-tall window.
- Also fixed an old issue: Doubao's Options page used to be 679 px tall, over the one-screen budget
  (the previous layout test only measured Qwen and never caught it).

## Bugs found and fixed during review

- Tencent's filter strength appeared on two pages at once → now only on Advanced.
- Opening the settings page silently modified the config (an out-of-range level was normalized and written back,
  which popped the "unsaved changes" dialog) → now it is only written when you click.
- Tencent's `filter_punc` used to be sent as `=0` unconditionally, pushing a new parameter at older engines →
  now it is sent **only when the switch is on**, so the default request is byte-for-byte the same as before.
- Qwen sensitive-word lists longer than 32 entries were truncated silently → a log line is now written.
- Fixed a stale "default model 3.0" hint (the actual default is 3.1).

## Compatibility and upgrade

- **No config migration**: every new switch defaults to exactly the old behavior; the config version stays 3.
- **Coming from 1.4.1 or earlier**: download `BBVoxi-1.5.0.exe` and replace the old exe.
- **Already on 1.4.1+**: use "Check for updates" at the bottom of the settings window.
- To roll back, just restore the old exe; unknown config fields are ignored by older versions.

## Known limitations (stated honestly)

- Qwen speech smoothing: the parameter is not in the streaming docs. It is kept for now, the UI marks it as
  unsupported, and a manual probe test is included for verification.
- Tencent's number / filler-word / trailing-full-stop parameters are officially limited to the
  Mandarin engine; the UI says so.
- Qwen `language_hints` is not wired up: some languages stop returning intermediate results,
  which would break live typing.
- Emotion / gender / age detection and speaker separation are intentionally not implemented — an input method
  does not need them.

## Other

- Single portable file: `BBVoxi-1.5.0.exe`, **8.40 MB**, Windows 10 1809+ / 11 (x86_64), standard user rights.
- Providers (Qwen / Doubao / Tencent) and audio specs are unchanged.
- The exe is **not code-signed**, so Windows may show "Unknown publisher" on first run.

**Verify the download:**

```powershell
Get-FileHash .\BBVoxi-1.5.0.exe -Algorithm SHA256
```

> SHA-256: `F053856ACBE6BA02EBF0C2FAFA0EA2F1CB3ED1B4B55CC9E2E9EE711F33B18D67`

Full release notes: `docs/RELEASE_v1.5.0.md`. Design rationale: `docs/AI语音模型功能开关模块开发方案.md`.

**License:** MIT
````

---

## 3. Pre-release checklist (30 seconds)

| # | Check | Where |
|---|---|---|
| 1 | Tag is **`v1.5.0`** | Releases → Draft a new release |
| 2 | Title matches section 1 | same |
| 3 | SHA-256 in the body matches the real file | `Get-FileHash .\dist\BBVoxi-1.5.0.exe -Algorithm SHA256` |
| 4 | `dist\BBVoxi-1.5.0.exe` is attached (name must end with `.exe`) | same |
| 5 | No exe / target / config.json committed | repository home |
| 6 | README shows v1.5.0 as the latest version | repository home |
| 7 | `git add -A && git commit`, `git tag v1.5.0`, push (you run these) | local terminal |
| 8 | `Cargo.toml` version = `1.5.0`, matching the tag | local `Cargo.toml` |

---

## 4. About / Topics (no change needed)

The repository description and topic tags are project-level and do not depend on the release.

---

## 5. One-paragraph version (social / chat)

```text
BBVoxi 1.5.0 is out: a push-to-talk voice input method for Windows.
This release removes the fake toggles (Qwen cannot turn punctuation or smoothing off — the UI now says so),
and wires up 8 switches that the providers actually support: number normalization, pause threshold,
keep dialect, traditional Chinese output, first-word acceleration, sensitive-word masking,
Tencent filler-word strength and trailing-full-stop removal — all in a new Advanced tab.
258 unit tests pass, no config migration, single portable exe, 8.40 MB.
```
