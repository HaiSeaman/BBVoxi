//! 全局快捷键：WH_KEYBOARD_LL 低级键盘钩子，独立线程跑消息循环。
//! 用钩子而不是 RegisterHotKey，因为按住说话需要「按下」和「松开」两个时刻。
//! 命中组合键时会吞掉事件（否则 Ctrl+1 会触发浏览器切标签）。

use anyhow::{bail, Result};
use eframe::egui;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use tokio::sync::mpsc::UnboundedSender;
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VIRTUAL_KEY, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU,
    VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, SetWindowsHookExW, TranslateMessage,
    UnhookWindowsHookEx, KBDLLHOOKSTRUCT, MSG, WH_KEYBOARD_LL, WM_KEYDOWN, WM_SYSKEYDOWN,
};

use crate::session::Cmd;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hotkey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    pub vk: u32,
}

impl Default for Hotkey {
    /// 默认「Ctrl + Win」。`vk == 0` 表示这个组合里**没有主键**，
    /// 它完全由修饰键组成（见 `parse` 里对纯修饰键组合的说明）。
    fn default() -> Self {
        Self {
            ctrl: true,
            alt: false,
            shift: false,
            win: true,
            vk: 0,
        }
    }
}

impl Hotkey {
    /// 这个组合是否没有主键（全部由修饰键组成，如 Ctrl+Win）
    pub fn is_pure_modifiers(&self) -> bool {
        self.vk == 0
    }

    pub fn display(&self) -> String {
        let mut parts = Vec::new();
        // Win + 非 Ctrl 组合（如插件语音默认 Win + Alt）把 Win 排在前面显示，
        // 与用户看到的默认组合一致；带 Ctrl 的组合仍保持 Ctrl + Win 的原有写法。
        if self.win && !self.ctrl {
            parts.push("Win".to_string());
        }
        if self.ctrl {
            parts.push("Ctrl".to_string());
        }
        if self.alt {
            parts.push("Alt".to_string());
        }
        if self.shift {
            parts.push("Shift".to_string());
        }
        if self.win && self.ctrl {
            parts.push("Win".to_string());
        }
        // 纯修饰键组合没有主键：`vk_name(0)` 会拼出一个不存在的 "VK00"，
        // 显示成「Ctrl + Win + VK00」，看着像坏了
        if !self.is_pure_modifiers() {
            parts.push(vk_name(self.vk));
        }
        parts.join(" + ")
    }

    /// 序列化成配置里的字符串，如 "ctrl+shift+f9"
    pub fn to_config(self) -> String {
        let mut parts = Vec::new();
        // 与 display 同一套顺序，保证 Win+Alt 写回配置仍是默认的 "win+alt"
        if self.win && !self.ctrl {
            parts.push("win".to_string());
        }
        if self.ctrl {
            parts.push("ctrl".to_string());
        }
        if self.alt {
            parts.push("alt".to_string());
        }
        if self.shift {
            parts.push("shift".to_string());
        }
        if self.win && self.ctrl {
            parts.push("win".to_string());
        }
        // 同上：纯修饰键组合不能把那个占位的 0 写进配置，
        // 否则写出来是 "ctrl+win+vk00"，下次启动就解析不出来了
        if !self.is_pure_modifiers() {
            parts.push(vk_name(self.vk).to_lowercase());
        }
        parts.join("+")
    }

    /// 两个组合是否是同一个按键组合（与修饰键书写顺序无关）。
    pub fn same_combo(&self, other: &Hotkey) -> bool {
        self.ctrl == other.ctrl
            && self.alt == other.alt
            && self.shift == other.shift
            && self.win == other.win
            && self.vk == other.vk
    }
}

/// Python 式越界保护：纯修饰键组合至少要两个修饰键（与 [`parse`] 一致），
/// 也用于快捷键设置里的即时校验。返回错误原因或 Ok(())。
pub fn validate_hotkey(hk: Hotkey) -> Result<()> {
    let mods = [hk.ctrl, hk.alt, hk.shift, hk.win]
        .iter()
        .filter(|on| **on)
        .count();
    if hk.is_pure_modifiers() {
        if mods < 2 {
            bail!("纯修饰键组合至少要两个修饰键，例如 Ctrl+Win 或 Win+Alt");
        }
        return Ok(());
    }
    if mods == 0 && !is_function_key(hk.vk) {
        bail!(
            "按键「{}」要搭配至少一个修饰键（Ctrl/Alt/Shift/Win）；只有 F1~F24 能单独当快捷键",
            vk_name(hk.vk)
        );
    }
    Ok(())
}

/// 解析配置里的普通语音快捷键（保持原有语义，永远只用于普通输入）。
pub fn parse(text: &str) -> Result<Hotkey> {
    let mut hk = Hotkey {
        ctrl: false,
        alt: false,
        shift: false,
        win: false,
        vk: 0,
    };
    let mut key: Option<u32> = None;
    for raw in text.split('+') {
        let t = raw.trim().to_lowercase();
        if t.is_empty() {
            continue;
        }
        match t.as_str() {
            "ctrl" | "control" => hk.ctrl = true,
            "alt" => hk.alt = true,
            "shift" => hk.shift = true,
            "win" | "super" | "meta" => hk.win = true,
            _ => {
                let vk = key_vk(&t)?;
                if key.replace(vk).is_some() {
                    bail!("只能指定一个主键：{text}");
                }
            }
        }
    }
    hk.vk = key.unwrap_or(0);
    validate_hotkey(hk)?;
    Ok(hk)
}

/// Windows 系统保留/高概率被系统占用的组合（无法穷举，仅给出明确警告，
/// 不宣称能检测全部系统级冲突）。
///
/// 命中的组合不一定完全不可用（例如 Win+Alt+Enter 在部分系统上无动作或打开 Xbox
/// 录制相关界面），所以这里只返回**警告提示**，是否保存仍由用户确认；
/// 但系统级「锁定/安全」组合（Win+L、Ctrl+Alt+Del、Alt+Ctrl+Del 等）会被拒绝。
pub fn system_reserved_hazard(hk: Hotkey) -> Option<&'static str> {
    let vk = hk.vk;
    // 明确被 Windows 内核/安全界面接管、无法被全局快捷键可靠拦截的组合
    if hk.win && hk.ctrl && hk.alt && vk == 0x2E {
        return Some("Win + Ctrl + Alt + Delete 不属于可用的全局快捷键");
    }
    if hk.ctrl && hk.alt && !hk.shift && !hk.win && vk == 0x2E {
        return Some("Ctrl + Alt + Delete 被 Windows 系统保留，无法注册");
    }
    if hk.win && !hk.ctrl && !hk.alt && !hk.shift && vk == 0x4C {
        return Some("Win + L 被 Windows 锁定屏幕占用，无法作为快捷键");
    }
    if hk.ctrl && hk.alt && !hk.shift && hk.win && vk == 0x09 {
        return Some("Ctrl + Alt + Win + Tab 被系统窗口界面占用");
    }
    None
}

/// 可能与 Windows 系统快捷键冲突的提示（不阻止保存，只如实提醒）。
/// 系统级冲突无法全部可靠检测（部分组合可在 Windows 设置里被用户改掉或第三方软件占用）。
pub fn system_shortcut_warning(hk: Hotkey) -> Option<String> {
    if let Some(h) = system_reserved_hazard(hk) {
        return Some(h.to_string());
    }
    let vk = hk.vk;
    if hk.win && !hk.ctrl && !hk.shift && hk.alt {
        // Win + Alt 组合族里有部分被 Xbox Game Bar / 系统占用
        if vk == 0x0D {
            return Some("Win + Alt + Enter 可能被 Xbox Game Bar 录制快捷键占用".into());
        }
        if vk == 0x47 {
            return Some("Win + Alt + G 可能被 Xbox Game Bar 录制工具栏占用".into());
        }
        if vk == 0x52 {
            return Some("Win + Alt + R 可能被 Xbox Game Bar 录制控制占用".into());
        }
        if vk == 0x42 {
            return Some("Win + Alt + B 可能被 HDR 开关占用".into());
        }
    }
    if hk.win && !hk.ctrl && !hk.alt && !hk.shift {
        match vk {
            0x45 => return Some("Win + E 被资源管理器占用".into()),
            0x44 => return Some("Win + D 被桌面显示/隐藏占用".into()),
            0x4C => return Some("Win + L 被锁定屏幕占用".into()),
            0x09 => return Some("Win + Tab 被任务视图占用".into()),
            0x53 => return Some("Win + S 被搜索占用".into()),
            0x49 => return Some("Win + I 被 Windows 设置占用".into()),
            0x4D => return Some("Win + M 被最小化全部窗口占用".into()),
            0x52 => return Some("Win + R 被运行框占用".into()),
            _ => {}
        }
    }
    None
}

/// 主键总表（唯一事实来源）：egui 按键 → Windows 虚拟键码 → 名字。
///
/// 为什么只能有一份：录到的主键要走完「egui 按键 → 虚拟键码 → 配置字符串 →
/// 下次启动解析回来」四道关，任何一道对不上都不是报错，而是**看起来正常、
/// 实际失效**。之前这里有三个各自为政的映射，分号就是现成的例子：
/// 录得出来、却按 `VK{vk:02X}` 写成 `VKBA`，解析时直接报「不支持的按键」——
/// 主人只会看到"录了等于没录"。
///
/// 名字就是键帽上的字符（`;`、`[`、`F9`），界面显示直接用；写进配置时统一小写。
/// 同一个物理键会有多个 egui 按键（`;` 与 `:` 都在 0xBA 上），它们的键码和名字
/// 取同一份，所以不会出现"两个名字指同一个键"的歧义。
const MAIN_KEYS: &[(egui::Key, u32, &str)] = &[
    // 数字与字母
    (egui::Key::Num0, 0x30, "0"),
    (egui::Key::Num1, 0x31, "1"),
    (egui::Key::Num2, 0x32, "2"),
    (egui::Key::Num3, 0x33, "3"),
    (egui::Key::Num4, 0x34, "4"),
    (egui::Key::Num5, 0x35, "5"),
    (egui::Key::Num6, 0x36, "6"),
    (egui::Key::Num7, 0x37, "7"),
    (egui::Key::Num8, 0x38, "8"),
    (egui::Key::Num9, 0x39, "9"),
    (egui::Key::A, 0x41, "A"),
    (egui::Key::B, 0x42, "B"),
    (egui::Key::C, 0x43, "C"),
    (egui::Key::D, 0x44, "D"),
    (egui::Key::E, 0x45, "E"),
    (egui::Key::F, 0x46, "F"),
    (egui::Key::G, 0x47, "G"),
    (egui::Key::H, 0x48, "H"),
    (egui::Key::I, 0x49, "I"),
    (egui::Key::J, 0x4A, "J"),
    (egui::Key::K, 0x4B, "K"),
    (egui::Key::L, 0x4C, "L"),
    (egui::Key::M, 0x4D, "M"),
    (egui::Key::N, 0x4E, "N"),
    (egui::Key::O, 0x4F, "O"),
    (egui::Key::P, 0x50, "P"),
    (egui::Key::Q, 0x51, "Q"),
    (egui::Key::R, 0x52, "R"),
    (egui::Key::S, 0x53, "S"),
    (egui::Key::T, 0x54, "T"),
    (egui::Key::U, 0x55, "U"),
    (egui::Key::V, 0x56, "V"),
    (egui::Key::W, 0x57, "W"),
    (egui::Key::X, 0x58, "X"),
    (egui::Key::Y, 0x59, "Y"),
    (egui::Key::Z, 0x5A, "Z"),
    // 功能键（F1~F24 是 Windows 的虚拟键码上限，也是键盘上真实存在的范围）
    (egui::Key::F1, 0x70, "F1"),
    (egui::Key::F2, 0x71, "F2"),
    (egui::Key::F3, 0x72, "F3"),
    (egui::Key::F4, 0x73, "F4"),
    (egui::Key::F5, 0x74, "F5"),
    (egui::Key::F6, 0x75, "F6"),
    (egui::Key::F7, 0x76, "F7"),
    (egui::Key::F8, 0x77, "F8"),
    (egui::Key::F9, 0x78, "F9"),
    (egui::Key::F10, 0x79, "F10"),
    (egui::Key::F11, 0x7A, "F11"),
    (egui::Key::F12, 0x7B, "F12"),
    (egui::Key::F13, 0x7C, "F13"),
    (egui::Key::F14, 0x7D, "F14"),
    (egui::Key::F15, 0x7E, "F15"),
    (egui::Key::F16, 0x7F, "F16"),
    (egui::Key::F17, 0x80, "F17"),
    (egui::Key::F18, 0x81, "F18"),
    (egui::Key::F19, 0x82, "F19"),
    (egui::Key::F20, 0x83, "F20"),
    (egui::Key::F21, 0x84, "F21"),
    (egui::Key::F22, 0x85, "F22"),
    (egui::Key::F23, 0x86, "F23"),
    (egui::Key::F24, 0x87, "F24"),
    // 空格与编辑键
    (egui::Key::Space, 0x20, "Space"),
    (egui::Key::Tab, 0x09, "Tab"),
    (egui::Key::Enter, 0x0D, "Enter"),
    (egui::Key::Escape, 0x1B, "Esc"),
    (egui::Key::Backspace, 0x08, "Backspace"),
    (egui::Key::Insert, 0x2D, "Insert"),
    (egui::Key::Delete, 0x2E, "Delete"),
    (egui::Key::Home, 0x24, "Home"),
    (egui::Key::End, 0x23, "End"),
    (egui::Key::PageUp, 0x21, "PageUp"),
    (egui::Key::PageDown, 0x22, "PageDown"),
    // 方向键
    (egui::Key::ArrowLeft, 0x25, "Left"),
    (egui::Key::ArrowUp, 0x26, "Up"),
    (egui::Key::ArrowRight, 0x27, "Right"),
    (egui::Key::ArrowDown, 0x28, "Down"),
    // 符号键（同一个物理键的多个写法共用一行，如 Colon 与 Semicolon）
    (egui::Key::Backtick, 0xC0, "`"),
    (egui::Key::Minus, 0xBD, "-"),
    (egui::Key::Equals, 0xBB, "="),
    (egui::Key::Plus, 0xBB, "="),
    (egui::Key::OpenBracket, 0xDB, "["),
    (egui::Key::OpenCurlyBracket, 0xDB, "["),
    (egui::Key::CloseBracket, 0xDD, "]"),
    (egui::Key::CloseCurlyBracket, 0xDD, "]"),
    (egui::Key::Backslash, 0xDC, "\\"),
    (egui::Key::Pipe, 0xDC, "\\"),
    (egui::Key::Semicolon, 0xBA, ";"),
    (egui::Key::Colon, 0xBA, ";"),
    (egui::Key::Quote, 0xDE, "'"),
    (egui::Key::Comma, 0xBC, ","),
    (egui::Key::Period, 0xBE, "."),
    (egui::Key::Slash, 0xBF, "/"),
    (egui::Key::Questionmark, 0xBF, "/"),
    (egui::Key::Exclamationmark, 0x31, "1"),
    (egui::Key::IntlBackslash, 0xE2, "Oem102"),
];

/// 手写配置里可能出现的别名（老版本用过或口语写法）。
/// 只做"读得懂"，不作为显示名 —— 显示名只认 `MAIN_KEYS`，否则同一份配置
/// 会出现两种写法，比对时就分不清"主人改过"和"我们写的"。
const KEY_ALIASES: &[(&str, u32)] = &[
    ("return", 0x0D),
    ("escape", 0x1B),
    ("backtick", 0xC0),
    ("grave", 0xC0),
    ("oem_102", 0xE2),
];

pub fn vk_name(vk: u32) -> String {
    MAIN_KEYS
        .iter()
        .find(|(_, v, _)| *v == vk)
        .map(|(_, _, n)| (*n).to_string())
        .unwrap_or_else(|| format!("VK{vk:02X}"))
}

/// egui 按键 → 虚拟键码。录到的键必须能在 [`MAIN_KEYS`] 里找到，
/// 否则一律不认（宁可让主人换一个键，也不能存下一个解析不回来的字符串）。
pub fn egui_key_to_vk(key: egui::Key) -> Option<u32> {
    MAIN_KEYS
        .iter()
        .find(|(k, _, _)| *k == key)
        .map(|(_, v, _)| *v)
}

