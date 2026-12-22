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
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use vibemote_core::presets::MacroStep;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEINPUT, VIRTUAL_KEY,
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

/// 有状态的 USBPcap 按键包解析器：
/// - 校验 USB IN 方向、HCI ACL PB=0x02 首包与长度、L2CAP 长度与 ATT CID/opcode；
/// - 锁定发出有效按键的 BLE ACL 连接句柄，防止多 BLE 设备共存时误触发，同时在遥控器休眠重连后自动刷新锁定。
pub struct KeyPacketParser {
    att_hid_handle: u16,
    locked_acl_handle: Option<u16>,
}

impl KeyPacketParser {
    pub fn new(att_hid_handle: u16) -> Self {
        Self {
            att_hid_handle: if att_hid_handle == 0 {
                ATT_HID_REPORT_HANDLE
            } else {
                att_hid_handle
            },
            locked_acl_handle: None,
        }
    }

    pub fn reset(&mut self) {
        self.locked_acl_handle = None;
    }

    #[cfg(test)]
    pub fn locked_acl_handle(&self) -> Option<u16> {
        self.locked_acl_handle
    }

    /// 从一帧 USBPcap 数据包中提取当前按住的按键 ID 集合。
    /// 返回 `Some(keys)` 表示这是一帧遥控器按键报告；返回 `None` 表示无关包（如语音/电量/下发包/其他设备）。
    pub fn parse(&mut self, pkt: &[u8]) -> Option<Vec<&'static str>> {
        if pkt.len() < 27 {
            return None;
        }
        let hdr_len = u16::from_le_bytes([pkt[0], pkt[1]]) as usize;
        let dlen = u32::from_le_bytes([pkt[23], pkt[24], pkt[25], pkt[26]]) as usize;
        if hdr_len < 27 || hdr_len + dlen > pkt.len() {
            return None;
        }
        // 仅接受 Device -> Host (IN) 方向包，过滤 Host -> Device 下发包
        let is_in = (pkt[16] & 0x01) != 0 || (pkt[21] & 0x80) != 0;
        if !is_in {
            return None;
        }

        let payload = &pkt[hdr_len..hdr_len + dlen];
        // HCI ACL (4B) + L2CAP header (4B, CID=0x0004 ATT) + ATT opcode 0x1B (Handle Value Notification) + handle (2B)
        if payload.len() < 11 {
            return None;
        }
        // ACL PB flag 必须为 0x02（首包/完整包），排除 continuation 分片 (0x01)
        let pb_flag = (payload[1] >> 4) & 0x03;
        if pb_flag != 0x02 {
            return None;
        }
        let acl_len = u16::from_le_bytes([payload[2], payload[3]]) as usize;
        if 4 + acl_len != payload.len() {
            return None;
        }
        let l2cap_len = u16::from_le_bytes([payload[4], payload[5]]) as usize;
        if l2cap_len < 3 || 8 + l2cap_len > payload.len() {
            return None;
        }
        let cid = u16::from_le_bytes([payload[6], payload[7]]);
        if cid != 0x0004 || payload[8] != 0x1B {
            return None;
        }

        let acl_handle = u16::from_le_bytes([payload[0], payload[1]]) & 0x0FFF;
        let att_handle = u16::from_le_bytes([payload[9], payload[10]]);
        let val = &payload[11..8 + l2cap_len];

        if att_handle == self.att_hid_handle && val.len() == 8 {
            let mut has_nonzero = false;
            let mut keys = Vec::new();
            for &b in val {
                if b == 0 {
                    continue;
                }
                has_nonzero = true;
                if b == 0x09 {
                    // 0x09 是语音键在 HID 层的伴随码，合法但忽略为普通按键
                    continue;
                }
                if let Some(k) = index_to_key(b) {
                    if !keys.contains(&k) {
                        keys.push(k);
                    }
                } else {
                    // 含非法非零字节，非 Chromecast 遥控器报告
                    return None;
                }
            }
            if !has_nonzero {
                // 全 0 释放包：仅当已锁定且 ACL handle 匹配时接受
                return if self.locked_acl_handle == Some(acl_handle) {
                    Some(Vec::new())
                } else {
                    None
                };
            }
            // 命中有效非零按键码：刷新锁定 ACL handle（休眠重连后分配新 handle 也能自动恢复）
            self.locked_acl_handle = Some(acl_handle);
            return Some(keys);
        }

        if val.len() == 3 && val[0] == 0x02 {
            if let Some(locked) = self.locked_acl_handle {
                if acl_handle != locked {
                    return None;
                }
            }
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
}

/// 兼容旧无状态入口：使用默认 `ATT_HID_REPORT_HANDLE` 解析单帧按键包。
#[allow(dead_code)]
pub fn parse_usbpcap_key_packet(pkt: &[u8]) -> Option<Vec<&'static str>> {
    let mut parser = KeyPacketParser::new(ATT_HID_REPORT_HANDLE);
    parser.parse(pkt)
}

