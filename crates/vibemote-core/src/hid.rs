//! 标准 USB HID 复合编码（蓝牙 HID 免上位机模式与 PC 端单元测试共用）。
//!
//! - Report ID 1：8 字节 Boot 键盘 `[modifiers, 0, key1..key6]`
//! - Report ID 2：4 字节鼠标滚轮 `[buttons, dx, dy, wheel]`
//!
//! 所有编码逻辑是纯函数，可在 Windows 上完整单元测试。

use crate::presets::MacroStep;
use serde::{Deserialize, Serialize};

/// Report ID：键盘。
pub const REPORT_ID_KEYBOARD: u8 = 1;
/// Report ID：鼠标滚轮（4 字节）。
pub const REPORT_ID_MOUSE: u8 = 2;

/// 标准 Composite HID Report Descriptor：
/// Report ID 1 = 8B Boot Keyboard（modifier + reserved + 6 keycodes）；
/// Report ID 2 = 4B Mouse Wheel（buttons + dx + dy + wheel）。
pub const HID_REPORT_DESCRIPTOR: &[u8] = &[
    // ---- Report ID 1: Keyboard ----
    0x05, 0x01, // Usage Page (Generic Desktop)
    0x09, 0x06, // Usage (Keyboard)
    0xA1, 0x01, // Collection (Application)
    0x85, REPORT_ID_KEYBOARD, // Report ID (1)
    0x05, 0x07, // Usage Page (Keyboard/Keypad)
    0x19, 0xE0, // Usage Minimum (224)
    0x29, 0xE7, // Usage Maximum (231)
    0x15, 0x00, // Logical Minimum (0)
    0x25, 0x01, // Logical Maximum (1)
    0x75, 0x01, // Report Size (1)
    0x95, 0x08, // Report Count (8)
    0x81, 0x02, // Input (Data, Variable, Absolute)
    0x95, 0x01, // Report Count (1)
    0x75, 0x08, // Report Size (8)
    0x81, 0x01, // Input (Constant)
    0x95, 0x06, // Report Count (6)
    0x75, 0x08, // Report Size (8)
    0x15, 0x00, // Logical Minimum (0)
    0x25, 0x65, // Logical Maximum (101)
    0x05, 0x07, // Usage Page (Keyboard/Keypad)
    0x19, 0x00, // Usage Minimum (0)
    0x29, 0x65, // Usage Maximum (101)
    0x81, 0x00, // Input (Data, Array)
    0xC0, // End Collection
    // ---- Report ID 2: Mouse Wheel ----
    0x05, 0x01, // Usage Page (Generic Desktop)
    0x09, 0x02, // Usage (Mouse)
    0xA1, 0x01, // Collection (Application)
    0x85, REPORT_ID_MOUSE, // Report ID (2)
    0x09, 0x01, // Usage (Pointer)
    0xA1, 0x00, // Collection (Physical)
    0x05, 0x09, // Usage Page (Button)
    0x19, 0x01, // Usage Minimum (1)
    0x29, 0x03, // Usage Maximum (3)
    0x15, 0x00, // Logical Minimum (0)
    0x25, 0x01, // Logical Maximum (1)
    0x95, 0x03, // Report Count (3)
    0x75, 0x01, // Report Size (1)
    0x81, 0x02, // Input (Data, Variable, Absolute)
    0x95, 0x01, // Report Count (1)
    0x75, 0x05, // Report Size (5)
    0x81, 0x01, // Input (Constant)
    0x05, 0x01, // Usage Page (Generic Desktop)
    0x09, 0x30, // Usage (X)
    0x09, 0x31, // Usage (Y)
    0x09, 0x38, // Usage (Wheel)
    0x15, 0x81, // Logical Minimum (-127)
    0x25, 0x7F, // Logical Maximum (127)
    0x75, 0x08, // Report Size (8)
    0x95, 0x03, // Report Count (3)
    0x81, 0x06, // Input (Data, Variable, Relative)
    0xC0, // End Collection
    0xC0, // End Collection
];

const MOD_CTRL: u8 = 0x01;
const MOD_SHIFT: u8 = 0x02;
const MOD_ALT: u8 = 0x04;
const MOD_WIN: u8 = 0x08;

/// 一帧待发送的 HID 报告（`report_id` + `data`，`delay_ms` 为发送后等待）。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct HidReportFrame {
    pub report_id: u8,
    pub data: Vec<u8>,
    pub delay_ms: u16,
}