/// 这个 egui 按键是不是修饰键本身。
///
/// 为什么必须在捕捉时把它挑出来丢掉：egui 0.35 **会**为左右 Ctrl / Win
/// 产生 `Event::Key`（见 egui-winit 的 `KeyCode::ControlLeft => Key::ControlLeft`），
/// 但修饰键不是"主键" —— 它们由钩子统一记录（见 [`current_mods`]）。
/// 以前这类事件会被当成"不支持的按键"，于是主人**刚按下 Ctrl 的瞬间**捕捉就报错
/// 并清空半截状态，Ctrl+Win 永远录不出来。
pub fn is_modifier_key(key: egui::Key) -> bool {
    use egui::Key;
    matches!(
        key,
        Key::ShiftLeft
            | Key::ShiftRight
            | Key::ControlLeft
            | Key::ControlRight
            | Key::AltLeft
            | Key::AltRight
            | Key::SuperLeft
            | Key::SuperRight
    )
}

fn key_vk(t: &str) -> Result<u32> {
    if let Some((_, vk, _)) = MAIN_KEYS.iter().find(|(_, _, n)| n.eq_ignore_ascii_case(t)) {
        return Ok(*vk);
    }
    if let Some((_, vk)) = KEY_ALIASES.iter().find(|(n, _)| n.eq_ignore_ascii_case(t)) {
        return Ok(*vk);
    }
    bail!("不支持的按键：{t}")
}

/// 是不是功能键（F1~F24）。单独一个键当快捷键只允许功能键，原因见 [`parse`]。
fn is_function_key(vk: u32) -> bool {
    (0x70..=0x87).contains(&vk)
}

struct HookCtx {
    tx: UnboundedSender<Cmd>,
    paused: Arc<AtomicBool>,
    /// 是否正在录音（会话维护的原子镜像）：录音中按 Esc 才取消，平时 Esc 照常放行
    recording: Arc<AtomicBool>,
    /// Esc 的按下被我们吞掉过：对应的松开也要吞，避免前台只收到半个按键
    esc_swallowed: AtomicBool,
    ctrl: AtomicBool,
    alt: AtomicBool,
    shift: AtomicBool,
    win: AtomicBool,
    armed: AtomicBool,
    /// 触发键的 keydown 被我们吞过（决定它的 keyup 是否也吞）。
    /// 存的是**虚拟键码**（0 = 没有）：纯修饰键组合（Ctrl+Win）里被吞的是
    /// 某个修饰键，必须记住具体是哪一个 —— 否则先松开 Ctrl 结束录音后，
    /// 还欠着 Win 的 keyup 就没人吞了，开始菜单会莫名其妙弹出来。
    held_vk: AtomicU32,
    /// 被我们**临时**接管的 Win 键（0 = 没有）。
    ///
    /// 为什么 Win 的按下要一律吞掉：组合里带着 Win 时，只要那次按下原样放给外壳，
    /// 外壳就记下了"Win 按下过"，之后谁也擦不掉 —— 松开时它必定弹开始菜单抢走焦点，
    /// 正在说话的主人这一次结果就打不进目标程序（主人报的"突然断开、然后像只按着
    /// Win 那样弹出开始界面"就是这个）。反过来"吞掉 Win 的松开"也不行：外壳会一直
    /// 以为 Win 按着，之后主人随便敲一个字母都会触发 Win+X（打开资源管理器）。
    /// 两条路都用注入探针实测过，所以只剩"按下就接管、事后按主人的真实意图补发"。
    pending_win: AtomicU32,
    /// 已被收编进本次「按住说话」的 Win 键（0 = 没有）：组合凑齐了，
    /// 它就是这次快捷键的一部分，松开照吞、绝不补发（补发就等于弹开始菜单）。
    session_win: AtomicU32,
    /// 已经作为 Win+X 补发给系统、但物理键还按着的 Win 键码（0 = 没有）：
    /// 它的长按自动重复只许吞掉，松手必须放行（让系统抬起补发的那次 Win↓）。
    replayed_win: AtomicU32,
    /// 已经作为 Win+X 补发给系统、但物理键还按着的主键码（0 = 没有）；
    /// 自动重复同样吞掉、松手放行以抬起注入的主键↓。
    replayed_vk: AtomicU32,
    /// 本次按住会话来自哪组快捷键（`MODE_NORMAL` / `MODE_PLUGIN`）
    armed_mode: AtomicU32,
    /// 本次按住会话实际命中时用的快捷组合（普通语音或插件语音各自一份）
    armed_combo: AtomicU32,
}

static CTX: OnceLock<HookCtx> = OnceLock::new();

// 当前生效的组合键，改动后立即生效（不必重启）。
// 初值与 `Hotkey::default()`（Ctrl+Win，无主键）保持一致。
static CURRENT_VK: AtomicU32 = AtomicU32::new(0);
static CURRENT_MODS: AtomicU32 = AtomicU32::new(9); // bit0 Ctrl / bit1 Alt / bit2 Shift / bit3 Win

// 插件语音快捷键（默认 Win + Alt）：与普通语音快捷键彼此独立，未启用时必须不参与匹配。
static PLUGIN_ENABLED: AtomicBool = AtomicBool::new(true);
static PLUGIN_VK: AtomicU32 = AtomicU32::new(0);
static PLUGIN_MODS: AtomicU32 = AtomicU32::new(10); // Win(8) | Alt(2)

const MODE_NORMAL: u32 = 0;
const MODE_PLUGIN: u32 = 1;

fn mode_from_u32(v: u32) -> VoiceMode {
    if v == MODE_PLUGIN {
        VoiceMode::Plugin
    } else {
        VoiceMode::Normal
    }
}

fn mode_to_u32(m: VoiceMode) -> u32 {
    match m {
        VoiceMode::Normal => MODE_NORMAL,
        VoiceMode::Plugin => MODE_PLUGIN,
    }
}

pub fn set_current(hk: Hotkey) {
    CURRENT_VK.store(hk.vk, Ordering::Relaxed);
    CURRENT_MODS.store(mods_bits(&hk), Ordering::Relaxed);
    // 换键时必须清掉「按住中」状态：否则旧键的 keyup 匹配不上新键，
    // armed 会一直挂着 —— 会话收不到 Stop，录音停不下来。
    // 两个 Win 记账字段同理：留着它们会在下次按别的键时补发一个早已过期的
    // Win 事件（凭空弹一次开始菜单，或者把 Win+X 送到别的程序里）。
    //
    // 注意这里**要发 Stop**（见 `reset_hold`）：主人的录音还在进行中时改键/保存，
    // 光清状态是停不下来的 —— 会话那边只认"松开"，而松手时 `decide()` 已经认不出
    // 这次按住了，于是麦克风与推流一直开着（普通录音没有时长上限）。
    if let Some(ctx) = CTX.get() {
        reset_hold(ctx);
    }
}

/// 设置/关闭插件语音快捷键（`None` = 未启用，不参与匹配）；立即生效。
///
/// 与普通语音快捷键一样：换键时必须清掉正在进行的按住状态并补发 Stop，
/// 否则旧键的松开事件匹配不上新键，会话停不下来。
pub fn set_plugin_current(hk: Option<Hotkey>) {
    match hk {
        Some(h) => {
            PLUGIN_ENABLED.store(true, Ordering::Relaxed);
            PLUGIN_VK.store(h.vk, Ordering::Relaxed);
            PLUGIN_MODS.store(mods_bits(&h), Ordering::Relaxed);
        }
        None => {
            PLUGIN_ENABLED.store(false, Ordering::Relaxed);
        }
    }
    if let Some(ctx) = CTX.get() {
        reset_hold(ctx);
    }
}

/// 当前生效的插件语音快捷键（未启用时返回 None）。
pub fn plugin_current() -> Option<Hotkey> {
    if !PLUGIN_ENABLED.load(Ordering::Relaxed) {
        return None;
    }
    let (ctrl, alt, shift, win) = unpack_mods(PLUGIN_MODS.load(Ordering::Relaxed));
    Some(Hotkey {
        ctrl,
        alt,
        shift,
        win,
        vk: PLUGIN_VK.load(Ordering::Relaxed),
    })
}

/// 把「按住说话」的四个记账字段一次清干净；刚才确实在录的话，顺手让会话停下来。
///
/// 为什么清状态**还必须**发 Stop：会话只认"松开快捷键"这一个结束信号，
/// 而状态一清，主人真松手时 `decide()` 就认不出这次按住了 —— Stop 永远不来，
/// 麦克风与推流一直开着（普通录音没有时长上限），只剩托盘菜单能停。
/// 两处调用都要这一手：录音途中改键/保存（`set_current`）、
/// 录音途中进改键捕捉（`hook_proc` 的 paused 分支）。
fn reset_hold(ctx: &HookCtx) {
    let was_armed = ctx.armed.swap(false, Ordering::Relaxed);
    ctx.held_vk.store(0, Ordering::Relaxed);
    ctx.pending_win.store(0, Ordering::Relaxed);
    ctx.session_win.store(0, Ordering::Relaxed);
    ctx.replayed_win.store(0, Ordering::Relaxed);
    ctx.replayed_vk.store(0, Ordering::Relaxed);
    ctx.armed_mode.store(MODE_NORMAL, Ordering::Relaxed);
    ctx.armed_combo.store(0, Ordering::Relaxed);
    if was_armed {
        // 无界通道、发送不阻塞，在钩子回调里发是安全的（和发 Trigger 同一套规矩）
        let _ = ctx.tx.send(Cmd::Stop);
    }
}

pub fn current() -> Hotkey {
    let (ctrl, alt, shift, win) = unpack_mods(CURRENT_MODS.load(Ordering::Relaxed));
    Hotkey {
        ctrl,
        alt,
        shift,
        win,
        vk: CURRENT_VK.load(Ordering::Relaxed),
    }
}

/// 此刻真正按住的修饰键（含 Win）。
///
/// 设置界面的改键捕捉必须用它、而不是 egui 的 `Modifiers`：
/// egui 的 `Modifiers` **没有 Win 字段**，egui 也不为纯修饰键（Ctrl/Win 自身）
/// 产生按键事件 —— 靠 egui 事件录不出 Ctrl+Win 这个组合。
/// 钩子在 `paused`（捕捉）期间照样维护修饰键状态，所以这里读得到。
pub fn current_mods() -> Mods {
    CTX.get().map(read_mods).unwrap_or_default()
}

/// 把钩子记着的修饰键状态清零（设置界面开始录制快捷键时调用）。
///
/// 为什么需要：钩子的修饰键记账可能卡死（锁屏 / UAC 弹窗 / 远程桌面丢过松手事件）。
/// 带着一个"永远按着"的修饰键去录制，会把主人没按的组合录进去；Esc 也会被当成
/// 主键（而不是"取消录制"），录成一个 `Ctrl+Esc` 立刻全局生效。
pub fn reset_mods() {
    if let Some(ctx) = CTX.get() {
        write_mods(ctx, Mods::default());
    }
}

/// 录音中按 Esc 该怎么处理（纯函数，便于单测）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EscAction {
    /// 原样放行给前台程序
    Pass,
    /// 吞掉这次按键（配合按下时的取消：松开也要吞）
    Swallow,
    /// 取消本次录音并吞掉这次按下
    Cancel,
}

fn esc_action(down: bool, recording: bool, was_swallowed: bool) -> EscAction {
    if down {
        if recording {
            EscAction::Cancel
        } else {
            EscAction::Pass
        }
    } else if was_swallowed {
        EscAction::Swallow
    } else {
        EscAction::Pass
    }
}

/// 修饰键位打包（`CURRENT_MODS` 的编码）。与 [`unpack_mods`] 成对 ——
/// 单独抽出来是为了让"打包→解包必须还原"这件事**可以在不碰静态变量的前提下**
/// 被单测覆盖（见 mod tests 顶部关于进程级静态变量的说明）。
fn mods_bits(hk: &Hotkey) -> u32 {
    (hk.ctrl as u32) | ((hk.alt as u32) << 1) | ((hk.shift as u32) << 2) | ((hk.win as u32) << 3)
}

/// 位解包，返回 (ctrl, alt, shift, win)
fn unpack_mods(m: u32) -> (bool, bool, bool, bool) {
    (m & 1 != 0, m & 2 != 0, m & 4 != 0, m & 8 != 0)
}

/// 把一次按住使用的组合打包成 u32（低 4 位修饰键 + 高 28 位主键码）。
fn pack_hotkey(hk: &Hotkey) -> u32 {
    (hk.vk << 4) | mods_bits(hk)
}

/// 还原打包的组合（0 视为「未记录」，返回默认 Ctrl+Win）。
fn unpack_hotkey(m: u32) -> Hotkey {
    if m == 0 {
        return Hotkey::default();
    }
    let (ctrl, alt, shift, win) = unpack_mods(m & 0xF);
    Hotkey {
        ctrl,
        alt,
        shift,
        win,
        vk: m >> 4,
    }
}

/// 解析配置里的快捷键并立即让正在运行的钩子生效（不必重启）
pub fn apply_from_config(text: &str) -> Result<Hotkey> {
    let hk = parse(text)?;
    set_current(hk);
    crate::log::log(format!("快捷键已生效：{}", hk.display()));
    Ok(hk)
}

/// 补发任务（钩子回调 → 补发线程）。
///
/// 为什么必须换一个线程去做注入：低级键盘钩子回调要在**毫秒级**返回，而
/// `SendInput` 一旦被卡住（杀软扫描、输入法、远控软件拖慢），处理超过系统
/// 300ms 的 LowLevelHooksTimeout，Windows 会**静默移除钩子** —— 表现是
/// 快捷键全废、Win 键开始乱弹开始菜单，而日志里什么都没有（报告第 6 条）。
/// 回调里只做一件事：把任务丢进通道。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReplayJob {
    /// 补一整套 Win 按下+松开（主人只是想按 Win 打开开始菜单）
    WinPress { win: u32 },
    /// 一次提交「Win 按下 + 当前键按下」（主人按的是 Win+E 这类系统组合键）
    WinThenKey {
        win: u32,
        vk: u32,
        scan: u16,
        extended: bool,
    },
    /// 物理键在补发执行前就松开了：按同一队列顺序排在 WinThenKey 之后补抬注入键
    ReleaseKey { vk: u32, scan: u16, extended: bool },
}

/// 补发通道。由 [`spawn`] 建立；钩子回调只往里塞任务（`std::sync::mpsc` 的
/// `send` 不阻塞，回调里用它是安全的）。
static REPLAY_TX: OnceLock<std::sync::mpsc::Sender<ReplayJob>> = OnceLock::new();
/// 是否有 Win+主键 的「按下补发」还没执行完（用于拦住提前到达的物理松开，按队列顺序补抬）。
static REPLAY_PENDING: AtomicBool = AtomicBool::new(false);

/// 钩子上报的扩展键标记（`KBDLLHOOKSTRUCT.flags`）
const LLKHF_EXTENDED: u32 = 0x01;

/// 把"要补什么"翻译成补发任务（纯函数，便于单测 —— 钩子回调本身没法单测）
fn replay_job(replay: Replay, vk: u32, flags: u32, scan: u16) -> Option<ReplayJob> {
    match replay {
        Replay::None => None,
        Replay::WinPress(win) => Some(ReplayJob::WinPress { win }),
        Replay::WinThenCurrentKey(win) => Some(ReplayJob::WinThenKey {
            win,
            vk,
            scan,
            extended: flags & LLKHF_EXTENDED != 0,
        }),
    }
}

/// 补发线程：真正执行注入，并在失败时写日志。
///
/// 这里写日志是安全的（不在钩子回调里）—— 所以旧版那套"钩子里只攒原子计数、
/// 由会话线程补记日志"的账本（`take_replay_failures`）整套删掉了。
fn replay_worker(rx: std::sync::mpsc::Receiver<ReplayJob>) {
    for job in rx {
        let outcome = match job {
            ReplayJob::WinPress { win } => crate::injector::press_win(win),
            ReplayJob::WinThenKey {
                win,
                vk,
                scan,
                extended,
            } => crate::injector::win_then_key(win, vk, scan, extended),
            ReplayJob::ReleaseKey { vk, scan, extended } => {
                crate::injector::release_key(vk, scan, extended)
            }
        };
        if matches!(job, ReplayJob::WinThenKey { .. }) {
            // 无论本次注入成败，按下补发这一步已经结束；迟到/提前的松开由 ReleaseKey 善后。
            REPLAY_PENDING.store(false, Ordering::Release);
        }
        if let Err(e) = outcome {
            crate::log::log(format!(
                "Win 键补发失败（{job:?}）：{e:#} —— 前台若是管理员权限窗口，注入会被系统\
                 拦下，那种情况下按 Win 不会弹开始菜单"
            ));
        }
    }
}

