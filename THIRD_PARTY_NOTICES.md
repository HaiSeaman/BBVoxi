# BBVoxi 第三方组件、版权与许可证声明

适用范围：BBVoxi **1.10.5**（含 AI 翻译插件 **1.0.1**）源码仓库与发布的可执行文件（便携版 `BBVoxi.exe` 与 Windows 安装版 `BBVoxi-Setup.exe`；1.10.5 直接依赖仍 24 个无增删，安装包仅使用 Inno Setup 打包且不随附新的第三方运行库）。
BBVoxi 自身代码以 **GPL-3.0-or-later** 发布，完整条款见根目录 [LICENSE](./LICENSE)（GNU 官方 `gpl-3.0.txt` 原文，SHA-256 `3972dc9744f6499f0f9b2dbf76696f2ae7ad8af9b23dde66d6af86c9dfb36986`）。

本文件汇总随项目分发的主要第三方组件、内嵌素材与对应许可证。各组件的版权归各自作者所有；**具体许可证与版本以 `Cargo.lock` 锁定的实际依赖版本为准**。

## 一、主要第三方组件

| 第三方项目 | 锁定版本 | 许可证 | 用途 |
|---|---|---|---|
| **libximep2p**（`xime-p2p`、`xime-sync-domain`） | Git 提交 `db9dbc8f8d5b77d53d746524bf30cb0a8c05317b`（crate 声明版本 `0.1.0`） | **GPL-3.0-or-later** | 设备互联和加密通信：官方配对、局域网设备发现、Noise IK 会话、剪贴板 `Profile` 与文本 Hash |
| **egui / eframe**（含 `emath`、`epaint`、`ecolor` 等同仓 crate） | `0.35.0` | **MIT OR Apache-2.0** | 设置界面、窗口与 OpenGL 绘制 |
| **image** | `0.25.10` | **MIT OR Apache-2.0** | v1.8.1 WebDAV 图片剪贴板：PNG/JPEG/GIF/WebP/BMP 解码、无损 PNG 编码、尺寸读取 |
| **webpki-roots** | `0.26.11`（同时由 `tokio-tungstenite` 锁定使用） | **CDLA-Permissive-2.0** | v1.10.4 新增直接依赖：Mozilla 根证书库，与 `rustls` 共享进程级 TLS ClientConfig（与 `tokio-tungstenite` 原有根证书来源一致） |
| **XIME `webdav-clipboard-sync` 插件（仅协议参考，非依赖）** | 官方插件索引 `1.1.0`（未复制源码） | **GPL-3.0** | WebDAV 剪贴板同步数据协议（`current.json` / `blobs` / Profile JSON / 设置字段 `pull_interval_seconds`）参考；本项目为独立 Rust 实现 |
| **内置字体（悬浮条计时子集）** | `assets/fonts/BBVoxiHudDigits.ttf`（M PLUS Rounded 1c ExtraBold 子集，仅数字与冒号） | **SIL OFL 1.1** | 悬浮条计时数字与冒号；许可证原文 [assets/fonts/OFL.txt](./assets/fonts/OFL.txt) |
| **epaint_default_fonts**（egui 默认字体内嵌资源：Hack、Ubuntu-Light、NotoEmoji、emoji-icon-font） | `0.35.0` | `(MIT OR Apache-2.0) AND OFL-1.1 AND Ubuntu-font-1.0`（Hack 随包另含 Bitstream Vera 许可；emoji-icon-font 为 MIT） | egui `default_fonts` 特性随程序编入的界面默认字体与 Emoji 回退字体 |

> `egui` / `eframe` 的代码按 MIT OR Apache-2.0 提供；它们通过 `default_fonts` 特性额外内嵌的字体素材（上表最后一行）需要单独保留许可声明，原文已随仓库保存在 [THIRD_PARTY_LICENSES/epaint_default_fonts](./THIRD_PARTY_LICENSES/epaint_default_fonts)。

## 二、libximep2p（XIME 官方 P2P 协议库）归属与固定版本

- **版权**：Copyright © ximeiorg 及 libximep2p 贡献者（XIME 项目）。
- **上游仓库**：<https://github.com/ximeiorg/libximep2p>
- **许可证**：GPL-3.0-or-later。
- **本项目使用的完整提交号**：

  ```text
  db9dbc8f8d5b77d53d746524bf30cb0a8c05317b
  ```