fn press_release(mods: u8, keys: &[u8]) -> Vec<HidReportFrame> {
    let mut down = vec![0u8; 8];
    down[0] = mods;
    for (i, &k) in keys.iter().take(6).enumerate() {
        down[2 + i] = k;
    }
    vec![
        HidReportFrame {
            report_id: REPORT_ID_KEYBOARD,
            data: down,
            delay_ms: 12,
        },
        HidReportFrame {
            report_id: REPORT_ID_KEYBOARD,
            data: vec![0u8; 8],
            delay_ms: 10,
        },
    ]
}

/// 单个按键 token -> USB HID Keyboard Usage ID。
fn named_usage(token: &str) -> Option<u8> {
    let up = token.trim().to_ascii_uppercase();
    let code = match up.as_str() {
        "ENTER" | "RETURN" => 0x28,
        "ESC" | "ESCAPE" => 0x29,
        "BACKSPACE" | "BS" => 0x2A,
        "TAB" => 0x2B,
        "SPACE" | "SPACEBAR" => 0x2C,
        "MINUS" | "-" => 0x2D,
        "EQUAL" | "=" => 0x2E,
        "LBRACKET" | "LEFTBRACKET" | "[" => 0x2F,
        "RBRACKET" | "RIGHTBRACKET" | "]" => 0x30,
        "BACKSLASH" | "\\" => 0x31,
        "SEMICOLON" | ";" => 0x33,
        "QUOTE" | "'" => 0x34,
        "BACKTICK" | "GRAVE" | "`" => 0x35,
        "COMMA" | "," => 0x36,
        "PERIOD" | "DOT" | "." => 0x37,
        "SLASH" | "/" => 0x38,
        "CAPSLOCK" | "CAPS" => 0x39,
        "PRINTSCREEN" | "PRTSC" => 0x46,
        "SCROLLLOCK" => 0x47,
        "PAUSE" => 0x48,
        "INSERT" | "INS" => 0x49,
        "HOME" => 0x4A,
        "PAGEUP" | "PGUP" => 0x4B,
        "DELETE" | "DEL" => 0x4C,
        "END" => 0x4D,
        "PAGEDOWN" | "PGDN" => 0x4E,
        "RIGHT" | "ARROWRIGHT" => 0x4F,
        "LEFT" | "ARROWLEFT" => 0x50,
        "DOWN" | "ARROWDOWN" => 0x51,
        "UP" | "ARROWUP" => 0x52,
        "NUMLOCK" => 0x53,
        "APPS" | "MENU" => 0x65,
        _ => {
            if let Some(rest) = up.strip_prefix('F') {
                if let Ok(n) = rest.parse::<u8>() {
                    if (1..=12).contains(&n) {
                        return Some(0x3A + n - 1);
                    }
                    if (13..=24).contains(&n) {
                        return Some(0x68 + n - 13);
                    }
                }
            }
            let bytes = up.as_bytes();
            if bytes.len() == 1 {
                let b = bytes[0];
                if b.is_ascii_uppercase() {
                    return Some(0x04 + (b - b'A'));
                }
                if b.is_ascii_digit() {
                    return Some(if b == b'0' {
                        0x27
                    } else {
                        0x1E + (b - b'1')
                    });
                }
                if b == b'+' {
                    // 少数场景用 "PLUS" 表示加号键
                    return Some(0x2E);
                }
            }
            return None;
        }
    };
    Some(code)
}

fn modifier_bit(token: &str) -> Option<u8> {
    match token.trim().to_ascii_uppercase().as_str() {
        "CTRL" | "CONTROL" | "LCTRL" | "RCTRL" => Some(MOD_CTRL),
        "SHIFT" | "LSHIFT" | "RSHIFT" => Some(MOD_SHIFT),
        "ALT" | "OPTION" | "LALT" | "RALT" => Some(MOD_ALT),
        "WIN" | "WINKEY" | "LWIN" | "RWIN" | "META" | "SUPER" | "CMD" | "COMMAND" => {
            Some(MOD_WIN)
        }
        _ => None,
    }
}

