//! 遥控器普通按键接管：通过官方签名的 USBPcap 旁路读取蓝牙 USB ACL 包，
//! 解析 BLE ATT Handle Value Notification（0x1B）中的按键报告，并用 SendInput
//! 合成键盘/鼠标快捷键。
//!
//! 背景：Windows 11 Build 26100 下 Chromecast Remote (VID 18D1 / PID 9450)
//! 在 ATT handle 0x0029 上发送 8 字节 1-based HID Array 报告（0x01..=0x11），
//! 与其 ReportDescriptor 声明的 2 字节不匹配，导致 HIDCLASS 全部丢弃、Windows 无反应。
//! 通过 USBPcap 只捕获蓝牙适配器这一台 USB 设备，即可零注入、免 Frida 实时读取全部按键。

use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::Duration;

use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MOUSEEVENTF_WHEEL, MOUSEINPUT, VIRTUAL_KEY,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const USBPCAP_DEFAULT_EXE: &str = r"C:\Program Files\USBPcap\USBPcapCMD.exe";
const ATT_HID_REPORT_HANDLE: u16 = 0x0029;
const WHEEL_DELTA: i32 = 120;

#[derive(Debug, Clone)]
pub enum KeyEvent {
    Ready(String),
    Unavailable(String),
    Down(&'static str),
    Up(&'static str),
}

pub struct KeysHandle {
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
}

impl KeysHandle {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Ok(mut g) = self.child.lock() {
            if let Some(mut c) = g.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }
}

impl Drop for KeysHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 遥控器 14 个可映射按键的顺序与中文名（供配置默认值与网页控制台使用）。
#[allow(dead_code)]
pub const ALL_KEYS: &[(&str, &str)] = &[
    ("up", "上"),
    ("down", "下"),
    ("left", "左"),
    ("right", "右"),
    ("ok", "OK 确认"),
    ("back", "返回"),
    ("home", "主页"),
    ("volup", "音量 +"),
    ("voldown", "音量 -"),
    ("mute", "静音"),
    ("youtube", "YouTube"),
    ("netflix", "Netflix"),
    ("power", "电源"),
    ("input", "输入源"),
];

pub fn default_key_map() -> BTreeMap<String, String> {
    // 默认面向网页版 AGY / DSH 的高频操控方案
    let pairs = [
        ("up", "SCROLL_UP"),
        ("down", "SCROLL_DOWN"),
        ("left", "CTRL+PAGEUP"),
        ("right", "CTRL+PAGEDOWN"),
        ("ok", "ENTER"),
        ("back", "ESC"),
        ("home", "CTRL+T"),
        ("volup", "VOLUME_UP"),
        ("voldown", "VOLUME_DOWN"),
        ("mute", "VOLUME_MUTE"),
        ("youtube", "CTRL+R"),
        ("netflix", "CTRL+Z"),
        ("power", "F11"),
        ("input", "ALT+TAB"),
    ];
    pairs
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// Chromecast Remote ReportDescriptor 1-based Array Index -> 按键 ID。
/// 经实测与设备 ReportDescriptor (0x050C...1501 2511) 一一对应。
pub fn index_to_key(code: u8) -> Option<&'static str> {
    match code {
        0x01 => Some("power"),
        0x02 => Some("play_pause"),
        0x03 => Some("up"),
        0x04 => Some("down"),
        0x05 => Some("left"),
        0x06 => Some("right"),
        0x07 => Some("ok"),
        0x08 => Some("mute"),
        // 0x09 是语音键在 HID 层的伴随码，语音已由 ATVV 接管，这里忽略
        0x0A => Some("home"),
        0x0B => Some("back"),
        0x0C => Some("volup"),
        0x0D => Some("voldown"),
        0x0E => Some("youtube"),
        0x0F => Some("netflix"),
        0x11 => Some("input"),
        _ => None,
    }
}

/// 兼容标准 3 字节 Consumer Control ([0x02, lo, hi]) usage -> 按键 ID。
pub fn usage_to_key(usage: u16) -> Option<&'static str> {
    match usage {
        0x019E => Some("power"),
        0x00CD => Some("play_pause"),
        0x0042 => Some("up"),
        0x0043 => Some("down"),
        0x0044 => Some("left"),
        0x0045 => Some("right"),
        0x0041 => Some("ok"),
        0x00E2 => Some("mute"),
        0x0223 => Some("home"),
        0x0224 => Some("back"),
        0x00E9 => Some("volup"),
        0x00EA => Some("voldown"),
        0x0077 => Some("youtube"),
        0x0078 => Some("netflix"),
        0x0089 | 0x0189 => Some("input"),
        _ => None,
    }
}

fn find_usbpcap_exe() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("VIBEMOTE_USBPCAP") {
        let pb = PathBuf::from(p.trim());
        if pb.is_file() {
            return Some(pb);
        }
    }
    let def = Path::new(USBPCAP_DEFAULT_EXE);
    if def.is_file() {
        return Some(def.to_path_buf());
    }
    let alt = Path::new(r"C:\Program Files (x86)\USBPcap\USBPcapCMD.exe");
    if alt.is_file() {
        return Some(alt.to_path_buf());
    }
    None
}