- **Cargo 依赖声明**：`xime-p2p = { git = "https://github.com/ximeiorg/libximep2p.git", rev = "db9dbc8f8d5b77d53d746524bf30cb0a8c05317b" }`；`Cargo.lock` 同时锁定同仓的 `xime-sync-domain` 到同一个提交。
- **使用方式**：直接依赖官方 Rust crate，未修改上游源码，未依赖 `main` 分支；`src/clipboard_sync/` 仅做 Windows 宿主集成（身份/设备表存储、界面、剪贴板监听、线程生命周期）。
- **与 Android 版本的一致性核对（2026-12-22）**：Android 原版 XIME 仓库 <https://github.com/ximeiorg/Xime> 主分支提交 `f44e972339195cfd2ed12f25b769506dd597fdec` 的 `third_party/libximep2p` 子模块指向同一个提交 `db9dbc8f8d5b77d53d746524bf30cb0a8c05317b`。
- **参考实现（仅阅读参考，不是运行时依赖，未复制完整项目）**：
  - [XimeYao](https://github.com/ximeiorg/XimeYao)：GPL-3.0-or-later，Copyright © ximeiorg；审查时本地 `main` 为 `533d3be8ec0e57d70ac455a844758c74e5ef5232`。其根 `Cargo.toml` 仍固定较旧的 `ca07a02c73edcb56fefb4aaf7eda45d6c720a24f`，本项目未采用该旧提交。
  - [libimedesktop](https://github.com/ximeiorg/libimedesktop)：GPL-3.0-or-later，Copyright © ximeiorg；参考的固定提交 `64d82d05c89035ca08ee2264b942ed96af52b13b` 中 `xime-p2p` 已固定为 `db9dbc8f8d5b77d53d746524bf30cb0a8c05317b`。
- 本项目新增的 `src/clipboard_sync/` 代码是独立编写的 Windows 宿主集成代码，按 BBVoxi 的 GPL-3.0-or-later 发布，文件头带有 SPDX 标识与版权说明。

## 三、XIME 官方 WebDAV 剪贴板同步插件（仅协议参考）

- **上游**：Xime 主项目 <https://github.com/ximeiorg/Xime>、插件索引 <https://github.com/ximeiorg/xime-index>、官方插件 `webdav-clipboard-sync`。
- **许可证**：GPL-3.0（插件源代码与发布包）；Xime 主项目 GPL-3.0。
- **参考版本**：官方插件索引 `1.1.0`（2026-12-23 核对；`manifest.json` 声明 `capabilities.clipboard_sync.attachments: true`，支持文字与图片附件；`main.ts` 中 `pull_interval_seconds` 默认 30、范围 1~600）。
- **使用方式**：只按官方插件与 Android 宿主 `ClipboardSyncBridge` 的实际数据协议与字段做兼容实现（`src/webdav/`）；**未复制插件或 XIME 主项目的代码**，未将其作为依赖、未修改 Android 端。协议细节与实测结论见 [docs/WebDAV云端剪贴板同步功能实现报告-v1.8.1.md](./docs/WebDAV云端剪贴板同步功能实现报告-v1.8.1.md)。
- 如后续复用任何 GPL-3.0 代码，本项目整体已采用 GPL-3.0-or-later，但仍会保留上游版权与来源说明。

## 四、内置字体与素材

### 1. 悬浮条计时字体子集（项目内嵌）

- 文件：[assets/fonts/BBVoxiHudDigits.ttf](./assets/fonts/BBVoxiHudDigits.ttf)；许可证原文：[assets/fonts/OFL.txt](./assets/fonts/OFL.txt)。
- 原字体：**M PLUS Rounded 1c ExtraBold**，Copyright 2021 The M+ FONTS Project Authors（<https://github.com/coz-m/MPLUS_FONTS>）。
- 许可证：**SIL Open Font License 1.1**（完整原文已保留在 `assets/fonts/OFL.txt`）。
- 使用方式：裁剪为仅保留数字与冒号的子集，重命名为 `BBVoxiHudDigits.ttf`；不再使用原字体保留名称，仅用于悬浮条计时显示。
- 系统字体（Segoe UI / 微软雅黑等）**不随本软件分发**：v1.9.2 起运行时以只读文件映射读取本机 Windows 自带字体文件（`C:\Windows\Fonts\`），项目与发布包不包含这些字体文件，也不修改字体文件。

### 2. egui 默认字体（随 `eframe` 的 `default_fonts` 编入 EXE）

`epaint_default_fonts 0.35.0` 随包许可证文件已原样复制到 `THIRD_PARTY_LICENSES/epaint_default_fonts/`，未作修改：

| 字体文件 | 上游 / 版权 | 许可证 | 随仓库保留的许可原文 |
|---|---|---|---|
| `Hack-Regular.ttf` | The Hack Project，Copyright 2018 Source Foundry Authors；基于 DejaVu（公有领域）与 Bitstream Vera（Copyright 2003 Bitstream, Inc.） | MIT；Bitstream Vera License（保留字体名 "Bitstream"、"Vera"） | `Hack-Regular.txt` |
| `Ubuntu-Light.ttf` | Ubuntu Font Family，Canonical / Ubuntu 项目作者 | Ubuntu Font Licence 1.0 | `UFL.txt` |
| `NotoEmoji-Regular.ttf` | Noto Emoji 项目（Noto 字体家族） | SIL Open Font License 1.1 | `OFL.txt` |
| `emoji-icon-font.ttf` | emoji-icon-font，Copyright © 2014 John Slegers | MIT | `emoji-icon-font-mit-license.txt` |

### 3. 项目图标与截图

- `assets/icon.ico`、`assets/icon.png`、`assets/rgba*.bin`、`assets/630de1de9163ced762bb80fa3a94f6cc.png` 及 `docs/` 下的界面截图/图标预览由 BBVoxi 项目图标源图与软件界面生成，随项目按 GPL-3.0-or-later 分发。
- 仓库历史中未发现这些源图带有第三方版权或许可证标注；**如源图实际来自第三方素材，请在对外发布前补充其出处与许可声明**。

## 五、其余 Rust 依赖（以 Cargo.lock 为准）

除上表主要组件外，程序还链接 Rust 依赖；完整版本由 [Cargo.lock](./Cargo.lock) 固定。直接依赖的许可证表达式如下（由 `cargo metadata --format-version 1 --locked --filter-platform x86_64-pc-windows-msvc` 核对，检查日期 2026-12-24）：

| 直接依赖 | 锁定版本 | 许可证表达式 |
|---|---|---|
| anyhow | 1.0.104 | MIT OR Apache-2.0 |
| base64 | 0.22.1 | MIT OR Apache-2.0 |
| cpal | 0.17.3 | Apache-2.0 |
| dirs | 6.0.0 | MIT OR Apache-2.0 |
| eframe | 0.35.0 | MIT OR Apache-2.0 |
| futures-util | 0.3.34 | MIT OR Apache-2.0 |
| haze | 0.3.0 | MIT |
| image | 0.25.10 | MIT OR Apache-2.0 |
| percent-encoding | 2.3.2 | MIT OR Apache-2.0 |
| raw-window-handle | 0.6.2 | MIT OR Apache-2.0 OR Zlib |
| ring | 0.17.14 | Apache-2.0 AND ISC |
| rustls | 0.23.44 | Apache-2.0 OR ISC OR MIT |
| self-replace | 1.5.0 | Apache-2.0 |
| serde | 1.0.229 | MIT OR Apache-2.0 |
| serde_json | 1.0.151 | MIT OR Apache-2.0 |
| sha2 | 0.10.9 | MIT OR Apache-2.0 |
| tokio | 1.53.1 | MIT |
| tokio-tungstenite | 0.30.0 | MIT |
| tray-icon | 0.24.2 | MIT OR Apache-2.0 |
| ureq | 3.2.1 | MIT OR Apache-2.0 |
| uuid | 1.26.1 | Apache-2.0 OR MIT |
| windows | 0.62.2 | MIT OR Apache-2.0 |
| xime-p2p | 0.1.0（`db9dbc8…`） | GPL-3.0-or-later |

Windows x86_64 目标共解析到 **298 个依赖包**（含上述 23 个直接依赖与传递依赖；v1.8.1 新增直接依赖 `image 0.25.10`，启用图片各格式特性后锁文件新增 `color_quant`（MIT）、`gif`（MIT OR Apache-2.0）、`image-webp`（MIT OR Apache-2.0）3 个包，295 → 298；v1.8.2 新增直接依赖 `raw-window-handle 0.6.2` 读取主窗口原生句柄以同步深色标题栏，该包原本已是 `eframe` 依赖树内的传递依赖，因此包总数仍为 298）。大多数为 MIT / Apache-2.0 / BSD / ISC / Zlib 等宽松许可；需特别注意的传递依赖包括但不限于：

- `xime-sync-domain`：GPL-3.0-or-later（随 libximep2p 一同引入）。
- `epaint_default_fonts`：字体许可 `(MIT OR Apache-2.0) AND OFL-1.1 AND Ubuntu-font-1.0`，其字体许可原文已保留于 `THIRD_PARTY_LICENSES/epaint_default_fonts/`。
- `option-ext`：MPL-2.0；`clipboard-win`、`error-code`：BSL-1.0；`webpki-roots`：CDLA-Permissive-2.0；`icu_*` / `zerovec` 等：Unicode-3.0；`curve25519-dalek`、`ed25519-dalek`、`x25519-dalek`、`subtle` 等：BSD-3-Clause；`ring` / `rustls` / `untrusted`：ISC 或 Apache-2.0 组合；`self_cell`：Apache-2.0 OR GPL-2.0-only。
- 其余传递依赖的版权与许可全文随各自的 crates.io 发布包提供（本机位于 Cargo registry 对应 `<crate>-<version>/` 目录），权威版本与来源见 `Cargo.lock`。

> 说明：本文件用于项目归属与许可透明化，不构成法律意见。如将 EXE 作为正式发行版分发，请同时保留本文件、`LICENSE`、`assets/fonts/OFL.txt`、`THIRD_PARTY_LICENSES/` 及 `Cargo.lock`，并按各上游许可要求保留其版权与许可文本。