/// 把快捷键字符串（如 `"CTRL+SHIFT+P"`、`"CTRL+`"`、`"ALT+TAB"`、`"WIN+D"`、`"F11"`）
/// 编码成「按下 + 释放」两帧标准键盘 HID 报告。
/// 无法识别时返回 `None`。
pub fn encode_key_combo(spec: &str) -> Option<Vec<HidReportFrame>> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut mods = 0u8;
    let mut keys: Vec<u8> = Vec::new();
    for token in trimmed.split('+') {
        let tok = token.trim();
        if tok.is_empty() {
            continue;
        }
        if let Some(bit) = modifier_bit(tok) {
            mods |= bit;
            continue;
        }
        // 单个 "+" 作为主键（例如 "CTRL++" 拆分后末尾为空，这里不处理；"PLUS" 已支持）
        if let Some(usage) = named_usage(tok) {
            if !keys.contains(&usage) {
                keys.push(usage);
            }
        } else {
            return None;
        }
    }
    if keys.is_empty() {
        return None;
    }
    Some(press_release(mods, &keys))
}

fn ascii_char_to_usage(c: char) -> Option<(u8, u8)> {
    // 返回 (modifier, usage)
    let lower = c.to_ascii_lowercase();
    if lower.is_ascii_lowercase() {
        let usage = 0x04 + (lower as u8 - b'a');
        let mods = if c.is_ascii_uppercase() { MOD_SHIFT } else { 0 };
        return Some((mods, usage));
    }
    let digit_usage = |d: u8| -> u8 {
        if d == b'0' {
            0x27
        } else {
            0x1E + (d - b'1')
        }
    };
    if c.is_ascii_digit() {
        return Some((0, digit_usage(c as u8)));
    }
    let pair = match c {
        ' ' => (0, 0x2C),
        '\n' | '\r' => (0, 0x28),
        '\t' => (0, 0x2B),
        '!' => (MOD_SHIFT, 0x1E),
        '@' => (MOD_SHIFT, 0x1F),
        '#' => (MOD_SHIFT, 0x20),
        '$' => (MOD_SHIFT, 0x21),
        '%' => (MOD_SHIFT, 0x22),
        '^' => (MOD_SHIFT, 0x23),
        '&' => (MOD_SHIFT, 0x24),
        '*' => (MOD_SHIFT, 0x25),
        '(' => (MOD_SHIFT, 0x26),
        ')' => (MOD_SHIFT, 0x27),
        '_' => (MOD_SHIFT, 0x2D),
        '+' => (MOD_SHIFT, 0x2E),
        '{' => (MOD_SHIFT, 0x2F),
        '}' => (MOD_SHIFT, 0x30),
        '|' => (MOD_SHIFT, 0x31),
        ':' => (MOD_SHIFT, 0x33),
        '"' => (MOD_SHIFT, 0x34),
        '~' => (MOD_SHIFT, 0x35),
        '<' => (MOD_SHIFT, 0x36),
        '>' => (MOD_SHIFT, 0x37),
        '?' => (MOD_SHIFT, 0x38),
        '-' => (0, 0x2D),
        '=' => (0, 0x2E),
        '[' => (0, 0x2F),
        ']' => (0, 0x30),
        '\\' => (0, 0x31),
        ';' => (0, 0x33),
        '\'' => (0, 0x34),
        '`' => (0, 0x35),
        ',' => (0, 0x36),
        '.' => (0, 0x37),
        '/' => (0, 0x38),
        _ => return None,
    };
    Some(pair)
}

/// 把 ASCII 文本编码成逐字符的 HID 报告帧（每字符按下 + 释放两帧）。
/// 遇到中文等非 ASCII 字符时返回友好错误，供调用方走 `hid_fallback` 或提示切回 WiFi/USB。
pub fn encode_ascii_text(text: &str) -> Result<Vec<HidReportFrame>, String> {
    let mut frames = Vec::new();
    for c in text.chars() {
        if !c.is_ascii() {
            return Err(format!(
                "蓝牙 HID 模式仅支持 ASCII 文本，无法输入「{text}」（含非 ASCII 字符「{c}」）；请切换到 WiFi/USB 模式使用中文语音与中文文本宏"
            ));
        }
        let Some((mods, usage)) = ascii_char_to_usage(c) else {
            return Err(format!("蓝牙 HID 模式无法编码字符「{c}」"));
        };
        let mut down = vec![0u8; 8];
        down[0] = mods;
        down[2] = usage;
        frames.push(HidReportFrame {
            report_id: REPORT_ID_KEYBOARD,
            data: down,
            delay_ms: 8,
        });
        frames.push(HidReportFrame {
            report_id: REPORT_ID_KEYBOARD,
            data: vec![0u8; 8],
            delay_ms: 10,
        });
    }
    Ok(frames)
}

