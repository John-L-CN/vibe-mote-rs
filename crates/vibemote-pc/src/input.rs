//! 文本上屏：SendInput（Unicode）+ 流式替换。
//!
//! 流式识别时，遥控器每来一段中间结果，就把输入框里上一段"已打进去的文本"改成新文本：
//! 只删掉公共前缀之后的部分（Backspace），再补打新增部分。松手拿到最终（纠错后）文本时
//! 同样做一次最小替换 —— 用户看到的就是"边说边出字，松手后自动变成最终版"。
//!
//! 说明：Backspace 次数按 grapheme cluster 计（浏览器 / Electron 输入框的删除语义），
//! 对中文、英文和常见符号都与输入法自带行为一致。

use std::sync::{mpsc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use unicode_segmentation::UnicodeSegmentation;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, VIRTUAL_KEY, VK_BACK,
};
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

fn foreground_hwnd() -> Option<isize> {
    let h = unsafe { GetForegroundWindow() };
    let v = h.0 as isize;
    if v == 0 {
        None
    } else {
        Some(v)
    }
}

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

/// 发送一段 UTF-16 code unit 序列（每批 16 个 code unit，降低 Electron/浏览器丢键概率）。
pub fn send_unicode_units(units: &[u16]) -> bool {
    let mut ok = true;
    for chunk in units.chunks(16) {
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
        std::thread::sleep(Duration::from_millis(2));
    }
    ok
}

/// 直接输入文本（中文靠 KEYEVENTF_UNICODE 才能上屏）。
pub fn type_text(text: &str) -> bool {
    let units: Vec<u16> = text.encode_utf16().collect();
    send_unicode_units(&units)
}

/// 连按 n 次 Backspace（每批最多 8 个，避免 Electron / 浏览器队列吞掉退格键）。
pub fn backspace(n: usize) -> bool {
    if n == 0 {
        return true;
    }
    let mut ok = true;
    let mut left = n;
    while left > 0 {
        let batch = left.min(8);
        let mut items = Vec::with_capacity(batch * 2);
        for _ in 0..batch {
            items.push(kb_input(VK_BACK, 0, KEYBD_EVENT_FLAGS(0)));
            items.push(kb_input(VK_BACK, 0, KEYEVENTF_KEYUP));
        }
        ok &= send(&items);
        left -= batch;
        std::thread::sleep(Duration::from_millis(4));
    }
    ok
}

/// 计算把 prev 改成 next 需要的最少操作：(Backspace 次数, 要补打的文本)。
/// 按 grapheme cluster 找公共前缀并计算删除数，避免切在多码点 Emoji 或组合字符中间。
pub fn compute_diff(prev: &str, next: &str) -> (usize, String) {
    let mut common = 0usize;
    for (a, b) in prev.graphemes(true).zip(next.graphemes(true)) {
        if a != b {
            break;
        }
        common += a.len();
    }
    let del_part = &prev[common..];
    let ins_part = &next[common..];
    let del = del_part.graphemes(true).count();
    (del, ins_part.to_string())
}

/// 记录"当前已打进目标输入框的文本"，每次用最小 diff 替换成新文本。
/// 同时记录初始前景窗口句柄：若用户中途切走了焦点，不再发送 Backspace，防止误删其他窗口内容。
#[derive(Default)]
pub struct StreamingTyper {
    typed: String,
    target_hwnd: Option<isize>,
    focus_lost: bool,
}

impl StreamingTyper {
    pub fn new() -> Self {
        Self::new_with_hwnd(foreground_hwnd())
    }

    pub fn new_with_hwnd(target_hwnd: Option<isize>) -> Self {
        Self {
            typed: String::new(),
            target_hwnd,
            focus_lost: false,
        }
    }

    #[allow(dead_code)]
    pub fn typed(&self) -> &str {
        &self.typed
    }

    pub fn is_empty(&self) -> bool {
        self.typed.is_empty()
    }

    pub fn focus_lost(&self) -> bool {
        self.focus_lost
    }