/// 全局快捷键没装上时，让界面看得见。
///
/// 回归（报告第 8 条）：`SetWindowsHookExW` 失败以前只写日志，仍然"一切正常" ——
/// 托盘、设置窗全都在，实际一个键都没接管，主人只会觉得"按快捷键没反应"。
/// 这里把话交给会话线程（它拿着界面状态），让它写进快照：托盘图标、状态胶囊、
/// 设置窗里的那行字会一起亮起来。
fn report_hook_failure(tx: &UnboundedSender<Cmd>, why: impl std::fmt::Display) {
    let msg = format!("全局快捷键没能装上（{why}）：按快捷键不会有任何反应");
    crate::log::log(&msg);
    let _ = tx.send(Cmd::StartupFailure(msg));
}

/// 启动补发线程（钩子回调里的注入全部交给它做，理由见 [`ReplayJob`]）
fn spawn_replay_worker() {
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = REPLAY_TX.set(tx);
    if let Err(e) = std::thread::Builder::new()
        .name("bbvoxi-replay".into())
        .spawn(move || replay_worker(rx))
    {
        // 补发线程起不来只影响"Win 键还账"，钩子本身照常工作 —— 记日志即可
        crate::log::log(format!(
            "Win 键补发线程启动失败（按 Win 可能打不开开始菜单）：{e}"
        ));
    }
}

/// 启动钩子线程。`paused` 为 true 时钩子完全不起作用（供设置界面捕捉快捷键用）。
pub fn spawn(
    hk: Hotkey,
    tx: UnboundedSender<Cmd>,
    paused: Arc<AtomicBool>,
    recording: Arc<AtomicBool>,
) -> Result<()> {
    set_current(hk);
    crate::log::log(format!("注册全局快捷键：{}", hk.display()));
    if CTX
        .set(HookCtx {
            tx: tx.clone(),
            paused,
            recording,
            esc_swallowed: AtomicBool::new(false),
            ctrl: AtomicBool::new(false),
            alt: AtomicBool::new(false),
            shift: AtomicBool::new(false),
            win: AtomicBool::new(false),
            armed: AtomicBool::new(false),
            held_vk: AtomicU32::new(0),
            pending_win: AtomicU32::new(0),
            session_win: AtomicU32::new(0),
            replayed_win: AtomicU32::new(0),
            replayed_vk: AtomicU32::new(0),
            armed_mode: AtomicU32::new(MODE_NORMAL),
            armed_combo: AtomicU32::new(0),
        })
        .is_err()
    {
        // 第二次初始化：钩子回调会继续用**旧的**通道和开关，新配置等于没生效。
        // 静默继续的话，表现是"快捷键全废且毫无提示"，必须报出来。
        report_hook_failure(&tx, "钩子上下文被重复初始化");
        return Err(anyhow::anyhow!("钩子上下文被重复初始化"));
    }
    spawn_replay_worker();

    // 钩子线程自己一份 sender（装钩子失败要往界面上报，见 `report_hook_failure`）
    let tx_hook = tx.clone();
    let spawned = std::thread::Builder::new()
        .name("bbvoxi-hotkey".into())
        .spawn(move || unsafe {
            let hook = match SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), None, 0) {
                Ok(h) => h,
                Err(e) => {
                    // 装不上就必须让主人看见（见 `report_hook_failure` 的说明）
                    report_hook_failure(&tx_hook, e);
                    return;
                }
            };
            let mut msg = MSG::default();
            // `GetMessageW` 的返回值：>0 正常、0 是 WM_QUIT、**-1 是出错**。
            // 以前写的是 `.as_bool()`（非 0 即真），于是 -1 被当成"还有消息" ——
            // 空转刷 CPU，而钩子其实已经不工作了，还一声不响。
            loop {
                let result = GetMessageW(&mut msg, None, 0, 0);
                if result.0 <= 0 {
                    if result.0 < 0 {
                        // 这里不在钩子回调里（是钩子线程自己的循环），写日志没问题
                        crate::log::log("钩子线程消息循环出错（GetMessageW 返回 -1），已退出");
                    }
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let _ = UnhookWindowsHookEx(hook);
        });
    if let Err(e) = spawned {
        // 线程都没起来：钩子自然也没装上，同样要让主人看见
        report_hook_failure(&tx, &e);
        return Err(e.into());
    }
    Ok(())
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let Some(ctx) = CTX.get() else {
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    };
    if code < 0 {
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }

    let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
    const LLKHF_INJECTED: u32 = 0x10;
    let injected = kb.flags.0 & LLKHF_INJECTED != 0;
    // 双保险：除了系统标记，还看我们自己的 dwExtraInfo 标记
    let ours = kb.dwExtraInfo == crate::injector::INJECT_TAG;
    let vk = kb.vkCode;
    let msg = wparam.0 as u32;
    let down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;

    // 注入事件必须完全忽略：我们自己在打字前会注入修饰键 KEYUP（把 Ctrl「清掉」），
    // 如果让它参与状态跟踪，钩子会误判成"用户松开了 Ctrl"，
    // 于是触发键不再被吞 → 前台程序收到 1 的自动重复，出现满屏 111111。
    if injected || ours {
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }

    // 修饰键状态跟着事件走（左右变体由 classify_modifier 统一处理）。
    // 设置界面捕捉快捷键期间也要更新：否则捕捉结束时用户还按着 Ctrl，
    // 这里的状态却是旧值，接下来按组合键会失灵（得先松手再按一次才恢复）。
    //
    // 额外校准：锁屏（Win+L）、UAC 弹窗、切换桌面等时刻钩子收不到松手事件，
    // 修饰键状态会永久卡在「按着」—— 之后组合键永远匹配不上，表现就是
    // 「快捷键有时候按了没反应」。每次按键时如果钩子记录的状态匹配不上当前
    // 快捷键、而系统实时按键状态（GetAsyncKeyState）能匹配上，就说明状态卡死了，
    // 采用实时状态校准；平时仍以钩子记录为准（注入的修饰键重置不会干扰它）。
    let paused = ctx.paused.load(Ordering::Relaxed);
    let tracked = apply_mods(read_mods(ctx), vk, down);
    let mods = if down && !paused {
        // 校准：普通语音与插件语音两组组合都参与判定（哪一组被系统实时状态凑齐都算）
        let normal = current();
        let plugin = plugin_current();
        let mut physical = apply_mods(query_mods(), vk, down);
        // 被我们接管并吞掉的 Win 不会进入系统的实时按键状态，查询不到；
        // 这时要保留钩子自己的记账，否则「先 Win 后 Ctrl」会被校准坏。
        // 只看真正还按着的 Win（待补发 / 已收编 / 已补发且未松开）；
        // replayed_vk 是 Win+X 里那个普通主键，不代表 Win 还按着，不能把物理 Win 补成真。
        if owns_win_in_system(
            ctx.pending_win.load(Ordering::Relaxed),
            ctx.session_win.load(Ordering::Relaxed),
            ctx.replayed_win.load(Ordering::Relaxed),
        ) {
            physical.win = true;
        }
        let armed = ctx.armed.load(Ordering::Relaxed);
        resolve_mods_for_groups(normal, plugin, tracked, physical, vk, armed)
    } else {
        tracked
    };
    write_mods(ctx, mods);

    // 捕捉快捷键期间只维护状态，不触发也不吞键（按键要原样交给界面）。
    // **Win 键是唯一的例外**：它一按下（或松开）就会弹出开始菜单并抢走焦点，
    // 而捕捉逻辑一旦发现窗口失焦就立刻结束 —— 于是"按下 Win 的瞬间捕捉就没了"，
    // Ctrl+Win 永远录不上。所以捕捉期间必须把 Win 彻底吞掉：这样一来外壳什么
    // 都没看见，既不会弹开始菜单、也不会留下"Win 还按着"的假状态。
    // 顺带把「临时接管」的记账清掉：那次按下的 keyup 正好在这里被吞，
    // 留着的记账会在捕捉结束后拿着一次早已过期的 Win 去补发。
    if paused {
        // 先把"还按着的那次 hold"收掉。位置很讲究：必须在下面 Win 那一支**之前**
        // ——松开的是 Win 时那一支会直接 return，收尾就被跳过了，而默认组合
        // 就是 Ctrl+Win，先松 Win 再松 Ctrl 太常见了。
        if ctx.armed.load(Ordering::Relaxed) {
            reset_hold(ctx);
        }
        if classify_modifier(vk) == Some(ModKind::Win) {
            // 捕捉期间 Win 的按下和松开**一律吞掉**（不管当前快捷键里有没有它）。
            // 按下不吞的话，外壳会弹开始菜单并抢走焦点，捕捉当场结束 —— 主人就
            // 永远没法把快捷键改成含 Win 的组合，而且没有任何提示。
            // 按下和松开成对吞：外壳两个都没看见，不会留下"Win 还按着"的假状态。
            // 顺带把「临时接管」的记账清掉：那次按下的 keyup 正好在这里被吞，
            // 留着的记账会在捕捉结束后拿着一次早已过期的 Win 去补发。
            ctx.pending_win.store(0, Ordering::Relaxed);
            ctx.session_win.store(0, Ordering::Relaxed);
            ctx.replayed_win.store(0, Ordering::Relaxed);
            ctx.replayed_vk.store(0, Ordering::Relaxed);
            return LRESULT(1);
        }
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }

    // 录音中按 Esc = 取消本次录音（不输出文字、不留剪贴板）。
    // 只在正在录音时拦截，平时 Esc 原样放行给前台程序；按下和松开一起吞，
    // 避免前台只收到一个孤零零的松开事件。
    //
    // 例外：Esc 本身就是快捷键的触发键（主人录了 Ctrl+Esc 之类）时不能当取消 ——
    // 那时长按的自动重复会在录音开始后几百毫秒到达，这里一看到"录音中 + Esc"就把
    // 录音取消了，结果这个组合永远录不满半秒。正在被我们按住的那把 Esc 交给下面的
    // `decide` 照常处理（重复事件自然会被吞掉）。
    const VK_ESCAPE: u32 = 0x1B;
    if vk == VK_ESCAPE && ctx.held_vk.load(Ordering::Relaxed) != vk {
        let recording = ctx.recording.load(Ordering::Relaxed);
        let was_swallowed = ctx.esc_swallowed.load(Ordering::Relaxed);
        match esc_action(down, recording, was_swallowed) {
            EscAction::Cancel => {
                ctx.esc_swallowed.store(true, Ordering::Relaxed);
                let _ = ctx.tx.send(Cmd::Cancel);
                return LRESULT(1);
            }
            EscAction::Swallow => {
                ctx.esc_swallowed.store(false, Ordering::Relaxed);
                return LRESULT(1);
            }
            EscAction::Pass => {
                if down {
                    // 上一次 Esc 的松开丢了（锁屏/切桌面）时清掉欠账，
                    // 免得这次正常的 Esc 松开被误吞
                    ctx.esc_swallowed.store(false, Ordering::Relaxed);
                }
            }
        }
    }

    {
        let mods = read_mods(ctx);
        let hold = Hold {
            armed: ctx.armed.load(Ordering::Relaxed),
            armed_mode: mode_from_u32(ctx.armed_mode.load(Ordering::Relaxed)),
            armed_combo: unpack_hotkey(ctx.armed_combo.load(Ordering::Relaxed)),
            held_vk: ctx.held_vk.load(Ordering::Relaxed),
            pending_win: ctx.pending_win.load(Ordering::Relaxed),
            session_win: ctx.session_win.load(Ordering::Relaxed),
            replayed_win: ctx.replayed_win.load(Ordering::Relaxed),
            replayed_vk: ctx.replayed_vk.load(Ordering::Relaxed),
        };
        let decision = decide_with(current(), plugin_current(), mods, vk, down, hold);
        // Win+X 的补发按下还在队列里/执行中，物理松开就先到了：不能直接放行（那样系统先
        // 收到抬起、后收到注入的按下，键会卡住），而是吞掉原始松开、把抬起排到同一队列后面。
        let releasing_injected = !down
            && vk != 0
            && (hold.replayed_win == vk || hold.replayed_vk == vk)
            && REPLAY_PENDING.load(Ordering::Acquire);
        ctx.armed.store(decision.armed, Ordering::Relaxed);
        ctx.armed_mode
            .store(mode_to_u32(decision.armed_mode), Ordering::Relaxed);
        ctx.armed_combo
            .store(pack_hotkey(&decision.armed_combo), Ordering::Relaxed);
        ctx.held_vk.store(decision.held_vk, Ordering::Relaxed);
        ctx.pending_win
            .store(decision.pending_win, Ordering::Relaxed);
        ctx.session_win
            .store(decision.session_win, Ordering::Relaxed);
        ctx.replayed_win
            .store(decision.replayed_win, Ordering::Relaxed);
        ctx.replayed_vk
            .store(decision.replayed_vk, Ordering::Relaxed);

        // 还账：Win 的按下被我们接管了，主人真正想干的那件事交给**补发线程**去做
        // （见 `ReplayJob` 与 `replay_worker`）。
        //
        // 这里**绝不能自己注入**：低级键盘钩子回调必须在毫秒级返回，一旦被 `SendInput`
        // 拖过系统的 300ms 超时，Windows 会静默摘掉钩子（快捷键全废、Win 键乱弹，
        // 日志里什么都没有 —— 报告第 6 条）。回调里只做一件事：把任务丢进通道。
        // 状态在**这之前**已经写回（`decide` 的结果落过原子变量），所以补发线程稍后
        // 注入出来的事件被这个钩子重新收到时，看到的已经是落定的状态。
        if let Some(job) = replay_job(decision.replay, vk, kb.flags.0, kb.scanCode as u16) {
            if let Some(tx) = REPLAY_TX.get() {
                let is_win_then_key = matches!(job, ReplayJob::WinThenKey { .. });
                if is_win_then_key {
                    REPLAY_PENDING.store(true, Ordering::Release);
                }
                // `std::sync::mpsc::Sender::send` 不阻塞（无界队列），回调里用它是安全的
                if tx.send(job).is_err() && is_win_then_key {
                    REPLAY_PENDING.store(false, Ordering::Release);
                }
            }
        }
        let swallow_replayed_release = if releasing_injected {
            REPLAY_TX.get().is_some_and(|tx| {
                tx.send(ReplayJob::ReleaseKey {
                    vk,
                    scan: kb.scanCode as u16,
                    extended: kb.flags.0 & LLKHF_EXTENDED != 0,
                })
                .is_ok()
            })
        } else {
            false
        };

        match decision.trigger {
            Some(Trigger::Start) => {
                // 这里**不写日志**：低级键盘钩子必须在毫秒级返回，文件 I/O
                // 一旦卡住（杀软、磁盘忙），Windows 会悄悄摘掉这个钩子 ——
                // 表现就是"按键没反应、Win 键突然开始弹开始菜单"，且毫无提示。
                // 日志由会话线程在收到指令时补记（见 session::worker）。
                // 会话创建时确定输入模式：普通快捷键只识别、插件快捷键才调用插件。
                let mode = match decision.start_mode {
                    VoiceMode::Normal => crate::session::InputMode::Normal,
                    VoiceMode::Plugin => crate::session::InputMode::Plugin,
                };
                let _ = ctx.tx.send(Cmd::Start(mode));
            }
            Some(Trigger::Stop) => {
                let _ = ctx.tx.send(Cmd::Stop);
            }
            None => {}
        }
        if decision.swallow || swallow_replayed_release {
            return LRESULT(1);
        }
    }

    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// 从系统实时按键状态里读出此刻真正按住的修饰键。
///
/// 为什么不能只靠钩子自己数：锁屏 / UAC 安全桌面 / 切换桌面期间收不到键盘事件，
/// 钩子漏掉松手后状态会卡死（比如 Alt 一直算按着），之后所有组合键都匹配不上。
/// 这里用 GetAsyncKeyState 把左右变体都查一遍，纯粹的内存查询、不会卡住钩子回调。
fn query_mods() -> Mods {
    let down = |vk: VIRTUAL_KEY| unsafe { GetAsyncKeyState(vk.0 as i32) } as u16 & 0x8000 != 0;
    Mods {
        ctrl: down(VK_LCONTROL) || down(VK_RCONTROL),
        alt: down(VK_LMENU) || down(VK_RMENU),
        shift: down(VK_LSHIFT) || down(VK_RSHIFT),
        win: down(VK_LWIN) || down(VK_RWIN),
    }
}

/// 读出当前按住的修饰键
fn read_mods(ctx: &HookCtx) -> Mods {
    Mods {
        ctrl: ctx.ctrl.load(Ordering::Relaxed),
        alt: ctx.alt.load(Ordering::Relaxed),
        shift: ctx.shift.load(Ordering::Relaxed),
        win: ctx.win.load(Ordering::Relaxed),
    }
}

fn write_mods(ctx: &HookCtx, mods: Mods) {
    ctx.ctrl.store(mods.ctrl, Ordering::Relaxed);
    ctx.alt.store(mods.alt, Ordering::Relaxed);
    ctx.shift.store(mods.shift, Ordering::Relaxed);
    ctx.win.store(mods.win, Ordering::Relaxed);
}

/// 按一次按键事件更新修饰键状态（纯函数，便于单测）
pub fn apply_mods(mods: Mods, vk: u32, down: bool) -> Mods {
    match classify_modifier(vk) {
        Some(ModKind::Ctrl) => Mods { ctrl: down, ..mods },
        Some(ModKind::Alt) => Mods { alt: down, ..mods },
        Some(ModKind::Shift) => Mods {
            shift: down,
            ..mods
        },
        Some(ModKind::Win) => Mods { win: down, ..mods },
        None => mods,
    }
}

/// 修饰键分类 —— 单一事实来源。
///
/// 关键：Windows 低级键盘钩子上报的是**左右分开**的虚拟键码
/// （左 Ctrl = VK_LCONTROL 0xA2、右 Ctrl = VK_RCONTROL 0xA3 …），
/// 它**不会**上报通用的 VK_CONTROL(0x11)。之前就是漏了 0xA2，
/// 导致物理左 Ctrl 从未被记入状态，Ctrl+X 类快捷键全都失效。
pub fn classify_modifier(vk: u32) -> Option<ModKind> {
    MODIFIERS
        .iter()
        .find(|(key, _, _)| key.0 as u32 == vk)
        .map(|(_, kind, _)| *kind)
}

/// 修饰键表（唯一来源）：(虚拟键码, 归属, 是否扩展键)
/// 注入模块也用这张表生成"修饰键重置"，避免两处各写一份再走偏。
pub const MODIFIERS: [(VIRTUAL_KEY, ModKind, bool); 11] = [
    (VK_CONTROL, ModKind::Ctrl, false),
    (VK_LCONTROL, ModKind::Ctrl, false),
    (VK_RCONTROL, ModKind::Ctrl, true),
    (VK_MENU, ModKind::Alt, false),
    (VK_LMENU, ModKind::Alt, false),
    (VK_RMENU, ModKind::Alt, true),
    (VK_SHIFT, ModKind::Shift, false),
    (VK_LSHIFT, ModKind::Shift, false),
    (VK_RSHIFT, ModKind::Shift, true),
    (VK_LWIN, ModKind::Win, true),
    (VK_RWIN, ModKind::Win, true),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModKind {
    Ctrl,
    Alt,
    Shift,
    Win,
}

fn is_modifier(vk: u32) -> bool {
    classify_modifier(vk).is_some()
}

/// 这个键是不是"当前组合键**要求**按住的修饰键"。
///
/// 与 `is_modifier` 的区别：组合是 Ctrl+1 时按住 Ctrl+Shift+1 再松开 Shift，
/// Shift 虽然是修饰键、却不在组合里，松开它不该结束录音。
fn required_modifier(hk: Hotkey, vk: u32) -> bool {
    match classify_modifier(vk) {
        Some(ModKind::Ctrl) => hk.ctrl,
        Some(ModKind::Alt) => hk.alt,
        Some(ModKind::Shift) => hk.shift,
        Some(ModKind::Win) => hk.win,
        None => false,
    }
}

/// 钩子记录的状态和当前快捷键要求的修饰键是否完全一致（不能多按也不能少按）。
fn mods_match(hk: Hotkey, mods: Mods) -> bool {
    hk.ctrl == mods.ctrl && hk.alt == mods.alt && hk.shift == mods.shift && hk.win == mods.win
}

/// 校准修饰键状态：平时信任钩子自己的记录；只有它匹配不上快捷键、而系统实时
/// 按键状态能匹配上时，才说明钩子漏掉了松手事件（锁屏 / UAC / 别的钩子吞键），
/// 改用实时状态。现在运行时走 [`resolve_mods_for_groups`]（同时兼顾普通与插件两组），
/// 这里保留单组版本供单测钉住语义。
#[cfg(test)]
fn reconcile_mods(hk: Hotkey, tracked: Mods, physical: Mods) -> Mods {
    if mods_match(hk, tracked) || !mods_match(hk, physical) {
        tracked
    } else {
        physical
    }
}

/// 系统里是否还有被本程序接管、尚未松开的 Win（用于判断要不要用钩子记账补物理状态）。
///
/// 只看「还没补发给系统」的 Win（pending_win / session_win）。已经补发过的
/// replayed_win 不再需要补：它是否还按着由系统实时状态为准，否则补发后物理 Win
/// 已松开、但补发队列还没跑完时，会被误补成仍按着，单独按 Ctrl 就误触发 Ctrl+Win。
fn owns_win_in_system(pending_win: u32, session_win: u32, _replayed_win: u32) -> bool {
    pending_win != 0 || session_win != 0
}

/// 锁屏 / UAC / 切桌面可能让钩子漏收某个修饰键的松开：比如 Win 记账一直卡在“按着”，
/// 解锁后单按 Ctrl，`tracked` 恰好等于 Ctrl+Win，校准旧逻辑就直接当成快捷键触发。
///
/// 返回 true 的条件故意收得很窄：还没进入按住状态、此刻按下的是非 Win 修饰键、
/// 钩子记账会凑成整个快捷键、但系统实时状态凑不齐 —— 此时采用系统实时状态。
/// 按 Win 作为第二个键凑 Ctrl+Win 的情况不走这条路（Win 被我们吞掉，实时查询本来就可能看不到）。
/// 运行时走 [`resolve_mods_for_groups`]，这里保留供单测。
#[cfg(test)]
fn prefer_physical_on_modifier_down(
    hk: Hotkey,
    tracked: Mods,
    physical: Mods,
    vk: u32,
    armed: bool,
) -> bool {
    if armed || classify_modifier(vk).is_none() || classify_modifier(vk) == Some(ModKind::Win) {
        return false;
    }
    mods_match(hk, tracked) && !mods_match(hk, physical)
}

/// 对照普通语音与插件语音两组组合做实时状态校准：
///
/// - 如果钩子记账能匹配任一组、而系统实时状态不能匹配任何一组，说明是钩子漏了松手，
///   采用系统实时状态；
/// - 只有在「还没进入按住状态、按下的不是 Win 修饰键、且记账恰好凑满某一组组合」时
///   才替换，避免把正常按键误判成卡死。
fn resolve_mods_for_groups(
    normal: Hotkey,
    plugin: Option<Hotkey>,
    tracked: Mods,
    physical: Mods,
    vk: u32,
    armed: bool,
) -> Mods {
    let matches_any = |m: Mods| mods_match(normal, m) || plugin.is_some_and(|p| mods_match(p, m));
    let tracked_ok = matches_any(tracked);
    let physical_ok = matches_any(physical);
    // 窄条件：还没进入按住状态、按下的不是 Win 修饰键，而钩子记账凑满某组组合、
    // 系统实时状态却凑不齐 —— 认为钩子记账卡死，改用实时状态。
    if tracked_ok
        && !physical_ok
        && !armed
        && classify_modifier(vk).is_some_and(|k| k != ModKind::Win)
    {
        return physical;
    }
    if !tracked_ok && physical_ok {
        physical
    } else {
        tracked
    }
}

/// 当前按住的修饰键
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Mods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
}

/// 一次按住会话的输入模式（会话创建时确定，整场不变）。
///
/// `Normal` = 普通语音输入：只做识别、永远输出原文、不调用任何业务插件；
/// `Plugin` = 插件语音输入：识别完成后交给当前选定的文本处理插件处理。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VoiceMode {
    #[default]
    Normal,
    Plugin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    Start,
    Stop,
}

