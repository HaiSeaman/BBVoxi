# BBVoxi v1.10.6 发布说明

> 日期：2026-12-30　|　状态：✅ Stable　|　配置版本：3（无需迁移）　|　`perf.json` 结构版本：4　|　`history.json` 格式不变　|　插件协议：`api_version = 1`（AI 翻译插件版本仍 1.0.1）
> 主题：**界面 P0 + P1 精修（v2 五套主题色板、Win11 标题栏跟随主题、按钮居中/禁用态、开关关闭态、页签短线间距、10 处弹窗升级、中文权限映射、云端恢复密钥提醒、历史空态引导卡）+ AI 翻译插件源码 Bug 修复**

## 一、包信息

| 项目 | 内容 |
|---|---|
| 版本号 | `Cargo.toml` / `Cargo.lock` = `1.10.6`；界面右下角与更新弹窗显示 `v1.10.6` |
| 便携版产物 | `dist\BBVoxi.exe`（固定名，不带版本号后缀），**11,679,232 字节** |
| 便携版 SHA-256（本地） | `7D5A47959E2EED895ACB01CF5B1B13F96F6B1F6309271ABFE53EBBFDAF556182`（与 `target\release\bbvoxi.exe` 一致，`MZ` 头，二进制含 `1.10.6`） |
| Windows 安装版产物 | `dist\BBVoxi-Setup.exe`（Inno Setup 6.7.3 编译，固定名），**6,043,452 字节** |
| 安装版 SHA-256（本地） | `3E3D06B4ED23C409D7D41F6C10C4D91C05751486110D74CDFFD8AF1F222ABE12`（`MZ` 头，PE `FileVersion`/`ProductVersion` = `1.10.6`，内嵌同一份 `dist\BBVoxi.exe` 与 `BBVoxi.install`） |
| 构建说明 | 本地为 `cargo build --release --locked` 与 Inno Setup 6.7.3（`ChineseSimplified.isl`）；GitHub Actions CI 固定 Rust 1.92.0，云端产物的字节大小/哈希与本地包可能不同，自动更新以 GitHub Release 资产自带 `digest` 为准 |
| 运行平台 | Windows 10 1809+ / Windows 11（x86_64） |
| 默认安装目录（安装版） | `%LOCALAPPDATA%\Programs\BBVoxi`（`PrivilegesRequired=lowest` 当前用户安装，无需管理员权限） |
| 用户数据目录 | `%APPDATA%\BBVoxi\`（便携版与安装版共用，升级/卸载均不删除） |
| 直接依赖 | 24 个（与 1.10.5 相同，无新增/删除） |
| 配套插件 | AI 翻译插件版本仍为 **1.0.1**（本版仅在仓库源码中修复 `plugins/bbvoxi-ai-translator/src/ui.rs` 的 4 处 UI Bug，未重建/附传插件 zip） |
| 项目许可证 | GPL-3.0-or-later（第三方声明见 `THIRD_PARTY_NOTICES.md`） |
| 最低 Rust（源码构建） | 1.92 |
| 基线版本 | 上一正式版 `1.10.5`（tag `1.10.5`，提交 `95cb2f9`） |

## 二、本版更新（按模块）

### 1. 界面色板与视觉令牌（`src/ui.rs`）

- 新增显式语义浅底与关闭态开关轨道令牌：`ok_bg`、`warn_bg`、`danger_bg`、`toggle_off` 与 `Palette::semantic_bg`。
- 更新全部 5 套主题色板为 **v2** 方案（浅紫 / 深色 / 浅蓝 / 米白 / 浅绿）：
  - 修复三款护眼浅色的表面明度反转，统一 `L(card) > L(bg) > L(field)`（深色为 `L(field) > L(card) > L(bg)`）；
  - 浅绿主色改用青松蓝绿（`#1A5C6B`/`#1F6A78`），米白主色加深为咖啡棕（`#664028`/`#6E462D`），全主题 `ΔE(accent vs ok/warn/danger)` 与 `ΔE(primary vs ok)` 均 `≥ 31.8`；
  - 全部 5 套主题常规/语义/胶囊文字 WCAG `≥ 5.25:1`，`dis_text(0.65)/field ≥ 4.67:1`，`card/border ≥ 1.64`，`field/border ≥ 1.45`，开关关闭态圆点 vs 轨道 `≥ 3.04:1`。
- 右上角 `status_pill` 与底部 `status_line` 改用语义浅底（`muted` 状态胶囊用 `p.field`）；`plugin_permission_chip` 已授予态改用 `p.ok_bg`。
- 圆角令牌收敛为 `R_CARD = 12`、`R_CTRL = 8`、`R_INNER = 6`（胶囊/开关/音量条保留 `h/2` 几何比例）。

### 2. 控件、页签、弹窗与单页内空态（`src/ui.rs`）