    /// 把输入框里当前文本改成 `next`。返回 false 表示 SendInput 有失败或焦点已切换。
    pub fn replace_all(&mut self, next: &str) -> bool {
        if self.typed == next {
            return true;
        }
        let cur_hwnd = foreground_hwnd();
        if !self.typed.is_empty() {
            if let (Some(orig), Some(cur)) = (self.target_hwnd, cur_hwnd) {
                if orig != cur {
                    self.focus_lost = true;
                    return false;
                }
            }
        } else if cur_hwnd.is_some() {
            self.target_hwnd = cur_hwnd;
        }

        let (del, ins) = compute_diff(&self.typed, next);
        let mut ok = true;
        if del > 0 {
            ok &= backspace(del);
            std::thread::sleep(Duration::from_millis(16));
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

enum TyperCmd {
    Reset {
        gen: u64,
        target_hwnd: Option<isize>,
    },
    Partial {
        gen: u64,
        text: String,
    },
    Finalize {
        gen: u64,
        text: String,
    },
    Clear {
        gen: u64,
    },
    TypeText {
        text: String,
    },
    Stop,
}

/// 独立串行打字后台线程：避免长句 `SendInput` + sleep 阻塞主事件循环。
pub struct TyperWorker {
    tx: mpsc::Sender<TyperCmd>,
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl TyperWorker {
    pub fn spawn<F>(on_log: F) -> Self
    where
        F: Fn(String) + Send + 'static,
    {
        let (tx, rx) = mpsc::channel::<TyperCmd>();
        let handle = thread::Builder::new()
            .name("typer-worker".into())
            .spawn(move || {
                let mut cur_gen = 0u64;
                let mut typer = StreamingTyper::new_with_hwnd(None);
                let mut focus_warned = false;
                let mut pending: Option<TyperCmd> = None;

                loop {
                    let cmd = match pending.take() {
                        Some(c) => c,
                        None => match rx.recv() {
                            Ok(c) => c,
                            Err(_) => break,
                        },
                    };
                    match cmd {
                        TyperCmd::Stop => break,
                        TyperCmd::Reset { gen, target_hwnd } => {
                            cur_gen = gen;
                            typer = StreamingTyper::new_with_hwnd(target_hwnd);
                            focus_warned = false;
                        }
                        TyperCmd::Partial { gen, mut text } => {
                            if gen != cur_gen {
                                continue;
                            }
                            let mut superseded = false;
                            while let Ok(next_cmd) = rx.try_recv() {
                                match next_cmd {
                                    TyperCmd::Partial {
                                        gen: g2,
                                        text: t2,
                                    } if g2 == gen => {
                                        text = t2;
                                    }
                                    TyperCmd::Finalize { gen: g2, .. }
                                    | TyperCmd::Clear { gen: g2 }
                                        if g2 == gen =>
                                    {
                                        pending = Some(next_cmd);
                                        superseded = true;
                                        break;
                                    }
                                    TyperCmd::Reset { .. } | TyperCmd::Stop => {
                                        pending = Some(next_cmd);
                                        superseded = true;
                                        break;
                                    }
                                    other => {
                                        pending = Some(other);
                                        break;
                                    }
                                }
                            }
                            if superseded {
                                continue;
                            }
                            if !typer.replace_all(&text) {
                                if typer.focus_lost() {
                                    if !focus_warned {
                                        focus_warned = true;
                                        on_log(
                                            "焦点已切离原输入框，已停止修改避免误删".into(),
                                        );
                                    }
                                } else {
                                    on_log(
                                        "SendInput 未全部成功（目标窗口可能是管理员权限）".into(),
                                    );
                                }
                            }
                        }
                        TyperCmd::Finalize { gen, text } => {
                            if gen != cur_gen {
                                continue;
                            }
                            if !typer.replace_all(&text) {
                                if typer.focus_lost() {
                                    if !focus_warned {
                                        focus_warned = true;
                                        on_log(
                                            "焦点已切离原输入框，已停止修改避免误删".into(),
                                        );
                                    }
                                } else {
                                    on_log(
                                        "SendInput 未全部成功（目标窗口可能是管理员权限）".into(),
                                    );
                                }
                            }
                        }
                        TyperCmd::Clear { gen } => {
                            if gen != cur_gen {
                                continue;
                            }
                            if !typer.is_empty() && !typer.clear() && typer.focus_lost() && !focus_warned {
                                focus_warned = true;
                                on_log("焦点已切离原输入框，已停止清理避免误删".into());
                            }
                        }
                        TyperCmd::TypeText { text } => {
                            if !type_text(&text) {
                                on_log("快捷文本 SendInput 未全部成功（目标窗口可能是管理员权限）".into());
                            }
                        }
                    }
                }
            })
            .ok();
        Self {
            tx,
            handle: Mutex::new(handle),
        }
    }

    /// 开启新语音段：在调用当下立刻捕获前景窗口句柄，避免异步延迟导致焦点错位。
    pub fn reset(&self, gen: u64) {
        let target_hwnd = foreground_hwnd();
        let _ = self.tx.send(TyperCmd::Reset { gen, target_hwnd });
    }

    pub fn partial(&self, gen: u64, text: String) {
        let _ = self.tx.send(TyperCmd::Partial { gen, text });
    }

    pub fn finalize(&self, gen: u64, text: String) {
        let _ = self.tx.send(TyperCmd::Finalize { gen, text });
    }

    pub fn clear(&self, gen: u64) {
        let _ = self.tx.send(TyperCmd::Clear { gen });
    }

    pub fn type_text_async(&self, text: String) {
        let _ = self.tx.send(TyperCmd::TypeText { text });
    }

    pub fn stop(&self) {
        let _ = self.tx.send(TyperCmd::Stop);
        if let Ok(mut g) = self.handle.lock() {
            if let Some(h) = g.take() {
                let _ = h.join();
            }
        }
    }
}

impl Drop for TyperWorker {
    fn drop(&mut self) {
        self.stop();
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

    #[test]
    fn diff_aligns_on_grapheme_clusters() {
        // 多码点肤色 Emoji：共用基字符 👍，但必须按整个字素替换，不能切在中间
        assert_eq!(
            compute_diff("a👍🏽", "a👍🏻"),
            (1, "👍🏻".to_string())
        );
        // 组合变音符号：e + combining acute vs e + combining circumflex
        assert_eq!(
            compute_diff("e\u{0301}x", "e\u{0302}x"),
            (2, "e\u{0302}x".to_string())
        );
        // 相同字素前缀保留
        assert_eq!(
            compute_diff("👨‍👩‍👧‍👦好", "👨‍👩‍👧‍👦棒"),
            (1, "棒".to_string())
        );
    }
}