/// 鼠标按键名 -> HID Button 位掩码（left=0x01, right=0x02, middle=0x04）。
pub fn mouse_button_mask(button: &str) -> Option<u8> {
    match button.trim().to_ascii_lowercase().as_str() {
        "left" => Some(0x01),
        "right" => Some(0x02),
        "middle" => Some(0x04),
        _ => None,
    }
}

/// 鼠标相对移动：Report ID 2 的 4 字节报告 `[buttons, dx, dy, wheel]`。
/// dx/dy 会 clamp 到 `-127..=127`，避免超出 HID 描述符声明的逻辑范围。
pub fn encode_mouse_move(dx: i32, dy: i32, buttons: u8) -> HidReportFrame {
    HidReportFrame {
        report_id: REPORT_ID_MOUSE,
        data: vec![
            buttons,
            dx.clamp(-127, 127) as i8 as u8,
            dy.clamp(-127, 127) as i8 as u8,
            0,
        ],
        delay_ms: 8,
    }
}

/// 鼠标按键按下 / 释放报告；button 仅支持 left / right / middle。
pub fn encode_mouse_button(button: &str, down: bool) -> Option<HidReportFrame> {
    let mask = mouse_button_mask(button)?;
    Some(HidReportFrame {
        report_id: REPORT_ID_MOUSE,
        data: vec![if down { mask } else { 0 }, 0, 0, 0],
        delay_ms: if down { 10 } else { 8 },
    })
}

/// 鼠标单击 / 双击帧序列（按下 + 释放）。双击两轮之间间隔 40ms。
pub fn encode_mouse_click(button: &str, double: bool) -> Option<Vec<HidReportFrame>> {
    let mask = mouse_button_mask(button)?;
    let make = |down: bool, delay: u16| HidReportFrame {
        report_id: REPORT_ID_MOUSE,
        data: vec![if down { mask } else { 0 }, 0, 0, 0],
        delay_ms: delay,
    };
    if double {
        Some(vec![
            make(true, 10),
            make(false, 40),
            make(true, 10),
            make(false, 8),
        ])
    } else {
        Some(vec![make(true, 10), make(false, 8)])
    }
}

/// 滚轮：`delta > 0` 向上，返回 Report ID 2 的 4 字节报告 `[buttons, dx, dy, wheel]`。
pub fn encode_scroll(delta: i32) -> HidReportFrame {
    let wheel = delta.clamp(-127, 127) as i8 as u8;
    HidReportFrame {
        report_id: REPORT_ID_MOUSE,
        data: vec![0, 0, 0, wheel],
        delay_ms: 8,
    }
}

fn fallback_frames(fallback: &str) -> Option<Vec<HidReportFrame>> {
    let fb = fallback.trim();
    if fb.is_empty() {
        return None;
    }
    encode_key_combo(fb).or_else(|| encode_ascii_text(fb).ok())
}