pub fn spawn_keys<F>(att_hid_handle: u16, on_event: F) -> Arc<KeysHandle>
where
    F: Fn(KeyEvent) + Send + Sync + 'static,
{
    let stop = Arc::new(AtomicBool::new(false));
    let child = Arc::new(Mutex::new(None));
    let stop2 = Arc::clone(&stop);
    let child2 = Arc::clone(&child);
    let cb: Arc<dyn Fn(KeyEvent) + Send + Sync> = Arc::new(on_event);
    let _ = thread::Builder::new()
        .name("remote-keys".into())
        .spawn(move || run_loop(att_hid_handle, cb, stop2, child2));
    Arc::new(KeysHandle { stop, child })
}

fn run_loop(
    att_hid_handle: u16,
    on_event: Arc<dyn Fn(KeyEvent) + Send + Sync>,
    stop: Arc<AtomicBool>,
    child_slot: Arc<Mutex<Option<Child>>>,
) {
    let Some(exe) = find_usbpcap_exe() else {
        on_event(KeyEvent::Unavailable(
            "未安装 USBPcap（仅语音可用，普通按键未接管）".into(),
        ));
        return;
    };

    let mut parser = KeyPacketParser::new(att_hid_handle);
    let mut last_err = String::new();
    while !stop.load(Ordering::Relaxed) {
        parser.reset();
        let target = match discover_bt_target(&exe) {
            Ok(t) => t,
            Err(e) => {
                if e != last_err {
                    on_event(KeyEvent::Unavailable(e.clone()));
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
                    on_event(KeyEvent::Unavailable(msg.clone()));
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
                on_event(KeyEvent::Unavailable(msg.clone()));
                last_err = msg;
            }
            sleep_interruptible(&stop, 3000);
            continue;
        }

        last_err.clear();
        on_event(KeyEvent::Ready(format!("{iface} · {label}")));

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
            if let Some(now_keys) = parser.parse(&pkt) {
                let next: HashSet<&'static str> = now_keys.into_iter().collect();
                for &k in &next {
                    if !held.contains(k) {
                        on_event(KeyEvent::Down(k));
                    }
                }
                for &k in &held {
                    if !next.contains(k) {
                        on_event(KeyEvent::Up(k));
                    }
                }
                held = next;
            }
        }

        // 释放残留按住状态
        for k in held.drain() {
            on_event(KeyEvent::Up(k));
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
        // OEM 键位：` ; ' \
        "BACKTICK" | "GRAVE" | "`" => Some(0xC0),
        "SEMICOLON" | ";" => Some(0xBA),
        "QUOTE" | "'" => Some(0xDE),
        "BACKSLASH" | "\\" => Some(0xDC),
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

fn clamp_mouse_step(dx: i32, dy: i32) -> (i32, i32) {
    (dx.clamp(-127, 127), dy.clamp(-127, 127))
}

fn mouse_move_input(dx: i32, dy: i32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: 0,
                dwFlags: MOUSEEVENTF_MOVE,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn mouse_button_input(button: &str, down: bool) -> Option<INPUT> {
    let flags = match (button.trim().to_ascii_lowercase().as_str(), down) {
        ("left", true) => MOUSEEVENTF_LEFTDOWN,
        ("left", false) => MOUSEEVENTF_LEFTUP,
        ("right", true) => MOUSEEVENTF_RIGHTDOWN,
        ("right", false) => MOUSEEVENTF_RIGHTUP,
        ("middle", true) => MOUSEEVENTF_MIDDLEDOWN,
        ("middle", false) => MOUSEEVENTF_MIDDLEUP,
        _ => return None,
    };
    Some(INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    })
}

/// 发送相对鼠标位移（`SendInput` + `MOUSEEVENTF_MOVE`），单次步幅限制在 ±127 px 内。
pub fn trigger_mouse_move(dx: i32, dy: i32) -> bool {
    let (dx, dy) = clamp_mouse_step(dx, dy);
    if dx == 0 && dy == 0 {
        return true;
    }
    let items = [mouse_move_input(dx, dy)];
    unsafe { SendInput(&items, std::mem::size_of::<INPUT>() as i32) == 1 }
}

/// 鼠标按键按下 / 释放（支持 left / right / middle，用于拖拽与按住）。
pub fn trigger_mouse_button(button: &str, down: bool) -> bool {
    let Some(ev) = mouse_button_input(button, down) else {
        return false;
    };
    let items = [ev];
    unsafe { SendInput(&items, std::mem::size_of::<INPUT>() as i32) == 1 }
}

/// 鼠标单击 / 双击（按下 + 释放；double 时两轮间隔 40ms）。
pub fn trigger_mouse_click(button: &str, double: bool) -> bool {
    let (Some(down), Some(up)) = (
        mouse_button_input(button, true),
        mouse_button_input(button, false),
    ) else {
        return false;
    };
    let steps = if double { 2 } else { 1 };
    let mut ok = true;
    for i in 0..steps {
        let items = [down, up];
        let sent = unsafe { SendInput(&items, std::mem::size_of::<INPUT>() as i32) };
        ok = ok && sent == items.len() as u32;
        if i + 1 < steps {
            std::thread::sleep(Duration::from_millis(40));
        }
    }
    ok
}

/// 按滚轮格数发送鼠标滚轮事件（正数向上、负数向下）。
pub fn trigger_scroll_delta(delta: i32) -> bool {
    let d = delta.clamp(-20, 20);
    if d == 0 {
        return true;
    }
    let items = [wheel_ev(d * WHEEL_DELTA)];
    unsafe { SendInput(&items, std::mem::size_of::<INPUT>() as i32) == 1 }
}

/// 非阻塞宏执行器：
/// - 单步 `Key` / `Scroll` / `Text` 直接走同步路径（`Text` 交给 `TyperWorker` 串行队列）；
/// - 多步或含 `Delay`/`Text` 的宏交给轻量后台线程串行执行，不阻塞主事件循环。
pub fn execute_macro_steps(steps: Vec<MacroStep>, typer: &crate::input::TyperWorker) {
    let Some(first) = steps.first() else {
        return;
    };
    if steps.len() == 1 {
        match first {
            MacroStep::Key { spec } => {
                let _ = trigger_action(spec);
            }
            MacroStep::Scroll { delta } => {
                let _ = trigger_scroll_delta(*delta);
            }
            MacroStep::Text { value } => typer.type_text_async(value.clone()),
            MacroStep::Delay { ms } => {
                std::thread::sleep(Duration::from_millis(*ms as u64));
            }
        }
        return;
    }
    let _ = std::thread::Builder::new()
        .name("vibemote-macro".into())
        .spawn(move || {
            for step in steps {
                match step {
                    MacroStep::Key { spec } => {
                        if !trigger_action(&spec) {
                            crate::logging::info(&format!("宏：快捷键发送失败 → {spec}"));
                        }
                    }
                    MacroStep::Text { value } => {
                        if !crate::input::type_text(&value) {
                            crate::logging::info("宏：文本输入 SendInput 未全部成功");
                        }
                    }
                    MacroStep::Scroll { delta } => {
                        let _ = trigger_scroll_delta(delta);
                    }
                    MacroStep::Delay { ms } => {
                        std::thread::sleep(Duration::from_millis(ms as u64));
                    }
                }
                // 与系统按键队列留一点间隔，避免连续宏被吞键
                std::thread::sleep(Duration::from_millis(12));
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_usbpcap_att_pkt(
        is_in: bool,
        acl_handle: u16,
        pb_flag: u8,
        att_handle: u16,
        val: &[u8],
    ) -> Vec<u8> {
        let l2cap_len = (3 + val.len()) as u16;
        let acl_len = (4 + l2cap_len) as u16;
        let dlen = 4 + acl_len as usize;
        let mut pkt = vec![0u8; 27 + dlen];
        pkt[0..2].copy_from_slice(&27u16.to_le_bytes());
        if is_in {
            pkt[16] = 0x01; // PDO -> FDO (IN)
            pkt[21] = 0x82; // Bulk IN endpoint
        } else {
            pkt[16] = 0x00; // FDO -> PDO (OUT)
            pkt[21] = 0x02; // Bulk OUT endpoint
        }
        pkt[23..27].copy_from_slice(&(dlen as u32).to_le_bytes());

        let acl_hdr = (acl_handle & 0x0FFF) | (((pb_flag as u16) & 0x03) << 12);
        let p = &mut pkt[27..];
        p[0..2].copy_from_slice(&acl_hdr.to_le_bytes());
        p[2..4].copy_from_slice(&acl_len.to_le_bytes());
        p[4..6].copy_from_slice(&l2cap_len.to_le_bytes());
        p[6..8].copy_from_slice(&0x0004u16.to_le_bytes());
        p[8] = 0x1B;
        p[9..11].copy_from_slice(&att_handle.to_le_bytes());
        p[11..11 + val.len()].copy_from_slice(val);
        pkt
    }

    #[test]
    fn parses_real_chromecast_usbpcap_packets() {
        let mut parser = KeyPacketParser::new(0x0029);

        // 未锁定前收到全 0 释放包忽略
        let rel0 = build_usbpcap_att_pkt(true, 0x0010, 0x02, 0x0029, &[0; 8]);
        assert_eq!(parser.parse(&rel0), None);

        // 正常 Up 键按下：锁定 ACL handle 0x0010
        let up_pkt = build_usbpcap_att_pkt(
            true,
            0x0010,
            0x02,
            0x0029,
            &[0x03, 0, 0, 0, 0, 0, 0, 0],
        );
        assert_eq!(parser.parse(&up_pkt), Some(vec!["up"]));
        assert_eq!(parser.locked_acl_handle(), Some(0x0010));

        // 已锁定后同 handle 释放包正常识别
        assert_eq!(parser.parse(&rel0), Some(vec![]));

        // Host -> Device 下发包必须过滤
        let out_pkt = build_usbpcap_att_pkt(
            false,
            0x0010,
            0x02,
            0x0029,
            &[0x03, 0, 0, 0, 0, 0, 0, 0],
        );
        assert_eq!(parser.parse(&out_pkt), None);

        // Continuation 分片包 (PB=0x01) 必须过滤
        let cont_pkt = build_usbpcap_att_pkt(
            true,
            0x0010,
            0x01,
            0x0029,
            &[0x03, 0, 0, 0, 0, 0, 0, 0],
        );
        assert_eq!(parser.parse(&cont_pkt), None);

        // 错误 ACL 长度包必须过滤
        let mut bad_len = up_pkt.clone();
        bad_len[27 + 2] = 0xFF;
        assert_eq!(parser.parse(&bad_len), None);

        // ATVV 状态包 handle=0x003f 应忽略
        let atvv_pkt = build_usbpcap_att_pkt(true, 0x0010, 0x02, 0x003F, &[0x04]);
        assert_eq!(parser.parse(&atvv_pkt), None);

        // 其他 BLE 设备的 3 字节 Consumer Control 媒体键应被锁定 handle 隔离
        let other_cc = build_usbpcap_att_pkt(true, 0x0022, 0x02, 0x0015, &[0x02, 0xE9, 0x00]);
        assert_eq!(parser.parse(&other_cc), None);
        // 同一锁定 handle 的 3 字节 Consumer Control 正常通过
        let same_cc = build_usbpcap_att_pkt(true, 0x0010, 0x02, 0x0015, &[0x02, 0xE9, 0x00]);
        assert_eq!(parser.parse(&same_cc), Some(vec!["volup"]));

        // 遥控器休眠重连分配新 ACL handle 0x0033：命中有效非零按键后自动刷新锁定
        let reconn_pkt = build_usbpcap_att_pkt(
            true,
            0x0033,
            0x02,
            0x0029,
            &[0x07, 0, 0, 0, 0, 0, 0, 0],
        );
        assert_eq!(parser.parse(&reconn_pkt), Some(vec!["ok"]));
        assert_eq!(parser.locked_acl_handle(), Some(0x0033));

        // 兼容无状态入口
        assert_eq!(parse_usbpcap_key_packet(&up_pkt), Some(vec!["up"]));
    }

    #[test]
    fn maps_vks_correctly() {
        assert_eq!(vk_of("ctrl"), Some(0x11));
        assert_eq!(vk_of("VOLUME_UP"), Some(0xAF));
        assert_eq!(vk_of("F12"), Some(0x7B));
        assert_eq!(vk_of("A"), Some(0x41));
        assert_eq!(vk_of("INVALID_KEY"), None);
        // OEM 键位补全
        assert_eq!(vk_of("`"), Some(0xC0));
        assert_eq!(vk_of(";"), Some(0xBA));
        assert_eq!(vk_of("'"), Some(0xDE));
        assert_eq!(vk_of("\\"), Some(0xDC));
        assert_eq!(vk_of("CTRL+`"), None);
        assert!(trigger_scroll_delta(0));
    }

    #[test]
    fn mouse_button_names_and_steps_are_safe() {
        assert!(mouse_button_input("LEFT", true).is_some());
        assert!(mouse_button_input("right", false).is_some());
        assert!(mouse_button_input("middle", true).is_some());
        assert!(mouse_button_input("", true).is_none());
        assert!(mouse_button_input("back", false).is_none());
        assert_eq!(clamp_mouse_step(500, -500), (127, -127));
        assert_eq!(clamp_mouse_step(-3, 4), (-3, 4));
        assert!(trigger_mouse_move(0, 0));
        assert!(trigger_mouse_button("nope", true) == false);
        assert!(trigger_mouse_click("nope", true) == false);
    }
}