/// 钩子记的「按住说话」状态。
///
/// 抽成一个纯数据、当参数传进 [`decide`]：钩子回调本身没法单测，
/// 而"接管 Win 键"这套记账的正确性全在这里 —— 装进进程级静态变量就测不了
/// （并行跑的单例会互相污染），所以状态一律显式传递。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Hold {
    /// 正处于「按住说话」
    pub armed: bool,
    /// 本次按住来自哪一组快捷键（普通 / 插件）；整场会话不变
    pub armed_mode: VoiceMode,
    /// 本次按住实际使用的组合（用于松开判定：松掉组合里要求的修饰键/主键即停止）
    pub armed_combo: Hotkey,
    /// 触发键的 keydown 被我们吞过（决定它的 keyup 是否也吞）。0 = 没有
    pub held_vk: u32,
    /// 被我们临时接管的 Win 键（0 = 没有）：还欠一次补发，
    /// 因为主人可能只是想按 Win 打开开始菜单，也可能正在按 Win+X
    pub pending_win: u32,
    /// 已被收编进本次「按住说话」的 Win 键（0 = 没有）：松开照吞、不补发
    pub session_win: u32,
    /// 已经作为 Win+X 补发给系统、物理键还按着的 Win 键（0 = 没有）
    pub replayed_win: u32,
    /// 已经作为 Win+X 补发给系统、物理键还按着的主键（0 = 没有）
    pub replayed_vk: u32,
}