/// 把一组跨平台宏步骤编码为 HID 报告帧。
/// `hid_fallback` 仅在 `Text` 步骤含非 ASCII 字符时作为降级按键/ASCII 文本使用。
pub fn encode_macro_steps(
    steps: &[MacroStep],
    hid_fallback: Option<&str>,
) -> Result<Vec<HidReportFrame>, String> {
    let mut frames = Vec::new();
    for step in steps {
        match step {
            MacroStep::Key { spec } => {
                let fs = encode_key_combo(spec)
                    .ok_or_else(|| format!("无法编码快捷键：{spec}"))?;
                frames.extend(fs);
            }
            MacroStep::Text { value } => match encode_ascii_text(value) {
                Ok(fs) => frames.extend(fs),
                Err(e) => match hid_fallback.and_then(fallback_frames) {
                    Some(fs) => frames.extend(fs),
                    None => return Err(e),
                },
            },
            MacroStep::Scroll { delta } => frames.push(encode_scroll(*delta)),
            MacroStep::Delay { ms } => {
                if let Some(last) = frames.last_mut() {
                    last.delay_ms = last.delay_ms.saturating_add(*ms);
                } else {
                    frames.push(HidReportFrame {
                        report_id: 0,
                        data: Vec::new(),
                        delay_ms: *ms,
                    });
                }
            }
        }
    }
    Ok(frames)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presets::{builtin_presets, find_preset, MacroStep};

    #[test]
    fn report_descriptor_declares_keyboard_and_mouse_reports() {
        assert!(HID_REPORT_DESCRIPTOR.len() > 60);
        // 包含 Report ID 1 与 Report ID 2 声明
        let has = |id: u8| {
            HID_REPORT_DESCRIPTOR
                .windows(2)
                .any(|w| w[0] == 0x85 && w[1] == id)
        };
        assert!(has(REPORT_ID_KEYBOARD));
        assert!(has(REPORT_ID_MOUSE));
        assert_eq!(HID_REPORT_DESCRIPTOR.last(), Some(&0xC0));
    }

    #[test]
    fn encodes_ctrl_backtick_and_letters() {
        let frames = encode_key_combo("CTRL+`").unwrap();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].report_id, 1);
        assert_eq!(frames[0].data, vec![0x01, 0, 0x35, 0, 0, 0, 0, 0]);
        assert_eq!(frames[1].data, vec![0u8; 8]);

        let frames = encode_key_combo("CTRL+SHIFT+P").unwrap();
        assert_eq!(frames[0].data[0], 0x03);
        assert_eq!(frames[0].data[2], 0x13); // P
        let win = encode_key_combo("WIN+D").unwrap();
        assert_eq!(win[0].data[0], 0x08);
        assert_eq!(win[0].data[2], 0x07); // D
        let f11 = encode_key_combo("F11").unwrap();
        assert_eq!(f11[0].data[2], 0x44);
        let f24 = encode_key_combo("F24").unwrap();
        assert_eq!(f24[0].data[2], 0x73);
        let pageup = encode_key_combo("CTRL+PAGEUP").unwrap();
        assert_eq!(pageup[0].data[2], 0x4B);
        let lbr = encode_key_combo("CTRL+LBRACKET").unwrap();
        assert_eq!(lbr[0].data[2], 0x2F);
        let rbr = encode_key_combo("CTRL+RBRACKET").unwrap();
        assert_eq!(rbr[0].data[2], 0x30);
        let backspace = encode_key_combo("CTRL+BACKSPACE").unwrap();
        assert_eq!(backspace[0].data[2], 0x2A);
        let esc = encode_key_combo("ESC").unwrap();
        assert_eq!(esc[0].data[2], 0x29);
        assert!(encode_key_combo("").is_none());
        assert!(encode_key_combo("CTRL+NOPE").is_none());
        assert!(encode_key_combo("CTRL").is_none());
    }

    #[test]
    fn encodes_oem_keys_in_combos() {
        for (spec, usage) in [
            ("CTRL+;", 0x33u8),
            ("CTRL+'", 0x34),
            ("CTRL+\\", 0x31),
            ("CTRL+`", 0x35),
        ] {
            let f = encode_key_combo(spec).unwrap();
            assert_eq!(f[0].data[2], usage, "{spec}");
        }
    }

    #[test]
    fn ascii_text_handles_case_digits_and_symbols() {
        let frames = encode_ascii_text("aA1?/").unwrap();
        assert_eq!(frames.len(), 5 * 2);
        // a
        assert_eq!(frames[0].data[0], 0);
        assert_eq!(frames[0].data[2], 0x04);
        // A
        assert_eq!(frames[2].data[0], MOD_SHIFT);
        assert_eq!(frames[2].data[2], 0x04);
        // 1
        assert_eq!(frames[4].data[2], 0x1E);
        // ?
        assert_eq!(frames[6].data[0], MOD_SHIFT);
        assert_eq!(frames[6].data[2], 0x38);
        // /
        assert_eq!(frames[8].data[0], 0);
        assert_eq!(frames[8].data[2], 0x38);
        // 每字符后都有释放帧
        for pair in frames.chunks(2) {
            assert_eq!(pair[1].data, vec![0u8; 8]);
        }
    }

    #[test]
    fn ascii_text_rejects_chinese_with_friendly_error() {
        let err = encode_ascii_text("继续").unwrap_err();
        assert!(err.contains("WiFi/USB"), "err={err}");
        assert!(err.contains("继续"));
    }

    #[test]
    fn encodes_slash_compact_macro_with_enter() {
        let frames = encode_macro_steps(
            &[
                MacroStep::Text {
                    value: "/compact".into(),
                },
                MacroStep::Key {
                    spec: "ENTER".into(),
                },
            ],
            None,
        )
        .unwrap();
        // 8 个 ASCII 字符 * 2 帧 + Enter 2 帧
        assert_eq!(frames.len(), 18);
        assert_eq!(frames[0].data[2], 0x38); // '/'
        assert_eq!(frames[2].data[2], 0x06); // 'c'
        let enter = &frames[frames.len() - 2];
        assert_eq!(enter.data[2], 0x28);
    }

    #[test]
    fn encodes_all_builtin_preset_actions() {
        let presets = builtin_presets();
        // 允许中文文本宏在无 fallback 时返回友好错误；其余动作必须可编码
        for p in &presets {
            for a in &p.context_actions {
                let res = encode_macro_steps(&a.steps, a.hid_fallback.as_deref());
                match res {
                    Ok(frames) => assert!(!frames.is_empty(), "{}/{} 空帧", p.id, a.id),
                    Err(e) => assert!(
                        e.contains("ASCII") || e.contains("WiFi/USB"),
                        "{}/{} 意外错误: {e}",
                        p.id,
                        a.id
                    ),
                }
            }
        }
        // 非 ASCII 文本宏带 hid_fallback 时降级为按键
        let cc = find_preset(&presets, "claude_code").unwrap();
        let cont = cc.context_actions.iter().find(|a| a.id == "continue").unwrap();
        let ok = encode_macro_steps(&cont.steps, Some("ENTER")).unwrap();
        assert_eq!(ok[ok.len() - 2].data[2], 0x28);
        let no_fb = encode_macro_steps(&cont.steps, None);
        assert!(no_fb.is_err());
    }

    #[test]
    fn scroll_encodes_mouse_report_id_2() {
        let up = encode_scroll(3);
        assert_eq!(up.report_id, 2);
        assert_eq!(up.data, vec![0, 0, 0, 3]);
        let down = encode_scroll(-2);
        assert_eq!(down.data, vec![0, 0, 0, 254]); // -2 as u8
        let clamp = encode_scroll(999);
        assert_eq!(clamp.data[3], 127);
    }

    #[test]
    fn delay_step_accumulates_into_previous_frame() {
        let frames = encode_macro_steps(
            &[
                MacroStep::Key {
                    spec: "CTRL+C".into(),
                },
                MacroStep::Delay { ms: 120 },
                MacroStep::Scroll { delta: 1 },
            ],
            None,
        )
        .unwrap();
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[1].delay_ms, 10 + 120);
        assert_eq!(frames[2].report_id, 2);
    }

    #[test]
    fn mouse_move_clamps_and_preserves_buttons() {
        let f = encode_mouse_move(300, -999, 0x05);
        assert_eq!(f.report_id, REPORT_ID_MOUSE);
        assert_eq!(f.data, vec![0x05, 127, (-127i8) as u8, 0]);
        let g = encode_mouse_move(-5, 9, 0);
        assert_eq!(g.data, vec![0, (-5i8) as u8, 9, 0]);
    }

    #[test]
    fn mouse_buttons_map_left_right_middle() {
        for (name, mask) in [("left", 0x01u8), ("RIGHT", 0x02), ("Middle", 0x04)] {
            let down = encode_mouse_button(name, true).unwrap();
            let up = encode_mouse_button(name, false).unwrap();
            assert_eq!(down.report_id, REPORT_ID_MOUSE);
            assert_eq!(down.data, vec![mask, 0, 0, 0]);
            assert_eq!(up.data, vec![0, 0, 0, 0]);
        }
        assert!(encode_mouse_button("back", true).is_none());
        assert!(encode_mouse_click("nope", false).is_none());
    }

    #[test]
    fn mouse_click_single_and_double_frame_sequences() {
        let one = encode_mouse_click("left", false).unwrap();
        assert_eq!(one.len(), 2);
        assert_eq!(one[0].data[0], 0x01);
        assert_eq!(one[1].data[0], 0x00);
        let two = encode_mouse_click("right", true).unwrap();
        assert_eq!(two.len(), 4);
        assert_eq!(two[0].data[0], 0x02);
        assert_eq!(two[1].data[0], 0x00);
        assert_eq!(two[2].data[0], 0x02);
        assert_eq!(two[3].data[0], 0x00);
    }
}