fn run_hidden(exe: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new(exe)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn extract_brace<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("{{{key}=");
    let start = line.find(&needle)? + needle.len();
    let rest = &line[start..];
    let end = rest.find('}')?;
    Some(&rest[..end])
}

/// 枚举所有 `\\.\USBPcapN`，自动定位挂着 Chromecast Remote 或 Bluetooth Adapter 的设备号。
fn discover_bt_target(exe: &Path) -> Result<(String, String, String), String> {
    let ifaces_raw = run_hidden(exe, &["--extcap-interfaces"])
        .ok_or_else(|| "无法调用 USBPcapCMD.exe".to_string())?;
    let mut ifaces = Vec::new();
    for line in ifaces_raw.lines() {
        if line.starts_with("interface ") {
            if let Some(v) = extract_brace(line, "value") {
                ifaces.push(v.to_string());
            }
        }
    }
    if ifaces.is_empty() {
        return Err("未检测到 USBPcap 过滤接口（驱动未生效或尚未重启）".into());
    }

    let mut fallback: Option<(String, String, String)> = None;
    for iface in &ifaces {
        let Some(cfg_raw) = run_hidden(exe, &["--extcap-config", "--extcap-interface", iface])
        else {
            continue;
        };
        let mut root_names: BTreeMap<String, String> = BTreeMap::new();
        let mut parent_of: BTreeMap<String, String> = BTreeMap::new();
        let mut remote_node: Option<String> = None;
        let mut bt_root: Option<(String, String)> = None;

        for line in cfg_raw.lines() {
            if !line.starts_with("value ") {
                continue;
            }
            let Some(val) = extract_brace(line, "value") else {
                continue;
            };
            let disp = extract_brace(line, "display").unwrap_or("");
            if let Some(p) = extract_brace(line, "parent") {
                parent_of.insert(val.to_string(), p.to_string());
            } else {
                root_names.insert(val.to_string(), disp.to_string());
                if disp.to_ascii_lowercase().contains("bluetooth") {
                    bt_root = Some((val.to_string(), disp.to_string()));
                }
            }
            let low = disp.to_ascii_lowercase();
            if low.contains("chromecast remote") || low.contains("google tv") {
                remote_node = Some(val.to_string());
            }
        }

        // 优先顺着 Chromecast Remote 节点向上找它的根 USB 设备号
        if let Some(mut cur) = remote_node {
            while let Some(p) = parent_of.get(&cur) {
                cur = p.clone();
            }
            let label = root_names
                .get(&cur)
                .cloned()
                .unwrap_or_else(|| format!("设备 {cur}"));
            return Ok((iface.clone(), cur, label));
        }
        if fallback.is_none() {
            if let Some((dev, label)) = bt_root {
                fallback = Some((iface.clone(), dev, label));
            }
        }
    }

    fallback.ok_or_else(|| "USBPcap 列表里未找到蓝牙适配器设备".into())
}