- `toggle_glyph` 关闭态改为 `p.toggle_off` 轨道，浅色配白圆点、深色配 `#E4E1F0` 圆点（禁用态保持 `p.field` + `p.border`）。
- `secondary_button` 与 `soft_danger_button` 统一按 `rect.center()` 居中绘字，修复卡片头部「清空」「全部清除」与麦克风卡片「刷新」左偏 7px 的问题；禁用危险按钮改为不透明 `p.field` 底 + `p.border` 边 + `p.muted` 字。
- `tabs_bar` 高度 `30 → 32px`，选中底部短线改为 `26×2px` 并置于 `r.bottom() - 3.0`，拉开与中文字底和底边框的距离。
- 新增 `modal_frame(ctx, p)`（`p.card` 浮起底 + `R_CARD` + 深阴影）并应用到全部 10 处 `egui::Modal::new`：
  - `update_dialogs` 有未保存改动时「立刻重启」降级为次按钮（与拦截逻辑一致，避免双主按钮）；
  - `close_confirm`「不保存」改为 `soft_danger_button`；
  - `plugin_enable_confirm` / `plugin_install_confirm` 接回 `plugin_permission_label` / `plugin_capability_label` 中文映射；
  - `import_dialog` / `cloud_restore_dialog` 改为两列 `egui::Grid` 摘要；`cloud_restore_dialog` 含密钥时补充明文 API Key `p.warn` 提醒。
- `history_section` 无历史记录时展示带时钟图标的凹槽引导卡（有记录时虚拟滚动 `HISTORY_ROW_H = 42`、`HISTORY_ROW_GAP = 5` 不变）。
- 导出 `titlebar_colors_for_ctx` 供 `main.rs` 复用主题底色与文字色。

### 3. Win11 原生标题栏配色（`src/main.rs`）

- 新增 `rgb_to_colorref`（`0x00BBGGRR`）与 `set_titlebar_style`：保留 `DWMWA_USE_IMMERSIVE_DARK_MODE`（属性 20），并设置 `DWMWA_CAPTION_COLOR`（属性 35）与 `DWMWA_TEXT_COLOR`（属性 36，Win11 Build 22000+；Win10 自动忽略返回值，无新增依赖）。
- `App` 缓存键由 `titlebar_dark: Option<bool>` 升级为 `titlebar_state: Option<(bool, [u8; 3], [u8; 3])>`，四款浅色主题互切时同样同步更新且仅在变化时调用系统接口。

### 4. AI 翻译插件源码 Bug 修复（`plugins/bbvoxi-ai-translator/src/ui.rs`）

- 修复 `close_confirm_modal` / `reset_confirm_modal` 的 `_ =>` 分支吞掉 `None` 导致弹窗首帧即关闭的 Bug。
- 修复 `toggle_row` 改为整行可点击并带手型光标（开关仅绘制不拦截，避免重复切换）。
- 修复 `v.warn_fg_color = p.danger` → `p.warn`。
- 修复 `setup_cjk_font` 粗体字族挂回 `Proportional` 兜底（防止生僻字/符号/emoji 变方块）。

### 5. 未改动模块（严格守界）

- 左上角彩色 V 麦 Logo 与 `assets/*`
- 6 个页签顺序/名称与所有卡片归属（无跨页移动）
- 「性能统计」页 KPI 字号（`15px`）、`cell_h = 72.0` 与「累计识别条数 / 累计识别字数」文案
- `src/overlay.rs` 录音悬浮条
- `src/plugins/manager.rs` 插件管理器
- `src/asr/`、`src/audio.rs`、`src/session.rs`、`src/hotkey.rs`、`src/config.rs`、`src/storage.rs`、`src/update.rs`、`src/history.rs`、`src/perf.rs`、`src/webdav/`、`src/clipboard_sync/`、`installer/`、`.github/workflows/release-windows.yml`

## 三、测试与构建验证

- `rustfmt --edition 2021 --config skip_children=true --check src/main.rs src/ui.rs plugins/bbvoxi-ai-translator/src/ui.rs`：通过（退出码 0）
- 主程序 `cargo clippy --all-targets --locked -- -D warnings`：零警告
- 主程序 `cargo test --locked`：**793 passed / 0 failed / 21 ignored**（18.22s；较 v1.10.5 净增 7 项测试）
- AI 翻译插件 `cargo clippy --all-targets --locked -- -D warnings`：零警告
- AI 翻译插件 `cargo test --locked`：**55 + 23 + 9 = 87 passed / 0 failed / 1 ignored**（较 v1.10.5 净增 2 项测试）
- `cargo build --release --locked` 与 Inno Setup 6.7.3 编译 `installer\BBVoxi.iss /DAppVersion=1.10.6` 均成功。
- 严格未启动 GUI、未做真实安装/卸载、未做麦克风/SendInput/桌面交互测试。

## 四、兼容与升级

- 配置版本仍 3、`perf.json` 仍 4、`history.json` 格式不变、插件协议 `api_version = 1` 不变；升级与卸载均保留 `%APPDATA%\BBVoxi\` 全部用户数据。
- 1.10.3 / 1.10.4 / 1.10.5 客户端可直接点「检查更新」自动升级至 `1.10.6`；≤1.10.2 客户端面对双资产 Release 需手动下载升级。
- 降级：本版无存储格式变化，可退回 1.10.5。

## 五、已知限制

- 未执行真实桌面 GUI 验收；Win11 `DWMWA_CAPTION_COLOR` 实际视觉观感、ClearType 效果与弹窗阴影层次需在 Windows 真机打开确认。
- 未提供代码签名，Windows 可能弹出未知发布者提示。
- AI 翻译插件分发包 `dist/plugins/bbvoxi-ai-translator/` 与 `dist/bbvoxi-ai-translator-1.0.1.zip` 本轮未重新打包（仅仓库源码修复 4 处 Bug）。