/// 需要钩子替主人补发的事件。
///
/// 起因：组合里带 Win 时，Win 的按下**必须由我们接管**（见 [`Hold::pending_win`]），
/// 接管之后就欠系统一次"真正的 Win 按键"，得在搞清楚主人想干什么时还回去：
/// - 只按了 Win（想打开开始菜单）→ 补一整套按下+松开；
/// - 按了 Win+X（想用系统组合键）→ 补 Win 按下 + 当前键的按下。
///
/// 两种补法都是拿注入探针在真机上实测出来的：补一整套 Win 按下+松开，开始菜单
/// 会正常弹出；而"Win 按下 + 当前键"必须**同一次 `SendInput` 提交** ——
/// 分两次提交、或者先把当前键放行再补 Win，外壳都会先收到那个键，组合键不生效
/// （探针 C2 就是这么失效的）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Replay {
    /// 什么都不用补
    #[default]
    None,
    /// 补一整套 Win 按下+松开（参数 = 要补的 Win 键码）
    WinPress(u32),
    /// 一次提交「Win 按下 + 当前键按下」（参数 = 要补的 Win 键码）
    WinThenCurrentKey(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decision {
    pub trigger: Option<Trigger>,
    /// `trigger == Some(Trigger::Start)` 时的输入模式（普通 / 插件）
    pub start_mode: VoiceMode,
    /// 处理之后是否处于「按住中」状态
    pub armed: bool,
    /// 处理之后本次按住来自哪一组快捷键（整场会话不变）
    pub armed_mode: VoiceMode,
    /// 处理之后本次按住使用的组合（松开判定用）
    pub armed_combo: Hotkey,
    /// 是否吞掉这个按键（命中组合键时吞掉，避免 Ctrl+1 触发浏览器切标签，
    /// 也避免 Ctrl+Win 弹出开始菜单）
    pub swallow: bool,
    /// 处理之后触发键是否仍处于「我们吞过它的 keydown」状态（0 = 没有）
    pub held_vk: u32,
    /// 处理之后临时接管的 Win 键（0 = 没有，见 [`Hold::pending_win`]）
    pub pending_win: u32,
    /// 处理之后收编进本次按住的 Win 键（0 = 没有，见 [`Hold::session_win`]）
    pub session_win: u32,
    /// 处理之后已补发且仍按着的 Win 键（0 = 没有，见 [`Hold::replayed_win`]）
    pub replayed_win: u32,
    /// 处理之后已补发且仍按着的主键（0 = 没有，见 [`Hold::replayed_vk`]）
    pub replayed_vk: u32,
    /// 需要补发的事件（不补就等于把主人的 Win 按键吃掉了）
    pub replay: Replay,
}

/// 状态原样保留、不触发、不补发的决策（绝大多数按键走这条）
fn keep(hold: Hold, swallow: bool, replay: Replay) -> Decision {
    after_keyup(hold, swallow, None, replay)
}

/// 组装一次 keyup 决策：`after` = 结算过"谁的 keyup 该吞"之后的状态。
///
/// 抽出来是为了别让每个 keyup 分支都重列七个字段 —— 那种写法一旦加一个状态字段，
/// 四个分支都要改，漏一个就是一个静默的行为差异。
fn after_keyup(after: Hold, swallow: bool, trigger: Option<Trigger>, replay: Replay) -> Decision {
    Decision {
        trigger,
        start_mode: after.armed_mode,
        armed: after.armed,
        armed_mode: after.armed_mode,
        armed_combo: after.armed_combo,
        swallow,
        held_vk: after.held_vk,
        pending_win: after.pending_win,
        session_win: after.session_win,
        replayed_win: after.replayed_win,
        replayed_vk: after.replayed_vk,
        replay,
    }
}

/// 某个组合是否在本次按键事件上"凑齐"（纯修饰键组合看修饰键是否匹配，否则看主键）。
fn combo_hits(combo: Hotkey, mods: Mods, vk: u32) -> bool {
    if !mods_match(combo, mods) {
        return false;
    }
    if combo.is_pure_modifiers() {
        is_modifier(vk)
    } else {
        vk == combo.vk
    }
}

/// 判定逻辑抽成纯函数：钩子回调本身没法单元测试，
/// 而「按住说话」的正确性全靠这里（这块之前没人看着，就出过问题）。
///
/// `hold` = 处理之前的状态（见 [`Hold`]）。返回值除了"触不触发、吞不吞"，
/// 还带上处理之后的状态和**要补发给系统的事件**（[`Replay`]）。
///
/// 两条基础规则没变：
/// - keyup 只吞自己吞过 keydown 的那几个键 —— 裸按触发键（没按修饰键）时 keydown
///   已经放行给前台程序了，keyup 也必须放行，否则在游戏等跟踪 keyup 的程序里
///   表现为按键卡住；
/// - `hk.vk == 0` 是**纯修饰键组合**（如默认的 Ctrl+Win）：凑齐全部修饰键的那次
///   按下开始录音、松开**组合里要求**的任一修饰键结束录音。
///
/// 新增的是 Win 键的接管（组合里含 Win 时）。为什么非得接管，而不是"凑不齐就放行"：
/// 只要那次 Win 按下被放行，外壳就记住了"Win 按下过"，之后**没有任何办法**让它忘掉 ——
///   - 松开时让它过去 → 开始菜单弹出、抢走焦点，主人这次识别结果一个字都打不进
///     目标程序（他报的就是"突然断开，然后像只按着 Win 那样弹出开始界面"）；
///   - 把松开吞掉 → 外壳以为 Win 一直按着，之后主人随便敲个字母都会触发 Win+X
///     （打开资源管理器），比弹一下开始菜单更糟。
///
/// 两条都用注入探针在真机上实测确认过，所以只剩一条路：**按下就接管，事后按主人
/// 真正的意图补发**（[`Replay`]）——顺序无关，先 Ctrl 后 Win、先 Win 后 Ctrl 都对。
#[cfg(test)]
pub fn decide(hk: Hotkey, mods: Mods, vk: u32, down: bool, hold: Hold) -> Decision {
    decide_with(hk, None, mods, vk, down, hold)
}

/// 同 [`decide`]，但同时监听普通语音组合与（可选的）插件语音组合。
///
/// 两组组合各自独立：按哪个组合就用哪种输入模式，整场会话不变；
/// 插件语音组合未启用时传 `None`，完全不参与匹配。
pub fn decide_with(
    hk: Hotkey,
    plugin_hk: Option<Hotkey>,
    mods: Mods,
    vk: u32,
    down: bool,
    hold: Hold,
) -> Decision {
    let is_win = classify_modifier(vk) == Some(ModKind::Win);
    // 只有启用的组合里带 Win 时才接管 Win 键
    let owns_win = hk.win || plugin_hk.is_some_and(|p| p.win);

    if down {
        // Win+X 已经补发出去、物理 Win 还按着：之后的 Win keydown 只是系统自动重复，
        // 吞掉即可 —— 不能再记成一次新的 pending/收编，否则松手会多弹开始菜单，
        // 或把系统里那次补发的 Win↓ 的抬起吞掉，让 Win 永远卡在按下状态。
        if owns_win && is_win && vk != 0 && hold.replayed_win == vk {
            return keep(hold, true, Replay::None);
        }
        // Win+X 的主键补发后同理：自动重复继续吞，不能放出去多打字符或重复触发组合键。
        if vk != 0 && hold.replayed_vk == vk {
            return keep(hold, true, Replay::None);
        }
        // 命中哪一组就用哪种模式；若两组同为当前组合（配置异常），普通输入优先。
        let hit = if combo_hits(hk, mods, vk) {
            Some((hk, VoiceMode::Normal))
        } else {
            plugin_hk
                .filter(|p| combo_hits(*p, mods, vk))
                .map(|p| (p, VoiceMode::Plugin))
        };
        if let Some((combo, mode)) = hit {
            // 组合凑齐了：临时接管的那次 Win 就此**收编**进本次按住 ——
            // 它现在是快捷键的一部分，松开时照吞，绝不补发（补发=弹开始菜单）
            let session_win = if hold.pending_win != 0 {
                hold.pending_win
            } else {
                hold.session_win
            };
            return Decision {
                // 长按时系统会重复发 keydown，不能重复触发；模式在创建会话时确定，整场不变
                trigger: if hold.armed {
                    None
                } else {
                    Some(Trigger::Start)
                },
                start_mode: if hold.armed { hold.armed_mode } else { mode },
                swallow: true,
                armed: true,
                armed_mode: if hold.armed { hold.armed_mode } else { mode },
                armed_combo: if hold.armed { hold.armed_combo } else { combo },
                // 纯修饰键组合（Ctrl+Win / Win+Alt）下，两个修饰键都会发长按自动重复：
                // 记住**最先**吞掉的那个键就行。以前每次重复都把这里改写成当前键，
                // 另一个键的 keyup 就不再被吞（会漏给外壳）；录音中的重复事件
                // 必须保持原记录不动。
                held_vk: if hold.armed && hold.held_vk != 0 {
                    hold.held_vk
                } else {
                    vk
                },
                pending_win: 0,
                session_win,
                replayed_win: hold.replayed_win,
                replayed_vk: hold.replayed_vk,
                replay: Replay::None,
            };
        }
        // 之前已经吞过这个键的 keydown（它是本次按住的一部分）：系统之后发来的
        // 长按自动重复必须继续吞。此时可能已经有修饰键先松开了（`mods_ok` 变成
        // false）：若把重复的 keydown 放给别人、却在下一次 keyup 时按 `held_vk`
        // 吞掉，前台只会收到按下收不到松开（修饰键卡住）；非修饰键则会漏出
        // `1111` 这类多余字符。录音可能已由先松开的修饰键结束，记账一个都不改。
        if vk != 0 && hold.held_vk == vk {
            return keep(hold, true, Replay::None);
        }
        // Win 的按下、且组合里要用 Win：一律接管（原因见上面的长注释）。
        // 已经开始录音之后过来的 Win 事件只可能是长按的自动重复 —— 那时它早就被
        // 收编进本次按住了，继续吞、记账一个字都不改（这里绝不能再记成"欠一次补发"，
        // 否则录音途中的自动重复会攒下一笔账，随后被随手一个字母触发成 Win+X）。
        if owns_win && is_win {
            if hold.armed || hold.session_win == vk || hold.held_vk == vk {
                return keep(hold, true, Replay::None);
            }
            // 第一次按下：先记下来，暂不补发（主人可能正要按 Ctrl/Alt）
            return keep(
                Hold {
                    pending_win: if hold.pending_win == 0 {
                        vk
                    } else {
                        hold.pending_win
                    },
                    ..hold
                },
                true,
                Replay::None,
            );
        }
        // 还欠着一次 Win 按下的时候，主人按了别的键（非修饰键）：他要用的是
        // Win+X 这类系统组合键 —— 把这次按下整套补给他（Win 与当前键必须一次提交）。
        // 两个附加条件都不是多余的：
        // - `mods.win`：那次 Win 必须**现在还按着**。这挡的是"账被打扫成半截"的情况
        //   （换键、捕捉结束时刚好撞上按键事件）—— 过期的账绝不能补出系统组合键；
        // - `!hold.armed`：录音途中绝不补发组合键，宁可这一次按键没生效。
        if hold.pending_win != 0 && mods.win && !hold.armed && !is_modifier(vk) {
            return keep(
                Hold {
                    pending_win: 0,
                    replayed_win: hold.pending_win,
                    replayed_vk: vk,
                    ..hold
                },
                true,
                Replay::WinThenCurrentKey(hold.pending_win),
            );
        }
        return keep(hold, false, Replay::None);
    }

    // —— keyup ——
    // 只吞自己吞过 keydown 的那几个键：触发键、以及被收编进本次按住的 Win
    // （`vk != 0` 是给注入事件留的保险：KEYEVENTF_UNICODE 的 vkCode 就是 0，
    // 别把"没有键"当成"就是这个键"）
    let mut after = hold;
    let swallow = vk != 0 && (hold.held_vk == vk || hold.session_win == vk);
    if vk != 0 && hold.held_vk == vk {
        after.held_vk = 0;
    }
    if vk != 0 && hold.session_win == vk {
        after.session_win = 0;
    }
    // 已补发 Win+X 的那次 Win：物理松开必须放行，系统才会抬起注入的 Win↓。
    if vk != 0 && hold.replayed_win == vk {
        after.replayed_win = 0;
    }
    if vk != 0 && hold.replayed_vk == vk {
        after.replayed_vk = 0;
    }

    // 单独一次 Win 的按下被我们接管了，现在主人松开了它 —— 他就是想打开开始菜单
    // （组合一直没凑齐，否则这次 Win 早就被收编了）。吞掉原始松开、补一整套
    // Win 按下+松开，开始菜单照常弹出，而且系统里 Win 的状态自此是干净的。
    if owns_win && is_win && vk != 0 && hold.pending_win == vk {
        after.pending_win = 0;
        return after_keyup(after, true, None, Replay::WinPress(vk));
    }

    // 松开这个组合的"主键"就结束录音。纯修饰键组合没有主键，
    // 松掉组合里要求的任一修饰键就等于松开了它。
    // 用本次按住开始时确定的那一组组合来判定（普通 / 插件各自独立，整场不变）。
    let active = if hold.armed { hold.armed_combo } else { hk };
    let released_main = if active.is_pure_modifiers() {
        required_modifier(active, vk)
    } else {
        vk == active.vk
    };
    if released_main {
        after.armed = false;
        return after_keyup(
            after,
            swallow,
            hold.armed.then_some(Trigger::Stop),
            Replay::None,
        );
    }
    // 先松开修饰键（例如先放 Ctrl 再放 1）也要结束录音
    if hold.armed && required_modifier(active, vk) {
        after.armed = false;
        return after_keyup(after, swallow, Some(Trigger::Stop), Replay::None);
    }
    after_keyup(after, swallow, None, Replay::None)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 录音中按 Esc 才取消；平时 Esc 原样放行；取消时的按下和松开都要吞。
    #[test]
    fn esc_cancels_only_while_recording_and_swallows_its_keyup() {
        assert_eq!(esc_action(true, true, false), EscAction::Cancel);
        assert_eq!(
            esc_action(false, true, true),
            EscAction::Swallow,
            "取消录音时按下的 Esc，松开也必须吞掉，否则前台只收到半个按键"
        );
        assert_eq!(
            esc_action(true, false, false),
            EscAction::Pass,
            "没在录音时 Esc 必须原样放行（关闭弹窗等操作还要用）"
        );
        assert_eq!(esc_action(false, false, false), EscAction::Pass);
        // 松开事件丢了之后，下次正常 Esc 按下会清掉欠账并放行
        assert_eq!(esc_action(true, false, true), EscAction::Pass);
    }

    /// 回归（录音途中改键/保存 → 麦克风停不下来）：`set_current` 会清掉"按住中"
    /// 的记账，而会话只认"松开" —— 不补一个 Stop，麦克风与推流会一直开着
    /// （普通录音没有时长上限），只剩托盘菜单能停。
    #[test]
    fn resetting_the_hold_while_recording_stops_the_session() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let ctx = HookCtx {
            tx,
            paused: Arc::new(AtomicBool::new(false)),
            recording: Arc::new(AtomicBool::new(false)),
            esc_swallowed: AtomicBool::new(false),
            ctrl: AtomicBool::new(true),
            alt: AtomicBool::new(false),
            shift: AtomicBool::new(false),
            win: AtomicBool::new(true),
            armed: AtomicBool::new(true), // 正在录音
            held_vk: AtomicU32::new(0x5B),
            pending_win: AtomicU32::new(0),
            session_win: AtomicU32::new(0x5B),
            replayed_win: AtomicU32::new(0x5B),
            replayed_vk: AtomicU32::new(0x45),
            armed_mode: AtomicU32::new(MODE_NORMAL),
            armed_combo: AtomicU32::new(0),
        };

        reset_hold(&ctx);

        assert!(!ctx.armed.load(Ordering::Relaxed));
        assert_eq!(ctx.held_vk.load(Ordering::Relaxed), 0);
        assert_eq!(ctx.session_win.load(Ordering::Relaxed), 0);
        assert_eq!(ctx.replayed_win.load(Ordering::Relaxed), 0);
        assert_eq!(ctx.replayed_vk.load(Ordering::Relaxed), 0);
        assert!(
            matches!(rx.try_recv(), Ok(Cmd::Stop)),
            "刚才确实在录音，必须补一个 Stop，否则麦克风停不下来"
        );
    }

    /// 没在录音时清记账**不许**发 Stop：`set_current` 每次保存设置都会被调用，
    /// 每次都发一个 Stop 只会往日志里灌"当前没在录音，已忽略"这种噪音。
    #[test]
    fn resetting_an_idle_hold_sends_nothing() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let ctx = HookCtx {
            tx,
            paused: Arc::new(AtomicBool::new(false)),
            recording: Arc::new(AtomicBool::new(false)),
            esc_swallowed: AtomicBool::new(false),
            ctrl: AtomicBool::new(false),
            alt: AtomicBool::new(false),
            shift: AtomicBool::new(false),
            win: AtomicBool::new(false),
            armed: AtomicBool::new(false), // 没在录音
            held_vk: AtomicU32::new(0),
            pending_win: AtomicU32::new(0),
            session_win: AtomicU32::new(0),
            replayed_win: AtomicU32::new(0),
            replayed_vk: AtomicU32::new(0),
            armed_mode: AtomicU32::new(MODE_NORMAL),
            armed_combo: AtomicU32::new(0),
        };

        reset_hold(&ctx);

        assert!(
            rx.try_recv().is_err(),
            "没在录音就不该发 Stop（每次保存设置都会走到这里）"
        );
    }

    /// 三处"默认快捷键"必须说的是同一个组合：配置文件里的字符串
    /// （`config::Config::default().hotkey`）、`Hotkey::default()`、
    /// 以及进程级静态变量里的初值（钩子真正在等的那个）。
    ///
    /// 为什么值得钉住：改一处漏两处，就会出现"界面显示 Ctrl+Win、钩子却在等别的
    /// 组合"，表现是"按了没反应"，而代码里怎么读都自洽 —— 最难查的那类。
    #[test]
    fn the_default_hotkey_is_the_same_in_all_three_places() {
        let from_config =
            parse(&crate::config::Config::default().hotkey).expect("默认快捷键必须能解析");
        assert_eq!(
            from_config,
            Hotkey::default(),
            "config 里的默认值和 Hotkey::default() 不一致"
        );
        assert_eq!(
            mods_bits(&from_config),
            CURRENT_MODS.load(Ordering::Relaxed),
            "静态变量里的默认修饰键与 Hotkey::default() 不一致"
        );
        assert_eq!(
            from_config.vk,
            CURRENT_VK.load(Ordering::Relaxed),
            "静态变量里的默认主键与 Hotkey::default() 不一致"
        );
    }

    #[test]
    fn parses_common_combos() {
        let hk = parse("ctrl+1").unwrap();
        assert!(hk.ctrl && !hk.alt && hk.vk == 0x31);
        assert_eq!(hk.display(), "Ctrl + 1");
        assert_eq!(hk.to_config(), "ctrl+1");

        let hk = parse("Ctrl+Shift+F9").unwrap();
        assert!(hk.ctrl && hk.shift && hk.vk == 0x78);
        assert_eq!(hk.to_config(), "ctrl+shift+f9");

        assert!(parse("alt+space").unwrap().alt);
    }

    #[test]
    fn rejects_bad_input() {
        assert!(parse("1").is_err()); // 无修饰键的普通键
        assert!(parse("ctrl").is_err()); // 只有一个修饰键、又没有主键
        assert!(parse("ctrl+a+b").is_err()); // 多个主键
        assert!(parse("ctrl+f99").is_err());
        assert!(parse("f9").is_ok()); // 功能键可单独用
        assert!(parse("ctrl+win").is_ok()); // 纯修饰键组合（默认值）
        assert!(parse("win").is_err()); // 单个 Win 不许当快捷键（会弄坏开始菜单）
    }

    /// 默认值必须能解析回它自己 —— 默认组合是纯修饰键（没有主键），
    /// 序列化少写一块或解析少认一步，都会让"默认值"变成开机就报错的配置
    #[test]
    fn default_hotkey_roundtrips() {
        let d = Hotkey::default();
        assert_eq!(d.display(), "Ctrl + Win");
        assert_eq!(d.to_config(), "ctrl+win");
        let back = parse(&d.to_config()).expect("默认快捷键必须能被解析回来");
        assert_eq!(back, d);
    }

    /// 用户实际用的组合：Ctrl + 反引号（曾经因为"保存后没同步给钩子"而失效）
    ///
    /// 这里**刻意不调 `apply_from_config` / 不断言 `current()`**：
    /// 那两个都读写进程级静态变量 `CURRENT_VK`/`CURRENT_MODS`，单测并行跑时
    /// 会污染其他用例（这个坑踩过一次）。要验证"应用后钩子拿到的就是刚设置的
    /// 组合"，覆盖点拆成两半 —— 解析这半在下面用纯函数测，位打包那半由
    /// `mods_bits_round_trips_through_unpack` 覆盖；`apply_from_config` 本身
    /// 只剩 parse + set_current 两行接线。
    #[test]
    fn parses_user_hotkey_and_serializes_it_back() {
        let hk = parse("ctrl+`").unwrap();
        assert_eq!(hk.vk, 0xC0);
        assert!(hk.ctrl);
        assert_eq!(hk.to_config(), "ctrl+`");
    }

    /// 主键总表必须自洽：录（egui 按键 → 键码）、写（键码 → 名字）、
    /// 读（名字 → 键码）三道关要能往返走通。
    ///
    /// 这条守的是"录了等于没录"这类事故：分号以前录得出来，却被写成 `VKBA`，
    /// 保存时解析报「不支持的按键」，主人只会看到快捷键莫名其妙没生效。
    /// 表里任何一行写错（键码、名字对不上），这里都会当场炸出来。
    #[test]
    fn main_key_table_round_trips() {
        for &(key, vk, name) in MAIN_KEYS {
            assert_eq!(egui_key_to_vk(key), Some(vk), "{name} 的录键映射对不上");
            assert_eq!(vk_name(vk), name, "0x{vk:02X} 的名字对不上");
            assert_eq!(key_vk(name).unwrap(), vk, "{name} 解析不回来");
            assert_eq!(
                key_vk(&name.to_lowercase()).unwrap(),
                vk,
                "配置里存的是小写，必须也认"
            );
            let hk = parse(&format!("ctrl+{}", name.to_lowercase())).expect("每个主键都要能用");
            assert_eq!(hk.vk, vk, "{name} 解析出来的键码不对");
        }
    }

    /// 组合方式不设白名单：三个、四个修饰键的组合也要能用
    #[test]
    fn parses_three_and_four_modifier_combos() {
        let all = parse("ctrl+alt+shift+win").unwrap();
        assert!(all.ctrl && all.alt && all.shift && all.win && all.is_pure_modifiers());
        assert_eq!(
            parse("ctrl+win+shift").unwrap().display(),
            "Ctrl + Shift + Win"
        );
        // 写法顺序不影响结果（主人手写配置时可能按任意顺序写）
        assert_eq!(parse("win+ctrl").unwrap().to_config(), "ctrl+win");
        assert_eq!(parse("win+alt").unwrap().to_config(), "win+alt");
        assert_eq!(parse("alt+win").unwrap().display(), "Win + Alt");
    }

    /// egui 0.35 会为左右 Ctrl / Win 发出按键事件，捕捉时必须把它们
    /// **当修饰键跳过**，而不是当成"不支持的主键"。
    ///
    /// 认错的表现很隐蔽：主人刚按下 Ctrl 的瞬间捕捉就报错并清空半截状态，
    /// 于是 Ctrl+Win 永远录不出来 —— 这正是主人报的那个 bug。
    #[test]
    fn egui_modifier_variants_are_recognized() {
        for key in [
            egui::Key::ShiftLeft,
            egui::Key::ShiftRight,
            egui::Key::ControlLeft,
            egui::Key::ControlRight,
            egui::Key::AltLeft,
            egui::Key::AltRight,
            egui::Key::SuperLeft,
            egui::Key::SuperRight,
        ] {
            assert!(is_modifier_key(key), "{key:?} 是修饰键，不能被当成主键");
        }
        assert!(!is_modifier_key(egui::Key::A));
        assert!(!is_modifier_key(egui::Key::PageUp));
        // 修饰键也不能被当成"支持的主键"，否则 Ctrl 会被写进组合的主键位
        assert_eq!(egui_key_to_vk(egui::Key::ControlLeft), None);
        assert_eq!(egui_key_to_vk(egui::Key::SuperLeft), None);
    }

    /// `CURRENT_MODS` 的位打包必须能被解包还原成同一个组合
    /// （打包/解包写偏一个位，就会出现"保存后快捷键设置看着对、实际不生效"）
    #[test]
    fn mods_bits_round_trips_through_unpack() {
        for bits in 0u32..16 {
            let (ctrl, alt, shift, win) = unpack_mods(bits);
            let hk = Hotkey {
                ctrl,
                alt,
                shift,
                win,
                vk: 0x31,
            };
            assert_eq!(mods_bits(&hk), bits, "位 {bits:04b} 打包回去不一致");
        }
    }

    /// Win 键补发的任务映射：钩子回调里**不再自己注入**，而是把任务交给补发线程。
    ///
    /// 回归（报告第 6 条）：回调里直接 `SendInput`，一旦被卡过系统 300ms 的超时，
    /// Windows 会静默摘掉钩子（快捷键全废、Win 键乱弹，日志里什么都没有）。
    /// 这条用例把"该补什么"钉死，剩下的交给线程池。
    #[test]
    fn replay_jobs_are_built_from_the_decision() {
        assert_eq!(
            replay_job(Replay::None, 0x45, 0, 0x12),
            None,
            "不用补就什么都不发"
        );
        assert_eq!(
            replay_job(Replay::WinPress(0x5B), 0x5B, 0, 0),
            Some(ReplayJob::WinPress { win: 0x5B }),
            "单独按 Win：补一整套按下+松开"
        );
        assert_eq!(
            replay_job(Replay::WinThenCurrentKey(0x5B), 0x45, LLKHF_EXTENDED, 0x12),
            Some(ReplayJob::WinThenKey {
                win: 0x5B,
                vk: 0x45,
                scan: 0x12,
                extended: true
            }),
            "Win+E：一次提交「Win 按下 + 当前键」，扫描码与扩展位要照原样带过去"
        );
        assert_eq!(
            replay_job(Replay::WinThenCurrentKey(0x5C), 0x25, 0, 0x4B),
            Some(ReplayJob::WinThenKey {
                win: 0x5C,
                vk: 0x25,
                scan: 0x4B,
                extended: false
            }),
            "不带扩展位时也要如实报 false（右 Win + 方向键以外的键）"
        );
    }

    /// 钩子没装上时必须报给界面。
    ///
    /// 回归（报告第 8 条）：`SetWindowsHookExW` 失败以前只写日志，程序"一切正常" ——
    /// 托盘、设置窗都在，实际一个键都没接管，主人只会觉得"按快捷键没反应"。
    #[test]
    fn hook_install_failure_is_reported_to_the_ui() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Cmd>();
        report_hook_failure(&tx, "SetWindowsHookExW 失败");
        match rx.try_recv() {
            Ok(Cmd::StartupFailure(msg)) => {
                assert!(msg.contains("SetWindowsHookExW"), "失败原因要带上：{msg}");
                assert!(msg.contains("快捷键"), "要说清楚后果（按键没反应）：{msg}");
            }
            other => panic!("钩子装不上时必须上报一条启动失败，实际：{other:?}"),
        }
    }

    const CTRL: Mods = Mods {
        ctrl: true,
        alt: false,
        shift: false,
        win: false,
    };
    const NONE: Mods = Mods {
        ctrl: false,
        alt: false,
        shift: false,
        win: false,
    };
    /// 默认组合（Ctrl+Win）要求的修饰键状态
    const CTRL_WIN: Mods = Mods {
        ctrl: true,
        alt: false,
        shift: false,
        win: true,
    };
    /// 只按着 Win
    const WIN_ONLY: Mods = Mods {
        ctrl: false,
        alt: false,
        shift: false,
        win: true,
    };

    /// 什么都没按的初始状态
    fn idle() -> Hold {
        Hold::default()
    }

    /// 把上一次的决策结果接着喂给下一次 —— 钩子里就是这么在事件之间传递状态的
    fn next(d: Decision) -> Hold {
        Hold {
            armed: d.armed,
            armed_mode: d.armed_mode,
            armed_combo: d.armed_combo,
            held_vk: d.held_vk,
            pending_win: d.pending_win,
            session_win: d.session_win,
            replayed_win: d.replayed_win,
            replayed_vk: d.replayed_vk,
        }
    }

    #[test]
    fn press_and_release_triggers_start_then_stop() {
        let hk = parse("ctrl+1").unwrap();
        // 按下 1
        let d = decide(hk, CTRL, 0x31, true, idle());
        assert_eq!(d.trigger, Some(Trigger::Start));
        assert!(d.swallow, "命中组合必须吞键，否则浏览器会切标签");
        assert!(d.armed);
        // 长按重复 keydown 不再重复开始
        let d2 = decide(hk, CTRL, 0x31, true, next(d));
        assert_eq!(d2.trigger, None);
        // 松开 1
        let d3 = decide(hk, CTRL, 0x31, false, next(d2));
        assert_eq!(d3.trigger, Some(Trigger::Stop));
        assert!(d3.swallow, "吞过 keydown 的键，keyup 也要吞");
        assert!(!d3.armed);
    }

    #[test]
    fn user_backtick_hotkey_works_with_ctrl_held() {
        let hk = parse("ctrl+`").unwrap();
        let start = decide(hk, CTRL, 0xC0, true, idle());
        assert_eq!(start.trigger, Some(Trigger::Start));
        let stop = decide(hk, CTRL, 0xC0, false, next(start));
        assert_eq!(stop.trigger, Some(Trigger::Stop));
        assert!(stop.swallow);
    }

    /// 默认组合「Ctrl + Win」的**常规**按法（先 Ctrl 后 Win）。
    ///
    /// 覆盖三件必须同时成立的事：
    /// 1. 只按 Ctrl 必须放行 —— 否则 Ctrl+C 这类全废；
    /// 2. 凑齐 Ctrl+Win 的那次按下必须**吞掉** —— 放行 Win 就会弹出开始菜单抢走焦点，
    ///    字根本打不进主人正在用的程序；
    /// 3. 长按不放时系统重复发 keydown，必须继续吞；
    /// 4. 松开时吞掉 Win 的 keyup，且**不补发**任何东西（补发=弹开始菜单）。
    #[test]
    fn pure_modifier_combo_ctrl_win() {
        let hk = parse("ctrl+win").unwrap();
        assert!(hk.is_pure_modifiers(), "ctrl+win 不该有主键");
        assert_eq!(hk.display(), "Ctrl + Win");
        assert_eq!(hk.to_config(), "ctrl+win");

        // 先按 Ctrl（组合还没凑齐）：放行
        let ctrl_only = decide(hk, CTRL, 0xA2, true, idle());
        assert_eq!(ctrl_only.trigger, None);
        assert!(
            !ctrl_only.swallow,
            "组合没凑齐时按 Ctrl 不能吞（会影响 Ctrl+C 等）"
        );

        // 再按 Win：凑齐 → 开始录音，并且必须吞掉 Win
        let start = decide(hk, CTRL_WIN, 0x5B, true, next(ctrl_only));
        assert_eq!(start.trigger, Some(Trigger::Start));
        assert!(start.swallow, "必须吞掉 Win，否则开始菜单会弹出来抢焦点");
        assert_eq!(start.held_vk, 0x5B, "要记住吞的是 Win，它的 keyup 也得吞");
        assert!(start.armed);

        // 长按重复 keydown：继续吞、不重复触发
        let repeat = decide(hk, CTRL_WIN, 0x5B, true, next(start));
        assert_eq!(repeat.trigger, None, "长按不能重复开始录音");
        assert!(repeat.swallow, "长按时重复的 Win keydown 也必须继续吞");

        // 松开 Win：结束录音，吞掉 Win 的 keyup，且不补发
        let stop = decide(hk, CTRL, 0x5B, false, next(repeat));
        assert_eq!(stop.trigger, Some(Trigger::Stop));
        assert!(
            stop.swallow,
            "Win 的 keydown 吞了，keyup 也得吞，否则会弹开始菜单"
        );
        assert_eq!(stop.replay, Replay::None, "这里补发就等于把开始菜单弹出来");
        assert!(!stop.armed);
        assert_eq!(stop.held_vk, 0, "Win 的 keyup 已经处理过，不该再留着");
    }

    /// **主人报的那个 bug 的回归点**：先按 Win、后按 Ctrl（顺序不巧）。
    ///
    /// 旧实现里 Win 的按下会原样放给外壳（那时组合还没凑齐），而松开时又不吞
    /// （记账已经被 Ctrl 顶掉了）——外壳于是看到了一次**完整、独立**的 Win 按键，
    /// 开始菜单随之弹出抢走焦点，表现就是主人说的
    /// "按住 Ctrl+Win 说话时突然断开，然后像只按着 Win 那样弹出开始界面"。
    ///
    /// 现在：Win 的按下被接管 → 凑齐时收编 → 全程没有任何一次 Win 事件落到外壳，
    /// 所以整条路径上**一次补发都不该出现**（补发就是弹开始菜单）。
    #[test]
    fn win_pressed_before_ctrl_never_leaks_to_the_shell() {
        let hk = parse("ctrl+win").unwrap();

        // 先按 Win：只记下来，还不补发（主人可能正要按 Ctrl）
        let win_down = decide(hk, WIN_ONLY, 0x5B, true, idle());
        assert_eq!(win_down.trigger, None, "只按 Win 不能开始录音");
        assert!(win_down.swallow, "Win 的按下必须接管");
        assert_eq!(win_down.pending_win, 0x5B);
        assert_eq!(win_down.replay, Replay::None);

        // 再按 Ctrl：组合凑齐 → 开始录音，那次 Win 被收编进本次按住
        let start = decide(hk, CTRL_WIN, 0xA2, true, next(win_down));
        assert_eq!(start.trigger, Some(Trigger::Start));
        assert!(start.swallow);
        assert_eq!(start.pending_win, 0, "已经收编，不再欠 Win 的账");
        assert_eq!(start.session_win, 0x5B);

        // 说完先松 Ctrl：结束录音（Ctrl 的 keydown 也是我们吞的，keyup 同样要吞）
        let ctrl_up = decide(hk, WIN_ONLY, 0xA2, false, next(start));
        assert_eq!(ctrl_up.trigger, Some(Trigger::Stop));
        assert!(ctrl_up.swallow);
        assert_eq!(ctrl_up.session_win, 0x5B, "Win 还按着，记账不能丢");

        // 再松 Win：吞掉，并且**不补发** —— 这里一补发就开始菜单
        let win_up = decide(hk, NONE, 0x5B, false, next(ctrl_up));
        assert_eq!(win_up.trigger, None, "不该重复结束录音");
        assert!(win_up.swallow, "收了 Win 的按下，它的松开也得吞");
        assert_eq!(
            win_up.replay,
            Replay::None,
            "补发一套 Win 按键 = 弹出开始菜单，这正是要修的那个 bug"
        );
        assert_eq!(win_up.session_win, 0, "处理完就该把记账清掉");
    }

    /// 单独按 Win（想打开开始菜单）必须照常可用 —— 接管 Win 的前提是"别把系统弄坏"。
    ///
    /// 做法：吞掉原始的 Win 按下与松开，补一整套 Win 按下+松开。这条是拿注入探针
    /// 实测过的（补发之后开始菜单正常弹出，系统里 Win 的状态也干净）。
    #[test]
    fn win_alone_still_opens_the_start_menu() {
        let hk = parse("ctrl+win").unwrap();
        let down = decide(hk, WIN_ONLY, 0x5B, true, idle());
        assert!(down.swallow);
        assert_eq!(down.pending_win, 0x5B);

        let up = decide(hk, NONE, 0x5B, false, next(down));
        assert_eq!(up.trigger, None, "单独按 Win 不是快捷键");
        assert!(up.swallow, "原始的松开吞掉，改由补发的那一套顶上去");
        assert_eq!(
            up.replay,
            Replay::WinPress(0x5B),
            "单独按 Win 必须照常弹出开始菜单"
        );
        assert_eq!(up.pending_win, 0);
    }

    /// Win+X（Win+E 这类系统组合键）必须还能用，而且**必须一次提交**。
    ///
    /// 为什么不能"先把当前键放行、再补 Win"：外壳会先收到那个键（它还以为 Win
    /// 没按下），组合键失效、字母被当普通字符打出去 —— 探针实测过。
    #[test]
    fn win_plus_key_is_replayed_in_one_batch() {
        let hk = parse("ctrl+win").unwrap();
        let down = decide(hk, WIN_ONLY, 0x5B, true, idle());

        // Win+E：吞掉 E 的原始按下，改为一次性补发「Win↓ + E↓」
        let key = decide(hk, WIN_ONLY, 0x45, true, next(down));
        assert_eq!(key.trigger, None);
        assert_eq!(key.replay, Replay::WinThenCurrentKey(0x5B));
        assert!(key.swallow, "原始按下要吞掉，否则会多打一个字符");
        assert_eq!(key.pending_win, 0);

        // 松开 E、松开 Win 都原样放行：外壳已经拿到完整的一次 Win+E
        let e_up = decide(hk, NONE, 0x45, false, next(key));
        assert!(
            !e_up.swallow,
            "E 的按下我们没吞（补发的是另一份），松开要放行"
        );
        let win_up = decide(hk, NONE, 0x5B, false, next(e_up));
        assert!(!win_up.swallow, "外壳看过完整的 Win 按键，松开必须放行");
        assert_eq!(win_up.replay, Replay::None, "再补发一次就会多弹开始菜单");
    }

    /// 回归：Win+E 补发后继续按住 Win，自动重复不能被当成新的 Win 按下；
    /// 物理松开 Win 必须放行（抬起注入的 Win↓）且不再补发开始菜单。
    #[test]
    fn win_repeat_after_combo_replay_never_leaks_or_sticks_win() {
        let hk = parse("ctrl+win").unwrap();
        let down = decide(hk, WIN_ONLY, 0x5B, true, idle());
        let key = decide(hk, WIN_ONLY, 0x45, true, next(down));
        assert_eq!(key.replay, Replay::WinThenCurrentKey(0x5B));
        assert_eq!(key.replayed_win, 0x5B, "补发后要记住物理 Win 还按着");

        // 继续按住 Win：系统自动重复多帧
        let mut hold = next(key);
        for _ in 0..5 {
            let rep = decide(hk, WIN_ONLY, 0x5B, true, hold);
            assert!(rep.swallow, "已补发 Win 的自动重复要继续吞掉");
            assert_eq!(rep.pending_win, 0, "自动重复不能重新攒一笔 Win 账");
            assert_eq!(rep.session_win, 0, "不能把已补发的 Win 收编成按住状态");
            assert_eq!(rep.replayed_win, 0x5B, "仍要记得物理 Win 按着");
            assert_eq!(rep.replay, Replay::None, "自动重复绝不能再次补发");
            assert_eq!(rep.trigger, None);
            hold = next(rep);
        }

        // 直接松开 Win：放行给系统抬起注入的 Win↓，不补发 WinPress（不会弹开始菜单）
        let up = decide(hk, NONE, 0x5B, false, hold);
        assert!(!up.swallow, "补发的 Win↓ 必须靠这次放行的 keyup 抬起来");
        assert_eq!(up.replay, Replay::None, "多补一次 Win 按键会凭空弹开始菜单");
        assert_eq!(up.replayed_win, 0, "松手后清账");
        assert_eq!(up.trigger, None);

        // 另一种后续：自动重复之后又按下 Ctrl 凑成快捷键，松 Win 仍必须放行
        let ctrl = decide(hk, CTRL_WIN, 0xA2, true, hold);
        assert_eq!(ctrl.trigger, Some(Trigger::Start));
        assert_eq!(
            ctrl.session_win, 0,
            "已补发的 Win 不能收编（收编会让它的 keyup 被吞、系统里 Win 卡住）"
        );
        let ctrl_up = decide(hk, WIN_ONLY, 0xA2, false, next(ctrl));
        assert_eq!(ctrl_up.trigger, Some(Trigger::Stop));
        let win_up = decide(hk, NONE, 0x5B, false, next(ctrl_up));
        assert!(
            !win_up.swallow,
            "Win 的物理松开必须放行，否则注入的 Win↓ 卡住"
        );
        assert_eq!(win_up.replay, Replay::None);
        assert_eq!(win_up.replayed_win, 0);
    }

    /// 回归：Win+E 补发后继续按住 E，主键的自动重复也要吞掉；
    /// 松开 E 必须放行（抬起注入的 E↓）并清账，先松 Win 再松 E 顺序同样成立。
    #[test]
    fn replayed_main_key_repeat_is_swallowed_and_keyup_passes() {
        let hk = parse("ctrl+win").unwrap();
        let win = decide(hk, WIN_ONLY, 0x5B, true, idle());
        let key = decide(hk, WIN_ONLY, 0x45, true, next(win));
        assert_eq!(key.replay, Replay::WinThenCurrentKey(0x5B));
        assert_eq!(key.replayed_vk, 0x45, "要记住被补发的主键 E");

        let mut hold = next(key);
        for _ in 0..4 {
            let rep = decide(hk, WIN_ONLY, 0x45, true, hold);
            assert!(rep.swallow, "补发主键的自动重复要继续吞掉，不能多打 e");
            assert_eq!(rep.trigger, None);
            assert_eq!(rep.replay, Replay::None);
            assert_eq!(rep.replayed_vk, 0x45);
            hold = next(rep);
        }
        // 先松 Win：Win 抬起放行并清 replayed_win，E 的记录还在
        let win_up = decide(hk, NONE, 0x5B, false, hold);
        assert!(!win_up.swallow);
        assert_eq!(win_up.replayed_win, 0);
        assert_eq!(win_up.replayed_vk, 0x45);
        // 再松 E：放行以抬起注入的 E↓，清账
        let e_up = decide(hk, NONE, 0x45, false, next(win_up));
        assert!(!e_up.swallow, "E 的物理松开必须放行，否则注入的 E↓ 卡住");
        assert_eq!(e_up.replayed_vk, 0);
        assert_eq!(e_up.replay, Replay::None);
    }

    /// 长按 Win 的自动重复不能把记账冲掉：松开时仍要补发一次完整的 Win 按键
    #[test]
    fn win_repeat_while_pending_keeps_the_record() {
        let hk = parse("ctrl+win").unwrap();
        let mut hold = next(decide(hk, WIN_ONLY, 0x5B, true, idle()));
        for _ in 0..5 {
            let d = decide(hk, WIN_ONLY, 0x5B, true, hold);
            assert!(d.swallow, "自动重复的 Win keydown 也必须吞");
            assert_eq!(d.pending_win, 0x5B, "记账被重复事件冲掉了");
            assert_eq!(d.replay, Replay::None, "还没松开，不能补发");
            hold = next(d);
        }
        let up = decide(hk, NONE, 0x5B, false, hold);
        assert_eq!(up.replay, Replay::WinPress(0x5B));
    }

    /// 记账万一成了"半截"（换键、改键捕捉结束的时刻正好撞上按键事件，清理与写回
    /// 挨在一起），也绝不能凭一笔过期的账补发系统组合键 —— 那等于凭空替主人按了
    /// Win+X。判据很简单：那次 Win 必须**现在还按着**。
    #[test]
    fn stale_pending_account_cannot_fire_a_replay() {
        let hk = parse("ctrl+win").unwrap();
        let stale = Hold {
            pending_win: 0x5B,
            ..Hold::default()
        };
        // Win 其实早就松开了（mods.win = false），此时按下别的键
        let d = decide(hk, NONE, 0x45, true, stale);
        assert_eq!(d.replay, Replay::None, "过期的记账绝不能补出系统组合键");
        assert!(!d.swallow, "普通按键还得原样放行");
    }

    /// 录音途中主人随手按了个字母：原样放行（不能吞、更不能补发 Win）
    #[test]
    fn stray_key_during_a_session_passes_through() {
        let hk = parse("ctrl+win").unwrap();
        let win = decide(hk, WIN_ONLY, 0x5B, true, idle());
        let start = decide(hk, CTRL_WIN, 0xA2, true, next(win));
        assert!(
            start.armed && start.pending_win == 0,
            "收编之后不再欠 Win 的账"
        );
        let stray = decide(hk, CTRL_WIN, 0x45, true, next(start));
        assert!(!stray.swallow, "录音途中的普通按键要放行");
        assert_eq!(stray.replay, Replay::None);
        assert!(stray.armed, "不该打断本次录音");
    }

    /// 回归（比原 bug 更烦人的那一种）：录音途中又按了组合外的修饰键（组合因此
    /// 不匹配），此时 Win 的**长按自动重复**到达 —— 它只是重复，绝不能记成
    /// "欠一次补发"。记了的话，主人随后随手按的字母会被补发成 Win+X
    /// （打开资源管理器、切换桌面之类），等于凭空替他按了系统快捷键。
    #[test]
    fn win_repeat_during_a_session_cannot_arm_a_replay() {
        let hk = parse("ctrl+win").unwrap();
        let win = decide(hk, WIN_ONLY, 0x5B, true, idle());
        let start = decide(hk, CTRL_WIN, 0xA2, true, next(win));
        assert!(start.armed);

        // 组合外又按下 Shift：mods_ok 从此不成立
        let with_shift = Mods {
            shift: true,
            ..CTRL_WIN
        };
        let shift_down = decide(hk, with_shift, 0xA0, true, next(start));
        assert!(shift_down.armed, "多按一个修饰键不该中断录音");

        // Win 的自动重复：继续吞，但不许攒账
        let repeat = decide(hk, with_shift, 0x5B, true, next(shift_down));
        assert!(repeat.swallow, "录音途中 Win 的重复事件也必须吞掉");
        assert_eq!(repeat.pending_win, 0, "这里攒账，后面就会凭空补发 Win+X");
        assert_eq!(repeat.replay, Replay::None);

        // 随后随手按个字母：原样放行，绝不能被当成 Win+X 补发出去
        let stray = decide(hk, with_shift, 0x58, true, next(repeat));
        assert_eq!(stray.replay, Replay::None, "录音途中绝不许补发组合键");
        assert!(!stray.swallow, "普通按键要原样放行");
        assert!(stray.armed);
    }

    /// 组合里没有 Win 时，Win 键和我们一点关系都没有（不许吞、不许补发）
    #[test]
    fn hotkey_without_win_does_not_touch_the_win_key() {
        let hk = parse("ctrl+1").unwrap();
        let down = decide(hk, NONE, 0x5B, true, idle());
        assert!(
            !down.swallow,
            "组合里没有 Win 就不许碰它，否则开始菜单打不开"
        );
        assert_eq!(down.pending_win, 0);
        let up = decide(hk, NONE, 0x5B, false, next(down));
        assert!(!up.swallow);
        assert_eq!(up.replay, Replay::None);
    }

    /// 纯修饰键组合里"先松 Ctrl 再松 Win"（大家都这么松手）：
    /// Ctrl 的 keydown 从没被吞过，它的 keyup 绝不能吞；而 Win 的 keyup 仍要吞 ——
    /// `held_vk` 记的是具体键码而不是 true/false，就是为了这一条。
    #[test]
    fn releasing_ctrl_before_win_still_swallows_win_keyup() {
        let hk = parse("ctrl+win").unwrap();
        let start = decide(hk, CTRL_WIN, 0x5B, true, idle());
        assert_eq!(start.trigger, Some(Trigger::Start));

        // 先松 Ctrl：结束录音，但 Ctrl 的 keyup 必须放行
        let ctrl_up = decide(hk, WIN_ONLY, 0xA2, false, next(start));
        assert_eq!(ctrl_up.trigger, Some(Trigger::Stop));
        assert!(!ctrl_up.swallow, "Ctrl 的 keydown 放行过，keyup 也必须放行");
        assert_eq!(ctrl_up.held_vk, 0x5B, "还欠着 Win 的 keyup，不能把记录清掉");

        // 再松 Win：不重复结束，但 keyup 必须吞掉
        let win_up = decide(hk, NONE, 0x5B, false, next(ctrl_up));
        assert_eq!(win_up.trigger, None, "不该重复发结束录音");
        assert!(win_up.swallow, "Win 的 keydown 吞了，keyup 必须也吞");
        assert_eq!(win_up.held_vk, 0);
    }

    /// 组合外的修饰键不能干扰：Ctrl+Win 正在录音时又按下 Shift，
    /// 松开 Shift 不该结束录音（Shift 不在组合里）
    #[test]
    fn extra_modifier_release_does_not_stop_recording() {
        let hk = parse("ctrl+win").unwrap();
        let start = decide(hk, CTRL_WIN, 0x5B, true, idle());
        let with_shift = Mods {
            shift: true,
            ..CTRL_WIN
        };
        // 按下 Shift：组合已经不匹配，放行（不结束、也不吞）
        let shift_down = decide(hk, with_shift, 0xA0, true, next(start));
        assert!(!shift_down.swallow);
        assert!(shift_down.armed, "多按一个修饰键不该中断录音");
        // 松开 Shift：仍然不该结束录音
        let shift_up = decide(hk, CTRL_WIN, 0xA0, false, next(shift_down));
        assert_eq!(shift_up.trigger, None, "组合外的修饰键松开不该结束录音");
        assert!(shift_up.armed);
    }

    #[test]
    fn extra_modifier_does_not_trigger() {
        let hk = parse("ctrl+1").unwrap();
        let with_shift = Mods {
            shift: true,
            ..CTRL
        };
        assert_eq!(decide(hk, with_shift, 0x31, true, idle()).trigger, None);
        assert!(!decide(hk, with_shift, 0x31, true, idle()).swallow);
    }

    #[test]
    fn releasing_modifier_first_still_stops() {
        let hk = parse("ctrl+1").unwrap();
        let start = decide(hk, CTRL, 0x31, true, idle());
        assert_eq!(start.trigger, Some(Trigger::Start));
        // 用户先松开 Ctrl
        let stop = decide(hk, NONE, 0xA2, false, next(start));
        assert_eq!(stop.trigger, Some(Trigger::Stop));
        assert!(!stop.armed);
        // 之后再松开 1：不重复发 Stop，但 keyup 仍要吞（keydown 没放行过）
        let after = decide(hk, NONE, 0x31, false, next(stop));
        assert_eq!(after.trigger, None);
        assert!(after.swallow, "先松修饰键时，触发键的 keyup 仍必须吞");
    }

    /// 回归测试（按键卡住 bug）：没按修饰键直接按触发键（如只按 1）时，
    /// keydown 已放行给前台程序，keyup 也必须放行——
    /// 否则在游戏等跟踪 keyup 的程序里表现为按键一直被按住。
    #[test]
    fn bare_trigger_keyup_passes_through() {
        let hk = parse("ctrl+1").unwrap();
        let down = decide(hk, NONE, 0x31, true, idle());
        assert!(!down.swallow, "裸按触发键：keydown 必须放行");
        assert_eq!(down.trigger, None);
        let up = decide(hk, NONE, 0x31, false, next(down));
        assert!(!up.swallow, "裸按触发键：keyup 也必须放行，否则按键卡住");
        assert_eq!(up.trigger, None);
    }

    /// 真实键盘上报的是左右分开的虚拟键码（左 Ctrl = 0xA2），一个都不能漏
    #[test]
    fn all_modifier_variants_are_classified() {
        use ModKind::*;
        let cases = [
            (0x11, Ctrl),
            (0xA2, Ctrl),
            (0xA3, Ctrl),
            (0x12, Alt),
            (0xA4, Alt),
            (0xA5, Alt),
            (0x10, Shift),
            (0xA0, Shift),
            (0xA1, Shift),
            (0x5B, Win),
            (0x5C, Win),
        ];
        for (vk, kind) in cases {
            assert_eq!(
                classify_modifier(vk),
                Some(kind),
                "0x{vk:X} 应被识别为 {kind:?}"
            );
        }
        assert_eq!(classify_modifier(0x31), None, "普通键不算修饰键");
    }

    #[test]
    fn unrelated_keys_pass_through_untouched() {
        let hk = parse("ctrl+1").unwrap();
        let d = decide(hk, CTRL, 0x41, true, idle()); // Ctrl+A
        assert_eq!(d.trigger, None);
        assert!(!d.swallow, "非组合键必须放行");
    }

    /// 回归测试（满屏 1111 那个 bug）：
    /// 长按触发键时系统会不断发 keydown，只要修饰键状态还正确，
    /// 这些重复事件必须全部被吞掉，绝不能漏给前台程序。
    #[test]
    fn repeated_keydowns_while_holding_are_all_swallowed() {
        let hk = parse("ctrl+1").unwrap();
        let first = decide(hk, CTRL, 0x31, true, idle());
        assert_eq!(first.trigger, Some(Trigger::Start));
        assert!(first.swallow);

        // 模拟长按产生的 20 次自动重复
        let mut hold = next(first);
        for _ in 0..20 {
            let repeat = decide(hk, CTRL, 0x31, true, hold);
            assert!(
                repeat.swallow,
                "自动重复的 keydown 必须继续吞掉，否则会出现 1111"
            );
            assert_eq!(repeat.trigger, None, "不能重复触发开始录音");
            hold = next(repeat);
        }

        let stop = decide(hk, CTRL, 0x31, false, hold);
        assert_eq!(stop.trigger, Some(Trigger::Stop));
    }

    /// 回归：按住触发键录着，先松开修饰键（录音结束），触发键的自动重复不能漏给前台。
    /// 漏出 keydown、又吞掉随后的 keyup，会让前台既多出 `1111` 又卡住这个键。
    #[test]
    fn auto_repeat_after_modifier_release_is_still_swallowed() {
        let hk = parse("ctrl+1").unwrap();
        let start = decide(hk, CTRL, 0x31, true, idle());
        assert_eq!(start.trigger, Some(Trigger::Start));
        let hold = next(start);
        // 先松开 Ctrl 结束录音（修饰键状态变空），1 还按着
        let ctrl_up = decide(hk, NONE, 0xA2, false, hold);
        assert_eq!(ctrl_up.trigger, Some(Trigger::Stop));
        let mut hold = next(ctrl_up);
        // 1 的自动重复：mods_ok 已经不成立，但它是我们吞过 keydown 的键，必须继续吞
        for _ in 0..5 {
            let repeat = decide(hk, NONE, 0x31, true, hold);
            assert!(repeat.swallow, "修饰键松开后的自动重复也必须吞掉");
            assert_eq!(repeat.trigger, None);
            hold = next(repeat);
        }
        let key_up = decide(hk, NONE, 0x31, false, hold);
        assert!(key_up.swallow, "keydown 吞了，keyup 也必须吞");
        assert_eq!(key_up.trigger, None, "录音已经由修饰键松开结束过");
    }

    /// 默认的纯修饰键组合同样：先按 Win 再按 Ctrl（两个 keydown 都被吞），
    /// 先松 Win 结束录音后，Ctrl 的自动重复与 keyup 必须继续吞，不能只吞一半。
    #[test]
    fn pure_modifier_repeat_after_partner_release_is_swallowed() {
        let hk = parse("ctrl+win").unwrap();
        let win = decide(hk, WIN_ONLY, 0x5B, true, idle());
        assert!(win.swallow);
        let start = decide(hk, CTRL_WIN, 0xA2, true, next(win));
        assert_eq!(start.trigger, Some(Trigger::Start));
        let mut hold = next(start);
        let win_up = decide(hk, CTRL, 0x5B, false, hold);
        assert_eq!(win_up.trigger, Some(Trigger::Stop));
        hold = next(win_up);
        for _ in 0..3 {
            let repeat = decide(hk, CTRL, 0xA2, true, hold);
            assert!(
                repeat.swallow,
                "已吞过 keydown 的 Ctrl 自动重复不能漏给前台"
            );
            assert_eq!(repeat.trigger, None);
            hold = next(repeat);
        }
        let ctrl_up = decide(hk, NONE, 0xA2, false, hold);
        assert!(ctrl_up.swallow, "Ctrl 的 keydown 被吞了，keyup 也必须吞");
    }

    /// 右 Win（0x5C）和左 Win 一样要接管 —— 有人就是按右边的
    #[test]
    fn right_win_is_taken_over_too() {
        let hk = parse("ctrl+win").unwrap();
        let down = decide(hk, WIN_ONLY, 0x5C, true, idle());
        assert!(down.swallow);
        assert_eq!(down.pending_win, 0x5C);
        let up = decide(hk, NONE, 0x5C, false, next(down));
        assert_eq!(up.replay, Replay::WinPress(0x5C), "补发要补同一个键");
    }

    /// 修饰键状态必须左右键码一视同仁（状态失真会导致组合键失灵）
    #[test]
    fn apply_mods_tracks_press_and_release() {
        let down = apply_mods(NONE, 0xA2, true); // 物理左 Ctrl
        assert!(down.ctrl);
        let up = apply_mods(down, 0xA2, false);
        assert_eq!(up, NONE, "松开后必须回到未按下的状态");
        // 普通键不该动修饰键状态
        assert_eq!(apply_mods(CTRL, 0x31, true), CTRL);
    }

    /// 为什么 `set_current` 必须清掉 armed：换键后旧键的 keyup 可能再也收不到，
    /// 而 armed 会永久挂着 —— 下一次按新组合不会触发、会话也收不到 Stop。
    /// 现在 Hold 里记了本次按住实际使用的组合（`armed_combo`），旧键的 keyup 仍能
    /// 按原组合正常结束本次按住；但改键时清掉 armed 仍必须做（旧键的松手可能永不到来）。
    /// 这里刻意不调用 set_current：它是进程级静态变量，单测里改它会污染并行跑的其他用例。
    #[test]
    fn stale_armed_state_is_why_set_current_resets_it() {
        let old = parse("ctrl+1").unwrap();
        let start = decide(old, CTRL, 0x31, true, idle());
        assert_eq!(start.trigger, Some(Trigger::Start));

        // 录音途中改成 Ctrl+2：松开旧键 1 时仍按原组合结束本次按住（不会留下 ghost 会话）
        let new = parse("ctrl+2").unwrap();
        let stale = decide(new, CTRL, 0x31, false, next(start));
        assert_eq!(
            stale.trigger,
            Some(Trigger::Stop),
            "旧键松手应按原组合结束本次按住"
        );
        assert!(!stale.armed, "结束之后 armed 必须清掉");

        // 若不重置（例如旧键松手永远收不到），armed 会一直挂着：新组合按不下去
        let still_armed = Hold {
            armed: true,
            ..idle()
        };
        assert_eq!(
            decide(new, CTRL, 0x32, true, still_armed).trigger,
            None,
            "armed 挂着时新组合不会重复触发 —— 这正是改键时要清 armed 的原因"
        );

        // armed 被清掉之后，新组合能正常工作
        assert_eq!(
            decide(new, CTRL, 0x32, true, idle()).trigger,
            Some(Trigger::Start)
        );
    }

    /// 回归（快捷键"有时候不灵"）：锁屏 / UAC 期间钩子收不到松手事件，
    /// 修饰键状态会卡死（比如 Alt 永远算按着）。校准逻辑必须能识别并纠正它。
    #[test]
    fn stale_modifier_state_is_healed_by_physical_state() {
        let hk = parse("ctrl+win").unwrap();
        // 卡死状态：Alt 一直算按着
        let stuck = Mods {
            alt: true,
            ..CTRL_WIN
        };
        assert!(!mods_match(hk, stuck));
        // 系统实时状态是干净的 Ctrl+Win → 采用实时状态
        assert_eq!(reconcile_mods(hk, stuck, CTRL_WIN), CTRL_WIN);

        // 平时两边都对不上（组合还没凑齐）：保持钩子记录，不乱改
        assert_eq!(reconcile_mods(hk, CTRL, NONE), CTRL);

        // 重要：注入的修饰键重置会把实时状态改成"松开"，但钩子记录仍是对的 ——
        // 这时以钩子记录为准（否则按住说话时会误判 Ctrl 已松开）
        assert_eq!(
            reconcile_mods(hk, CTRL_WIN, NONE),
            CTRL_WIN,
            "实时状态被注入的 KEYUP 带偏时，不能覆盖正确的钩子记录"
        );
    }

    /// 回归：锁屏漏收 Win 松开后，单按 Ctrl 不能让记账里的 Ctrl+Win 误触发；
    /// 但按下 Win 作为第二键凑组合、以及已进入按住状态时仍以钩子记账为准。
    #[test]
    fn stale_win_does_not_trigger_on_ctrl_only_but_win_second_still_works() {
        let hk = parse("ctrl+win").unwrap();
        // 解锁后单独按 Ctrl：钩子记账是卡住的 Ctrl+Win，系统实时只有 Ctrl
        assert!(
            prefer_physical_on_modifier_down(hk, CTRL_WIN, CTRL, 0xA2, false),
            "按 Ctrl 时应采用系统实时状态，不能凭卡住的 Win 误启动录音"
        );
        // 先按 Ctrl、再按 Win 凑组合：当前按的是 Win，允许使用钩子记账
        assert!(!prefer_physical_on_modifier_down(
            hk, CTRL_WIN, CTRL, 0x5B, false
        ));
        // 已经按住录音时不能用实时状态覆盖钩子（注入打字会临时重置系统修饰键）
        assert!(!prefer_physical_on_modifier_down(
            hk, CTRL_WIN, CTRL, 0xA2, true
        ));
        // 平时记录还没凑齐快捷键：不乱改
        assert!(!prefer_physical_on_modifier_down(
            hk, CTRL, NONE, 0xA2, false
        ));

        // 补物理 Win 只认尚未补发的接管；已补发的 Win 以系统实时状态为准，
        // 否则补发后物理 Win 已松开时会误补成按着。
        assert!(owns_win_in_system(0, 0x5B, 0));
        assert!(owns_win_in_system(0x5B, 0, 0));
        assert!(
            !owns_win_in_system(0, 0, 0x5B),
            "已补发的 Win 不再靠记账补成按着，应由系统实时状态决定"
        );
        assert!(
            !owns_win_in_system(0, 0, 0),
            "Win 已松开就不能再把它补成按着"
        );
    }

    /// 回归（纯修饰键组合里长按自动重复）：两个修饰键都会重复发 keydown，
    /// `held_vk` 必须记住最先吞掉的那个，不能被另一个键的重复事件改写，
    /// 否则它的 keyup 漏给外壳、出现键状态错乱。
    #[test]
    fn repeated_modifier_keydowns_keep_the_first_held_key() {
        let hk = parse("ctrl+win").unwrap();
        let start = decide(hk, CTRL_WIN, 0x5B, true, idle());
        assert_eq!(start.held_vk, 0x5B);
        // 按住不放，Ctrl 也发自动重复（长按触发）
        let repeat = decide(hk, CTRL_WIN, 0xA2, true, next(start));
        assert_eq!(repeat.trigger, None, "重复事件不能再触发一次");
        assert!(repeat.swallow);
        assert_eq!(
            repeat.held_vk, 0x5B,
            "先吞的是 Win，不能因为 Ctrl 的自动重复就把记账改写成 Ctrl"
        );
    }

    /// 状态机的两条不变量（这次改动最容易踩坏的地方，单独钉住）：
    /// 1. 「按住中」时绝不会还欠着 Win 的账 —— 凑齐那一刻就收编了；
    /// 2. 补发只可能发生在"主人按的确实是 Win 相关按键"时，绝不会凭空补。
    #[test]
    fn hold_invariants_after_every_event_of_both_orders() {
        let hk = parse("ctrl+win").unwrap();
        // 先 Win 后 Ctrl
        let a = decide(hk, WIN_ONLY, 0x5B, true, idle());
        let b = decide(hk, CTRL_WIN, 0xA2, true, next(a));
        let c = decide(hk, WIN_ONLY, 0x5B, false, next(b));
        let d = decide(hk, NONE, 0xA2, false, next(c));
        for step in [a, b, c, d] {
            assert!(
                !(step.armed && step.pending_win != 0),
                "armed 时不该欠 Win 的账"
            );
        }
        // 先 Ctrl 后 Win
        let a = decide(hk, CTRL, 0xA2, true, idle());
        let b = decide(hk, CTRL_WIN, 0x5B, true, next(a));
        let c = decide(hk, CTRL, 0x5B, false, next(b));
        let d = decide(hk, NONE, 0xA2, false, next(c));
        for step in [a, b, c, d] {
            assert!(
                !(step.armed && step.pending_win != 0),
                "armed 时不该欠 Win 的账"
            );
            assert_eq!(step.replay, Replay::None, "这条路径上不该有任何补发");
        }
    }

    // ——— 插件语音快捷键（通用宿主入口）：双组合匹配、模式固定、冲突校验 ———

    const WIN_ALT: Mods = Mods {
        ctrl: false,
        alt: true,
        shift: false,
        win: true,
    };

    /// 普通语音快捷键（Ctrl+Win）始终触发 Normal 模式；插件语音快捷键（Win+Alt）
    /// 触发 Plugin 模式；两组互不干扰，整场会话不变。
    #[test]
    fn plugin_voice_shortcut_selects_plugin_mode_and_normal_stays_normal() {
        let normal = parse("ctrl+win").unwrap();
        let plugin = parse("win+alt").unwrap();
        // 普通语音：Ctrl+Win → Normal
        let start = decide_with(normal, Some(plugin), CTRL_WIN, 0x5B, true, idle());
        assert_eq!(start.trigger, Some(Trigger::Start));
        assert_eq!(start.start_mode, VoiceMode::Normal);
        assert_eq!(start.armed_mode, VoiceMode::Normal);
        // 长按重复：不重复触发，模式不变
        let rep = decide_with(normal, Some(plugin), CTRL_WIN, 0x5B, true, next(start));
        assert_eq!(rep.trigger, None);
        assert_eq!(rep.start_mode, VoiceMode::Normal);
        // 松开 Win → Stop
        let stop = decide_with(normal, Some(plugin), CTRL, 0x5B, false, next(rep));
        assert_eq!(stop.trigger, Some(Trigger::Stop));
        assert!(!stop.armed);

        // 插件语音：先 Win 后 Alt（顺序无关）→ Plugin
        let win = decide_with(normal, Some(plugin), WIN_ONLY, 0x5B, true, idle());
        assert_eq!(win.trigger, None, "单独按 Win 不触发（照常接管，等待补发）");
        assert!(win.swallow);
        let pstart = decide_with(normal, Some(plugin), WIN_ALT, 0xA4, true, next(win));
        assert_eq!(pstart.trigger, Some(Trigger::Start));
        assert_eq!(pstart.start_mode, VoiceMode::Plugin);
        assert_eq!(pstart.armed_mode, VoiceMode::Plugin);
        assert!(pstart.session_win == 0x5B, "Win 收编进本次插件语音输入");
        // 长按重复不重复触发
        let prep = decide_with(normal, Some(plugin), WIN_ALT, 0xA4, true, next(pstart));
        assert_eq!(prep.trigger, None);
        // 先松 Alt → Stop（Win 还按着，记账保留）
        let pstop = decide_with(normal, Some(plugin), WIN_ONLY, 0xA4, false, next(prep));
        assert_eq!(pstop.trigger, Some(Trigger::Stop));
        assert!(!pstop.armed);
        assert_eq!(pstop.session_win, 0x5B);
        // 再松 Win：吞掉不补发（不会弹开始菜单）
        let wup = decide_with(normal, Some(plugin), NONE, 0x5B, false, next(pstop));
        assert_eq!(wup.trigger, None);
        assert!(wup.swallow);
        assert_eq!(wup.replay, Replay::None);
    }

    /// 插件语音快捷键未启用（None）时不参与匹配；按 Win+Alt 不应触发任何会话。
    #[test]
    fn disabled_plugin_shortcut_never_triggers() {
        let normal = parse("ctrl+win").unwrap();
        let win = decide_with(normal, None, WIN_ONLY, 0x5B, true, idle());
        assert_eq!(win.trigger, None);
        let alt_down = decide_with(normal, None, WIN_ALT, 0xA4, true, next(win));
        assert_eq!(alt_down.trigger, None, "未启用插件快捷键时不能触发");
    }

    /// 左右修饰键变体都识别：右 Ctrl/右 Win 组合 Ctrl+Win，右 Win/右 Alt 组合 Win+Alt。
    #[test]
    fn left_and_right_modifier_variants_trigger_both_shortcuts() {
        let normal = parse("ctrl+win").unwrap();
        let plugin = parse("win+alt").unwrap();
        // 右 Ctrl（0xA3）+ 右 Win（0x5C）→ 普通
        let ctrl = decide_with(normal, Some(plugin), CTRL, 0xA3, true, idle());
        assert_eq!(ctrl.trigger, None);
        let start = decide_with(normal, Some(plugin), CTRL_WIN, 0x5C, true, next(ctrl));
        assert_eq!(start.trigger, Some(Trigger::Start));
        assert_eq!(start.start_mode, VoiceMode::Normal);
        // 右 Win（0x5C）+ 右 Alt（0xA5）→ 插件
        let win = decide_with(normal, Some(plugin), WIN_ONLY, 0x5C, true, idle());
        let start = decide_with(normal, Some(plugin), WIN_ALT, 0xA5, true, next(win));
        assert_eq!(start.trigger, Some(Trigger::Start));
        assert_eq!(start.start_mode, VoiceMode::Plugin);
    }

    /// 冲突校验：与普通语音快捷键冲突（与书写顺序无关）必须被拒绝/判同。
    #[test]
    fn shortcut_conflict_and_system_hazards_are_detected() {
        let normal = parse("ctrl+win").unwrap();
        let same = parse("win+ctrl").unwrap();
        assert!(normal.same_combo(&same), "书写顺序不同也是同一个组合");
        assert!(!normal.same_combo(&parse("win+alt").unwrap()));

        // 系统保留组合：Win+L、Ctrl+Alt+Delete 必须被识别
        assert!(system_reserved_hazard(parse("win+l").unwrap()).is_some());
        assert!(system_reserved_hazard(parse("ctrl+alt+delete").unwrap()).is_some());
        // 常见系统组合给出警告（不静默吞掉）
        assert!(system_shortcut_warning(parse("win+e").unwrap()).is_some());
        assert!(system_shortcut_warning(parse("win+alt+r").unwrap()).is_some());

        // 单独修饰键/无修饰键普通键：无效组合
        assert!(parse("win").is_err());
        assert!(parse("a").is_err());
        assert!(parse("win+alt").is_ok());
        // 空快捷键无效
        assert!(parse("").is_err());
    }

    /// 修改插件语音快捷键后立即生效：新组合成为当前生效快捷键；
    /// 旧组合不再匹配插件快捷键（从生效快捷键中被替换掉）。
    #[test]
    fn changing_plugin_shortcut_takes_effect_and_old_one_stops_matching() {
        let before = plugin_current();
        let new = parse("ctrl+alt+f9").unwrap();
        set_plugin_current(Some(new));
        let current = plugin_current().expect("启用插件快捷键后应有生效组合");
        assert_eq!(current, new);
        assert!(!current.same_combo(&parse("win+alt").unwrap()));
        // 新组合命中 Plugin 模式，旧组合（Win+Alt）不再命中
        let normal = parse("ctrl+win").unwrap();
        let win = decide_with(normal, Some(current), WIN_ONLY, 0x5B, true, idle());
        let alt_down = decide_with(normal, Some(current), WIN_ALT, 0xA4, true, next(win));
        assert_eq!(alt_down.trigger, None, "旧组合 Win+Alt 不再触发插件输入");
        let ctrl = decide_with(
            normal,
            Some(current),
            Mods { ctrl: true, ..NONE },
            0xA2,
            true,
            idle(),
        );
        let f9 = decide_with(
            normal,
            Some(current),
            Mods {
                ctrl: true,
                alt: true,
                ..NONE
            },
            0x78,
            true,
            next(ctrl),
        );
        assert_eq!(f9.trigger, Some(Trigger::Start));
        assert_eq!(
            f9.start_mode,
            VoiceMode::Plugin,
            "新组合应立即触发插件语音输入"
        );
        // 关闭插件快捷键：不参与匹配
        set_plugin_current(None);
        assert!(plugin_current().is_none());
        // 恢复现场（避免影响并行/后续测试）
        set_plugin_current(before);
    }
}