/// 从一帧 USBPcap 数据包中提取当前按住的按键 ID 集合。
/// 返回 `Some(keys)` 表示这是一帧遥控器按键报告；返回 `None` 表示无关包（如语音/电量/其他设备）。
pub fn parse_usbpcap_key_packet(pkt: &[u8]) -> Option<Vec<&'static str>> {
    if pkt.len() < 27 {
        return None;
    }
    let hdr_len = u16::from_le_bytes([pkt[0], pkt[1]]) as usize;
    let dlen = u32::from_le_bytes([pkt[23], pkt[24], pkt[25], pkt[26]]) as usize;
    if hdr_len < 27 || hdr_len + dlen > pkt.len() {
        return None;
    }
    let payload = &pkt[hdr_len..hdr_len + dlen];
    // HCI ACL (4B) + L2CAP header (4B, CID=0x0004 ATT) + ATT opcode 0x1B (Handle Value Notification) + handle (2B)
    if payload.len() < 11 || payload[6] != 0x04 || payload[7] != 0x00 || payload[8] != 0x1B {
        return None;
    }
    let att_handle = u16::from_le_bytes([payload[9], payload[10]]);
    let val = &payload[11..];

    if att_handle == ATT_HID_REPORT_HANDLE && val.len() == 8 {
        let mut keys = Vec::new();
        for &b in val {
            if b != 0 {
                if let Some(k) = index_to_key(b) {
                    if !keys.contains(&k) {
                        keys.push(k);
                    }
                }
            }
        }
        return Some(keys);
    }

    if val.len() == 3 && val[0] == 0x02 {
        let usage = u16::from_le_bytes([val[1], val[2]]);
        if usage == 0 {
            return Some(Vec::new());
        }
        if let Some(k) = usage_to_key(usage) {
            return Some(vec![k]);
        }
    }

    None
}

pub fn spawn_keys(tx: mpsc::Sender<KeyEvent>) -> Arc<KeysHandle> {
    let stop = Arc::new(AtomicBool::new(false));
    let child = Arc::new(Mutex::new(None));
    let stop2 = Arc::clone(&stop);
    let child2 = Arc::clone(&child);
    let _ = thread::Builder::new()
        .name("remote-keys".into())
        .spawn(move || run_loop(tx, stop2, child2));
    Arc::new(KeysHandle { stop, child })
}

fn run_loop(
    tx: mpsc::Sender<KeyEvent>,
    stop: Arc<AtomicBool>,
    child_slot: Arc<Mutex<Option<Child>>>,
) {
    let Some(exe) = find_usbpcap_exe() else {
        let _ = tx.send(KeyEvent::Unavailable(
            "未安装 USBPcap（仅语音可用，普通按键未接管）".into(),
        ));
        return;
    };

    let mut last_err = String::new();
    while !stop.load(Ordering::Relaxed) {
        let target = match discover_bt_target(&exe) {
            Ok(t) => t,
            Err(e) => {
                if e != last_err {
                    let _ = tx.send(KeyEvent::Unavailable(e.clone()));
                    last_err = e;
                }
                sleep_interruptible(&stop, 3000);
                continue;
            }
        };
        let (iface, dev, label) = target;
        let mut child = match Command::new(&exe)
            .args(["-d", &iface, "--devices", &dev, "-o", "-"])
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                let msg = format!("启动 USBPcap 采集失败：{e}");
                if msg != last_err {
                    let _ = tx.send(KeyEvent::Unavailable(msg.clone()));
                    last_err = msg;
                }
                sleep_interruptible(&stop, 3000);
                continue;
            }
        };
        let Some(mut stdout) = child.stdout.take() else {
            let _ = child.kill();
            sleep_interruptible(&stop, 2000);
            continue;
        };
        *child_slot.lock().unwrap() = Some(child);

        // 先读 24 字节 PCAP Global Header，确认通道已真正吐流
        let mut ghdr = [0u8; 24];
        if stdout.read_exact(&mut ghdr).is_err() {
            cleanup_child(&child_slot);
            let msg = "USBPcap 管道打开失败（请确认以管理员身份运行或驱动已生效）".to_string();
            if msg != last_err {
                let _ = tx.send(KeyEvent::Unavailable(msg.clone()));
                last_err = msg;
            }
            sleep_interruptible(&stop, 3000);
            continue;
        }

        last_err.clear();
        let _ = tx.send(KeyEvent::Ready(format!("{iface} · {label}")));

        let mut held: HashSet<&'static str> = HashSet::new();
        let mut phdr = [0u8; 16];
        let mut pkt = Vec::with_capacity(256);

        while !stop.load(Ordering::Relaxed) {
            if stdout.read_exact(&mut phdr).is_err() {
                break;
            }
            let incl_len = u32::from_le_bytes([phdr[8], phdr[9], phdr[10], phdr[11]]) as usize;
            if incl_len > 256 * 1024 {
                break;
            }
            pkt.resize(incl_len, 0);
            if stdout.read_exact(&mut pkt).is_err() {
                break;
            }
            if let Some(now_keys) = parse_usbpcap_key_packet(&pkt) {
                let next: HashSet<&'static str> = now_keys.into_iter().collect();
                for &k in &next {
                    if !held.contains(k) {
                        let _ = tx.send(KeyEvent::Down(k));
                    }
                }
                for &k in &held {
                    if !next.contains(k) {
                        let _ = tx.send(KeyEvent::Up(k));
                    }
                }
                held = next;
            }
        }

        // 释放残留按住状态
        for k in held.drain() {
            let _ = tx.send(KeyEvent::Up(k));
        }
        cleanup_child(&child_slot);
        if !stop.load(Ordering::Relaxed) {
            sleep_interruptible(&stop, 1500);
        }
    }
}

