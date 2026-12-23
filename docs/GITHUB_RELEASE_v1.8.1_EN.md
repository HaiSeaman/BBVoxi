# BBVoxi v1.8.1 — Cloud Clipboard Sync: WebDAV Bidirectional Sync (Text + Images) Compatible with XIME's Official Plugin

Release date: 2026-12-23 · Windows 10 1809+ / Windows 11 (x86_64) · GPL-3.0-or-later

BBVoxi is a Windows voice input tool: hold a hotkey to talk, release to type. v1.8.1 keeps all existing speech features and LAN P2P clipboard sync intact, and adds an independent, disabled-by-default **WebDAV cloud clipboard sync** on the "Device Link" page so BBVoxi and the original Android XIME can sync **text and images** through the same WebDAV server even when they are not on the same Wi-Fi.

## Highlights

### 1. WebDAV cloud clipboard sync (text + images, off by default)
- New independent card "WebDAV 云端同步（不同网络）" below the P2P card on the Device Link page. P2P and WebDAV can be used separately or together.
- Compatible with XIME's official `webdav-clipboard-sync` **1.1.0** protocol (independent Rust implementation; no changes to Android XIME, no plugin source copied):
  - Layout: `{serverUrl}/{remotePath}/clipboard/current.json` and `clipboard/blobs/<sha256>.<ext>`;
  - Snake-case profile JSON: `type`, `hash`, `text`, `has_data`, `data_name`, `size`, `source`;
  - Basic Auth, ETag conditional polling (`If-None-Match`), image blob uploaded before JSON, hierarchical `MKCOL`, legacy plain-text `current.json` fallback.
- **Bidirectional text sync**: copy on PC uploads automatically; remote text is pulled on schedule and written into the Windows clipboard. Manual mode only runs when "Sync now" is clicked.
- **Bidirectional image sync**:
  - Reads Windows clipboard PNG, `CF_DIBV5` / `CF_DIB` bitmaps, and a **single copied image file** from Explorer (`CF_HDROP`: png/jpg/jpeg/gif/webp/bmp, preserving original format and bytes — JPG stays JPG);
  - Max edge 4096 px; per-image size limit 1–20 MB (default 5 MB);
  - JPEG/PNG/WebP/GIF/BMP images from the phone are written to the Windows clipboard as both registered `PNG` and 32-bpp `CF_DIB`;
  - Downloaded attachments are size- and SHA-256-verified before touching the clipboard.
- **Robustness / echo suppression**:
  - Handles Go `x/net/webdav`-style servers that return 403 (instead of 404/409) when a parent directory is missing: 403/404/409 all trigger hierarchical MKCOL before retrying PUT;
  - Proactively creates `clipboard` and `blobs` directories after connecting, fixing Android plugin image upload 403s caused by a missing `blobs` directory;
  - Shared echo registry between P2P and WebDAV, plus self-written and converted-clipboard-hash suppression, prevents duplicate uploads and infinite loops.

### 2. New "Pull interval (seconds)" setting (1–600 s, default 30 s)
- Same key and range as XIME's `pull_interval_seconds`: 1–600 seconds, default 30 seconds.
- Clamped on load/save/import; old configs default to 30 s. Saving a new value reschedules immediately while keeping ETag/echo/pending-upload state.
- Tip: smaller is faster but may hit rate limits (e.g. Jianguoyun free tier: 600 requests / 30 min); the client backs off automatically up to 10 minutes on 503/429.

### 3. Redesigned UI: Image limit + Pull interval merged into one symmetric row
- Left: "图片上限" dropdown; right: "拉取间隔" full-width numeric input — on the same row, equal width and symmetric;
- Styled like other fields (same fill, border, corner radius and height; both 183×31 px at 580 px window width, both 153×31 px at 520 px); left-aligned value, click to type or drag to adjust;
- Two hint paragraphs merged into one compact hint line.

### 4. Security & privacy
- WebDAV password stored only as Windows DPAPI ciphertext (`password_enc`); never in plaintext, logs, debug output, or config backups (must be re-entered after import).
- HTTPS certificates are always verified (no option to disable); `http://` URLs show a plaintext warning.
- Logs and UI snapshots never contain passwords, auth headers, or clipboard contents.

### 5. Everything else stays the same
- Qwen / Doubao / Tencent ASR, HUD, hotkeys, tray, auto-update, and P2P behavior are unchanged; config version remains 3 (old configs auto-compatible).
- Minor compatibility lint fixes for newer clippy (no functional change).

## Download
- `BBVoxi-1.8.1.exe`
  - Size: 10,820,608 bytes
  - SHA-256: `4A6CDA6893CE3252135AF0E86C1FAD05C335E9AB95A33923F5DDE54ACEA0A1D4`

## Known limitations
- Android XIME needs the official WebDAV sync plugin **1.1.0** (1.0.0 is text-only). On Android, copy the image content from Gallery/Browser/Chat — not an image file via a file manager.
- XIME's keyboard-triggered pull is throttled by the same 30-second default interval; open the XIME keyboard or wait for the next pull after uploading from PC.
- HEIC / AVIF images are not yet supported for writing to the Windows clipboard; copying multiple files or non-image files is ignored.
- Real-device Android image round-trip still needs final confirmation on your phone (text sync has been verified on real devices).

## Upgrade
1. Exit the old BBVoxi from the tray menu.
2. Run `BBVoxi-1.8.1.exe` (replace the old file if you like).
3. All existing config, history, stats, API keys and P2P pairings are preserved. WebDAV is off by default; enable it on the Device Link page with the same server URL, username, password and remote directory used by the XIME plugin.

More docs: [Release notes](docs/RELEASE_v1.8.1.md) · [Version intro](docs/v1.8.1-版本简介.md) · [WebDAV implementation report](docs/WebDAV云端剪贴板同步功能实现报告-v1.8.1.md) · [Version history](docs/版本历史.md)
