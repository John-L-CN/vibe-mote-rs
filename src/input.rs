//! 文本上屏：SendInput（Unicode）+ 流式替换。
//!
//! 流式识别时，遥控器每来一段中间结果，就把输入框里上一段"已打进去的文本"改成新文本：
//! 只删掉公共前缀之后的部分（Backspace），再补打新增部分。松手拿到最终（纠错后）文本时
//! 同样做一次最小替换 —— 用户看到的就是"边说边出字，松手后自动变成最终版"。
//!
//! 说明：Backspace 次数按 grapheme cluster 计（浏览器 / Electron 输入框的删除语义），
//! 对中文、英文和常见符号都与输入法自带行为一致。

use std::time::Duration;
use unicode_segmentation::UnicodeSegmentation;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, VIRTUAL_KEY, VK_BACK,
};

fn kb_input(vk: VIRTUAL_KEY, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn send(items: &[INPUT]) -> bool {
    if items.is_empty() {
        return true;
    }
    let sent = unsafe { SendInput(items, std::mem::size_of::<INPUT>() as i32) };
    sent as usize == items.len()
}

/// 发送一段 UTF-16 code unit 序列（每批 32 个 code unit，一批一次 SendInput）。
pub fn send_unicode_units(units: &[u16]) -> bool {
    let mut ok = true;
    for chunk in units.chunks(32) {
        let mut items = Vec::with_capacity(chunk.len() * 2);
        for &u in chunk {
            items.push(kb_input(VIRTUAL_KEY(0), u, KEYEVENTF_UNICODE));
            items.push(kb_input(
                VIRTUAL_KEY(0),
                u,
                KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
            ));
        }
        ok &= send(&items);
        std::thread::sleep(Duration::from_millis(1));
    }
    ok
}

/// 直接输入文本（中文靠 KEYEVENTF_UNICODE 才能上屏）。
pub fn type_text(text: &str) -> bool {
    let units: Vec<u16> = text.encode_utf16().collect();
    send_unicode_units(&units)
}

/// 连按 n 次 Backspace。
pub fn backspace(n: usize) -> bool {
    if n == 0 {
        return true;
    }
    let mut ok = true;
    let mut left = n;
    while left > 0 {
        let batch = left.min(32);
        let mut items = Vec::with_capacity(batch * 2);
        for _ in 0..batch {
            items.push(kb_input(VK_BACK, 0, KEYBD_EVENT_FLAGS(0)));
            items.push(kb_input(VK_BACK, 0, KEYEVENTF_KEYUP));
        }
        ok &= send(&items);
        left -= batch;
        std::thread::sleep(Duration::from_millis(1));
    }
    ok
}

/// 计算把 prev 改成 next 需要的最少操作：(Backspace 次数, 要补打的文本)。
/// 按 Unicode 标量值找公共前缀；删除数按 grapheme cluster 计。
pub fn compute_diff(prev: &str, next: &str) -> (usize, String) {
    let mut common = 0usize;
    for (a, b) in prev.chars().zip(next.chars()) {
        if a != b {
            break;
        }
        common += a.len_utf8();
    }
    let common = if prev.is_char_boundary(common) && next.is_char_boundary(common) {
        common
    } else {
        0
    };
    let del_part = &prev[common..];
    let ins_part = &next[common..];
    let del = del_part.graphemes(true).count();
    (del, ins_part.to_string())
}

/// 记录"当前已打进目标输入框的文本"，每次用最小 diff 替换成新文本。
#[derive(Default)]
pub struct StreamingTyper {
    typed: String,
}

impl StreamingTyper {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn typed(&self) -> &str {
        &self.typed
    }

    pub fn is_empty(&self) -> bool {
        self.typed.is_empty()
    }

    /// 把输入框里当前文本改成 `next`。返回 false 表示 SendInput 有失败（但状态仍按 next 记）。
    pub fn replace_all(&mut self, next: &str) -> bool {
        if self.typed == next {
            return true;
        }
        let (del, ins) = compute_diff(&self.typed, next);
        let mut ok = true;
        if del > 0 {
            ok &= backspace(del);
            std::thread::sleep(Duration::from_millis(12));
        }
        if !ins.is_empty() {
            ok &= type_text(&ins);
        }
        self.typed = next.to_string();
        ok
    }

    /// 清掉已经打进去的文本（例如会话失败/取消）。
    pub fn clear(&mut self) -> bool {
        self.replace_all("")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_appends_incrementally() {
        assert_eq!(compute_diff("你好", "你好吗"), (0, "吗".to_string()));
        assert_eq!(compute_diff("", "你好"), (0, "你好".to_string()));
        assert_eq!(compute_diff("你好", "你好"), (0, String::new()));
    }

    #[test]
    fn diff_replaces_revised_suffix() {
        assert_eq!(compute_diff("今天天汽", "今天天气"), (1, "气".to_string()));
        assert_eq!(compute_diff("牙牙宝贝", "雅雅宝贝"), (4, "雅雅宝贝".to_string()));
        assert_eq!(compute_diff("abc", "ab"), (1, String::new()));
    }
}