fn cleanup_child(slot: &Arc<Mutex<Option<Child>>>) {
    if let Ok(mut g) = slot.lock() {
        if let Some(mut c) = g.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn sleep_interruptible(stop: &Arc<AtomicBool>, total_ms: u64) {
    let mut waited = 0u64;
    while waited < total_ms && !stop.load(Ordering::Relaxed) {
        let step = (total_ms - waited).min(100);
        thread::sleep(Duration::from_millis(step));
        waited += step;
    }
}

// ============================================================ SendInput 动作合成

fn vk_of(name: &str) -> Option<u16> {
    let up = name.trim().to_ascii_uppercase();
    match up.as_str() {
        "CTRL" | "CONTROL" => Some(0x11),
        "LCTRL" => Some(0xA2),
        "RCTRL" => Some(0xA3),
        "SHIFT" => Some(0x10),
        "LSHIFT" => Some(0xA0),
        "RSHIFT" => Some(0xA1),
        "ALT" => Some(0x12),
        "LALT" => Some(0xA4),
        "RALT" => Some(0xA5),
        "WIN" | "LWIN" | "META" | "SUPER" => Some(0x5B),
        "RWIN" => Some(0x5C),
        "APPS" | "MENU" => Some(0x5D),
        "BACKSPACE" | "BS" => Some(0x08),
        "TAB" => Some(0x09),
        "ENTER" | "RETURN" => Some(0x0D),
        "ESC" | "ESCAPE" => Some(0x1B),
        "SPACE" => Some(0x20),
        "PAGEUP" | "PGUP" => Some(0x21),
        "PAGEDOWN" | "PGDN" => Some(0x22),
        "END" => Some(0x23),
        "HOME" => Some(0x24),
        "LEFT" => Some(0x25),
        "UP" => Some(0x26),
        "RIGHT" => Some(0x27),
        "DOWN" => Some(0x28),
        "INSERT" | "INS" => Some(0x2D),
        "DELETE" | "DEL" => Some(0x2E),
        "MEDIA_NEXT" | "NEXT" => Some(0xB0),
        "MEDIA_PREV" | "PREV" => Some(0xB1),
        "MEDIA_STOP" => Some(0xB2),
        "MEDIA_PLAY_PAUSE" | "PLAY_PAUSE" | "PLAY" => Some(0xB3),
        "VOLUME_MUTE" | "MUTE" => Some(0xAD),
        "VOLUME_DOWN" | "VOLDOWN" => Some(0xAE),
        "VOLUME_UP" | "VOLUP" => Some(0xAF),
        "BROWSER_BACK" => Some(0xA6),
        "BROWSER_FORWARD" => Some(0xA7),
        "BROWSER_REFRESH" => Some(0xA8),
        "BROWSER_HOME" => Some(0xAC),
        "MINUS" | "-" => Some(0xBD),
        "EQUAL" | "=" => Some(0xBB),
        "COMMA" | "," => Some(0xBC),
        "PERIOD" | "." => Some(0xBE),
        "SLASH" | "/" => Some(0xBF),
        "LBRACKET" | "[" => Some(0xDB),
        "RBRACKET" | "]" => Some(0xDD),
        s if s.len() == 1 => {
            let b = s.as_bytes()[0];
            if b.is_ascii_uppercase() || b.is_ascii_digit() {
                Some(b as u16)
            } else {
                None
            }
        }
        s if s.starts_with('F') => {
            let n: u16 = s[1..].parse().ok()?;
            if (1..=24).contains(&n) {
                Some(0x6F + n)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn is_extended_vk(vk: u16) -> bool {
    matches!(
        vk,
        0xA3 | 0xA5
            | 0x5B
            | 0x5C
            | 0x5D
            | 0x2D
            | 0x2E
            | 0x21..=0x28
            | 0x90
            | 0x2C
            | 0x6F
            | 0xAD..=0xB3
            | 0xA6..=0xAC
    )
}

fn kb_ev(vk: u16, up: bool) -> INPUT {
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if is_extended_vk(vk) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn wheel_ev(delta: i32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: delta as u32,
                dwFlags: MOUSEEVENTF_WHEEL,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

pub fn is_scroll_action(spec: &str) -> bool {
    let u = spec.trim().to_ascii_uppercase();
    u == "SCROLL_UP" || u == "SCROLL_DOWN"
}

/// 解析动作字符串（如 `"CTRL+C"`、`"ALT+TAB"`、`"VOLUME_UP"`、`"SCROLL_DOWN"`、`"TEXT:继续"`）并触发一次动作。
pub fn trigger_action(spec: &str) -> bool {
    let s = spec.trim();
    if s.is_empty() {
        return false;
    }
    if let Some(rest) = s.strip_prefix("TEXT:").or_else(|| s.strip_prefix("text:")) {
        if rest.is_empty() {
            return false;
        }
        return crate::input::type_text(rest);
    }
    match s.to_ascii_uppercase().as_str() {
        "SCROLL_UP" => {
            let items = [wheel_ev(WHEEL_DELTA * 3)];
            unsafe { SendInput(&items, std::mem::size_of::<INPUT>() as i32) == 1 }
        }
        "SCROLL_DOWN" => {
            let items = [wheel_ev(-WHEEL_DELTA * 3)];
            unsafe { SendInput(&items, std::mem::size_of::<INPUT>() as i32) == 1 }
        }
        _ => {
            let vks: Vec<u16> = s.split('+').filter_map(vk_of).collect();
            if vks.is_empty() {
                return false;
            }
            let mut items = Vec::with_capacity(vks.len() * 2);
            for &vk in &vks {
                items.push(kb_ev(vk, false));
            }
            for &vk in vks.iter().rev() {
                items.push(kb_ev(vk, true));
            }
            let sent = unsafe { SendInput(&items, std::mem::size_of::<INPUT>() as i32) };
            sent as usize == items.len()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_chromecast_usbpcap_packets() {
        // 真实采集的 Up 键包：hdr_len=27, dlen=19, ACL+L2CAP+ATT 0x1B handle=0x0029, VAL=[03 00..00]
        let mut pkt = vec![0u8; 27 + 19];
        pkt[0..2].copy_from_slice(&27u16.to_le_bytes());
        pkt[23..27].copy_from_slice(&19u32.to_le_bytes());
        let hci = [
            0x10, 0x20, 0x0f, 0x00, 0x0b, 0x00, 0x04, 0x00, 0x1b, 0x29, 0x00, 0x03, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        pkt[27..].copy_from_slice(&hci);
        assert_eq!(parse_usbpcap_key_packet(&pkt), Some(vec!["up"]));

        // 松开包 VAL=[00..00]
        pkt[27 + 11] = 0x00;
        assert_eq!(parse_usbpcap_key_packet(&pkt), Some(vec![]));

        // ATVV 状态包 handle=0x003f 应忽略
        pkt[27 + 9] = 0x3f;
        pkt.truncate(27 + 12);
        pkt[23..27].copy_from_slice(&12u32.to_le_bytes());
        assert_eq!(parse_usbpcap_key_packet(&pkt), None);
    }

    #[test]
    fn maps_vks_correctly() {
        assert_eq!(vk_of("ctrl"), Some(0x11));
        assert_eq!(vk_of("VOLUME_UP"), Some(0xAF));
        assert_eq!(vk_of("F12"), Some(0x7B));
        assert_eq!(vk_of("A"), Some(0x41));
        assert_eq!(vk_of("INVALID_KEY"), None);
    }
}
