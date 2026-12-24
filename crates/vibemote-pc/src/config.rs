//! 配置：程序目录 `config.json`（可用环境变量 `VIBEMOTE_CONFIG` 覆盖路径）。
//! 兼容旧 Python 版的 `remote_addr` 与 `audio.gain/agc` 字段。
//! 新增手机遥控服务端配置（`mobile_*` / `auto_follow_preset` / `active_preset`），
//! 全部带默认值，向后兼容旧 `config.json`。

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use vibemote_core::presets::{builtin_presets, merge_presets, AgentPreset};

fn default_true() -> bool {
    true
}

fn default_att_hid_handle() -> u16 {
    0x0029
}

fn default_mobile_port() -> u16 {
    18788
}

fn default_active_preset() -> String {
    "cursor".into()
}

/// 生成 6 位数字配对码（不依赖平台随机数；uuid v4 足够用于局域网配对）。
pub fn generate_pin() -> String {
    let n = uuid::Uuid::new_v4().as_u128() % 1_000_000;
    format!("{n:06}")
}

fn is_six_digit_pin(s: &str) -> bool {
    s.len() == 6 && s.bytes().all(|b| b.is_ascii_digit())
}

/// 解析 ATT HID Handle：兼容 `"0x0029"` / `"0X0029"` / `"0029"` / `"29"` 等
/// 字符串（统一按 16 进制解析，trim 后空串回退默认值）。
pub fn parse_att_hid_handle(s: &str) -> Result<u16, String> {
    let t = s.trim();
    if t.is_empty() {
        return Ok(default_att_hid_handle());
    }
    let hex = t
        .strip_prefix("0x")
        .or_else(|| t.strip_prefix("0X"))
        .unwrap_or(t);
    if hex.is_empty() {
        return Err(format!("无效的 att_hid_handle '{s}'"));
    }
    let v = u32::from_str_radix(hex, 16)
        .map_err(|e| format!("无效的 att_hid_handle '{s}': {e}"))?;
    u16::try_from(v).map_err(|_| format!("att_hid_handle '{s}' 超出 u16 范围"))
}

fn deserialize_att_hid_handle<'de, D>(deserializer: D) -> Result<u16, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let v = Value::deserialize(deserializer)?;
    match v {
        Value::Null => Ok(default_att_hid_handle()),
        Value::Number(n) => {
            let i = n
                .as_u64()
                .ok_or_else(|| serde::de::Error::custom("att_hid_handle 必须是非负整数"))?;
            u16::try_from(i)
                .map_err(|_| serde::de::Error::custom(format!("att_hid_handle {i} 超出 u16 范围")))
        }
        Value::String(s) => parse_att_hid_handle(&s).map_err(serde::de::Error::custom),
        _ => Err(serde::de::Error::custom(
            "att_hid_handle 必须是整数或十六进制字符串",
        )),
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    pub remote_addr: String,
    /// 边识别边把中间结果打进输入框（松手后替换成最终版）
    pub streaming: bool,
    /// 松手后的二次纠错（豆包「智能文字整理 / 智能纠错」）
    pub organize: bool,
    pub space_cn_en_nb: bool,
    pub space_newline: bool,
    pub app_name: String,
    pub gain: f32,
    pub agc: bool,
    /// 显示悬浮麦克风标志
    pub overlay: bool,
    /// 将最近 20 条识别结果作为 `extra.context.chat` 上下文传给豆包 ASR
    #[serde(default = "default_true")]
    pub context_history: bool,
    /// 启用内置高频开发/AI 热词表（与云端 `settings/v3` 的 `brand_words` 叠加）
    #[serde(default = "default_true")]
    pub builtin_hotwords: bool,
    /// 用户自定义热词（注入 `extra.context.hotwords` 与 `extra.asr_params.brand_words`）
    #[serde(default)]
    pub hotwords: Vec<String>,
    /// 通过 USBPcap 接管遥控器普通按键
    #[serde(default = "default_true")]
    pub keys_enabled: bool,
    /// 按键 ID -> 快捷键动作（如 "CTRL+C" / "VOLUME_UP" / "SCROLL_DOWN" / ""）
    #[serde(default = "crate::keys::default_key_map")]
    pub key_map: BTreeMap<String, String>,
    /// ATT HID Handle（遥控器特征值句柄），如 0x0029
    #[serde(
        default = "default_att_hid_handle",
        deserialize_with = "deserialize_att_hid_handle"
    )]
    pub att_hid_handle: u16,
    /// 启用手机遥控 WebSocket 服务端（0.0.0.0:mobile_port）
    #[serde(default = "default_true")]
    pub mobile_enabled: bool,
    /// 手机 WebSocket 端口（默认 18788，被占用时自动顺延）
    #[serde(default = "default_mobile_port")]
    pub mobile_port: u16,
    /// 6 位数字配对码（空时自动生成并保存）
    #[serde(default)]
    pub mobile_pin: String,
    /// 已配对设备持久 Token 列表（上限 16 个）
    #[serde(default)]
    pub mobile_tokens: Vec<String>,
    /// 启用蓝牙 SPP 服务端（与 WiFi / USB 共用鉴权、Token 与 Welcome 快照）
    #[serde(default = "default_true")]
    pub bt_server_enabled: bool,
    /// 前景窗口自动跟随推荐模板
    #[serde(default = "default_true")]
    pub auto_follow_preset: bool,
    /// 当前激活的 Agent 预设 id
    #[serde(default = "default_active_preset")]
    pub active_preset: String,
    /// 可选：任意 JSON 状态文件或追加式 JSONL 日志路径（空 = 自动探测已知默认路径）
    #[serde(default)]
    pub agent_status_file: String,
    /// 手机已连接时是否监听 Agent 状态文件
    #[serde(default = "default_true")]
    pub agent_status_watch: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            remote_addr: String::new(),
            streaming: true,
            organize: true,
            space_cn_en_nb: false,
            space_newline: false,
            app_name: "com.android.chrome".into(),
            gain: 4.0,
            agc: true,
            overlay: true,
            context_history: true,
            builtin_hotwords: true,
            hotwords: Vec::new(),
            keys_enabled: true,
            key_map: crate::keys::default_key_map(),
            att_hid_handle: default_att_hid_handle(),
            mobile_enabled: true,
            mobile_port: default_mobile_port(),
            mobile_pin: String::new(),
            mobile_tokens: Vec::new(),
            bt_server_enabled: true,
            auto_follow_preset: true,
            active_preset: default_active_preset(),
            agent_status_file: String::new(),
            agent_status_watch: true,
        }
    }
}

pub fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn config_path() -> PathBuf {
    if let Ok(p) = std::env::var("VIBEMOTE_CONFIG") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    exe_dir().join("config.json")
}

pub fn creds_path() -> PathBuf {
    if let Ok(p) = std::env::var("VIBEMOTE_DOUBAO_CREDS") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    exe_dir().join("doubao_creds.json")
}

pub fn log_path() -> PathBuf {
    exe_dir().join("client.log")
}

/// 外置预设文件路径：程序目录 `presets.json`（可用 `VIBEMOTE_PRESETS` 覆盖）。
pub fn presets_path() -> PathBuf {
    if let Ok(p) = std::env::var("VIBEMOTE_PRESETS") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    exe_dir().join("presets.json")
}

/// 加载预设：读取外置 `presets.json` 与内置 12 套模板合并；文件不存在时返回内置预设。
pub fn load_presets() -> Result<Vec<AgentPreset>, String> {
    match fs::read_to_string(presets_path()) {
        Ok(raw) => merge_presets(&raw),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(builtin_presets()),
        Err(e) => Err(format!("读取 presets.json 失败：{e}")),
    }
}

/// 原子保存预设到程序目录 `presets.json`。
pub fn save_presets(presets: &[AgentPreset]) -> Result<(), String> {
    let path = presets_path();
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let body = serde_json::to_string_pretty(presets).map_err(|e| e.to_string())?;
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    fs::write(&tmp, body + "\n").map_err(|e| e.to_string())?;
    if let Err(e) = fs::rename(&tmp, &path) {
        let _ = fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    Ok(())
}

impl Config {
    pub fn load() -> Self {
        let path = config_path();
        let mut cfg = Config::default();
        let raw = match fs::read_to_string(&path) {
            Ok(r) => r,
            Err(_) => {
                // 首次运行：生成 6 位配对码并落盘
                cfg.mobile_pin = generate_pin();
                let _ = cfg.save();
                return cfg;
            }
        };
        let Ok(v) = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')) else {
            cfg.mobile_pin = generate_pin();
            let _ = cfg.save();
            return cfg;
        };
        if let Some(s) = v.get("remote_addr").and_then(|x| x.as_str()) {
            cfg.remote_addr = s.trim().to_string();
        }
        let b = |key: &str, cur: bool| -> bool {
            v.get(key).and_then(|x| x.as_bool()).unwrap_or(cur)
        };
        cfg.streaming = b("streaming", cfg.streaming);
        cfg.organize = b("organize", cfg.organize);
        cfg.space_cn_en_nb = b("space_cn_en_nb", cfg.space_cn_en_nb);
        cfg.space_newline = b("space_newline", cfg.space_newline);
        cfg.overlay = b("overlay", cfg.overlay);
        cfg.context_history = b("context_history", cfg.context_history);
        cfg.builtin_hotwords = b("builtin_hotwords", cfg.builtin_hotwords);
        if let Some(arr) = v.get("hotwords").and_then(|x| x.as_array()) {
            cfg.hotwords = arr
                .iter()
                .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect();
        }
        cfg.agc = b("agc", cfg.agc);
        cfg.keys_enabled = b("keys_enabled", cfg.keys_enabled);
        if let Some(km) = v.get("key_map").and_then(|x| x.as_object()) {
            for (k, val) in km {
                if let Some(s) = val.as_str() {
                    cfg.key_map.insert(k.trim().to_string(), s.trim().to_string());
                }
            }
        }
        if let Some(s) = v.get("app_name").and_then(|x| x.as_str()) {
            if !s.trim().is_empty() {
                cfg.app_name = s.trim().to_string();
            }
        }
        if let Some(g) = v.get("gain").and_then(|x| x.as_f64()) {
            cfg.gain = (g as f32).clamp(0.5, 12.0);
        }
        // 兼容旧 Python 版 config.json 的嵌套字段
        if let Some(a) = v.get("audio") {
            if let Some(g) = a.get("gain").and_then(|x| x.as_f64()) {
                cfg.gain = (g as f32).clamp(0.5, 12.0);
            }
            if let Some(x) = a.get("agc").and_then(|x| x.as_bool()) {
                cfg.agc = x;
            }
        }
        if let Some(n) = v.get("att_hid_handle") {
            match n {
                Value::Number(num) => {
                    if let Some(i) = num.as_u64() {
                        if let Ok(h) = u16::try_from(i) {
                            if h != 0 {
                                cfg.att_hid_handle = h;
                            }
                        }
                    }
                }
                Value::String(s) => {
                    if let Ok(h) = parse_att_hid_handle(s) {
                        if h != 0 {
                            cfg.att_hid_handle = h;
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(d) = v.get("doubao") {
            if let Some(x) = d.get("organize").and_then(|x| x.as_bool()) {
                cfg.organize = x;
            }
            if let Some(x) = d.get("space_cn_en_nb").and_then(|x| x.as_bool()) {
                cfg.space_cn_en_nb = x;
            }
            if let Some(x) = d.get("space_newline").and_then(|x| x.as_bool()) {
                cfg.space_newline = x;
            }
        }
        // ---- 手机遥控服务端配置（全部可选，旧 config.json 向后兼容）----
        cfg.mobile_enabled = b("mobile_enabled", cfg.mobile_enabled);
        cfg.bt_server_enabled = b("bt_server_enabled", cfg.bt_server_enabled);
        cfg.auto_follow_preset = b("auto_follow_preset", cfg.auto_follow_preset);
        if let Some(p) = v.get("mobile_port").and_then(|x| x.as_u64()) {
            if (1024..=65535).contains(&p) {
                cfg.mobile_port = p as u16;
            }
        }
        if let Some(s) = v.get("mobile_pin").and_then(|x| x.as_str()) {
            let t = s.trim();
            if !t.is_empty() {
                cfg.mobile_pin = t.to_string();
            }
        }
        if let Some(arr) = v.get("mobile_tokens").and_then(|x| x.as_array()) {
            for t in arr {
                if let Some(s) = t.as_str() {
                    let s = s.trim();
                    if !s.is_empty() {
                        cfg.mobile_tokens.push(s.to_string());
                    }
                }
            }
        }
        if let Some(s) = v.get("active_preset").and_then(|x| x.as_str()) {
            let t = s.trim();
            if !t.is_empty() {
                cfg.active_preset = t.to_string();
            }
        }
        if cfg.mobile_pin.is_empty() {
            // 空配对码：自动生成 6 位数字并写回磁盘
            cfg.mobile_pin = generate_pin();
            let _ = cfg.save();
        }
        cfg
    }

    /// 统一配置清洗与校验：供控制台 API 与主线程复用。
    pub fn sanitize(&mut self) -> Result<(), String> {
        self.remote_addr = self.remote_addr.trim().to_string();
        if !self.remote_addr.is_empty() && crate::remote::parse_addr(&self.remote_addr).is_none() {
            return Err("遥控器蓝牙地址格式无效（应形如 AA:BB:CC:DD:EE:FF）".into());
        }
        self.app_name = self.app_name.trim().to_string();
        if self.app_name.is_empty() {
            self.app_name = "com.android.chrome".into();
        }
        if !self.gain.is_finite() {
            self.gain = 4.0;
        }
        self.gain = self.gain.clamp(0.5, 12.0);
        if self.att_hid_handle == 0 {
            self.att_hid_handle = default_att_hid_handle();
        }
        let mut seen_hw = std::collections::HashSet::new();
        self.hotwords = self
            .hotwords
            .iter()
            .flat_map(|s| s.split(&[',', '，', '\n', '\r', ';', '；'][..]))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && seen_hw.insert(s.to_ascii_lowercase()))
            .take(200)
            .collect();
        self.key_map = self
            .key_map
            .iter()
            .filter_map(|(k, v)| {
                let kt = k.trim();
                if kt.is_empty() {
                    None
                } else {
                    Some((kt.to_string(), v.trim().to_string()))
                }
            })
            .collect();
        // ---- 手机遥控服务端字段 ----
        if !(1024..=65535).contains(&self.mobile_port) {
            self.mobile_port = default_mobile_port();
        }
        self.mobile_pin = self.mobile_pin.trim().to_string();
        if self.mobile_pin.is_empty() {
            self.mobile_pin = generate_pin();
        } else if !is_six_digit_pin(&self.mobile_pin) {
            return Err("配对码 mobile_pin 必须为 6 位数字".into());
        }
        let mut seen_tok = std::collections::HashSet::new();
        self.mobile_tokens = self
            .mobile_tokens
            .iter()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty() && seen_tok.insert(t.clone()))
            .take(16)
            .collect();
        self.active_preset = self.active_preset.trim().to_string();
        if self.active_preset.is_empty() {
            self.active_preset = default_active_preset();
        }
        self.agent_status_file = self.agent_status_file.trim().to_string();
        if self.agent_status_file.chars().count() > 1024 {
            return Err("agent_status_file 路径过长".into());
        }
        Ok(())
    }

    pub fn save(&self) -> Result<(), String> {
        let path = config_path();
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let body = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
        fs::write(&tmp, body + "\n").map_err(|e| e.to_string())?;
        if let Err(e) = fs::rename(&tmp, &path) {
            let _ = fs::remove_file(&tmp);
            return Err(e.to_string());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deserializes_att_hid_handle_variants() {
        let base = r#"{
            "remote_addr": "",
            "streaming": true,
            "organize": true,
            "space_cn_en_nb": false,
            "space_newline": false,
            "app_name": "com.android.chrome",
            "gain": 4.0,
            "agc": true,
            "overlay": true
        }"#;
        let c_default: Config = serde_json::from_str(base).unwrap();
        assert_eq!(c_default.att_hid_handle, 0x0029);

        let j_num = base.replace("\"overlay\": true", "\"overlay\": true, \"att_hid_handle\": 41");
        let c_num: Config = serde_json::from_str(&j_num).unwrap();
        assert_eq!(c_num.att_hid_handle, 0x0029);

        let j_hex = base.replace(
            "\"overlay\": true",
            "\"overlay\": true, \"att_hid_handle\": \"0x003A\"",
        );
        let c_hex: Config = serde_json::from_str(&j_hex).unwrap();
        assert_eq!(c_hex.att_hid_handle, 0x003A);

        let j_plain = base.replace(
            "\"overlay\": true",
            "\"overlay\": true, \"att_hid_handle\": \"002b\"",
        );
        let c_plain: Config = serde_json::from_str(&j_plain).unwrap();
        assert_eq!(c_plain.att_hid_handle, 0x002B);
    }

    #[test]
    fn mobile_fields_have_backward_compatible_defaults() {
        // 旧 config.json（无 mobile_* 字段）仍可反序列化为 Config
        let old = r#"{
            "remote_addr": "",
            "streaming": true,
            "organize": true,
            "space_cn_en_nb": false,
            "space_newline": false,
            "app_name": "com.android.chrome",
            "gain": 4.0,
            "agc": true,
            "overlay": true
        }"#;
        let c: Config = serde_json::from_str(old).unwrap();
        assert!(c.mobile_enabled);
        assert!(c.bt_server_enabled);
        assert_eq!(c.mobile_port, 18788);
        assert_eq!(c.mobile_pin, "");
        assert!(c.mobile_tokens.is_empty());
        assert!(c.auto_follow_preset);
        assert_eq!(c.active_preset, "cursor");

        let mut c2 = Config::default();
        c2.mobile_pin = "  ".into();
        c2.mobile_port = 0;
        c2.mobile_tokens = vec![
            " a ".into(),
            "a".into(),
            "".into(),
            "b".into(),
        ];
        c2.sanitize().unwrap();
        assert_eq!(c2.mobile_port, 18788);
        assert_eq!(c2.mobile_pin.len(), 6);
        assert!(c2.mobile_pin.bytes().all(|b| b.is_ascii_digit()));
        assert_eq!(c2.mobile_tokens, vec!["a".to_string(), "b".to_string()]);

        c2.mobile_pin = "12ab56".into();
        assert!(c2.sanitize().is_err());
        c2.mobile_pin = "123456".into();
        c2.mobile_tokens = (0..30).map(|i| format!("tok{i}")).collect();
        assert!(c2.sanitize().is_ok());
        assert_eq!(c2.mobile_tokens.len(), 16);
        assert_eq!(c2.mobile_tokens[0], "tok0");
        assert_eq!(c2.mobile_tokens[15], "tok15");
        c2.active_preset = "  ".into();
        assert!(c2.sanitize().is_ok());
        assert_eq!(c2.active_preset, "cursor");
    }

    #[test]
    fn pin_is_six_digits() {
        for _ in 0..50 {
            let p = generate_pin();
            assert_eq!(p.len(), 6);
            assert!(p.bytes().all(|b| b.is_ascii_digit()));
        }
    }

    #[test]
    fn sanitize_validates_and_normalizes_fields() {
        let mut cfg = Config {
            remote_addr: "  47:54:51:4C:AE:A3  ".into(),
            app_name: "   ".into(),
            gain: f32::NAN,
            att_hid_handle: 0,
            ..Config::default()
        };
        cfg.key_map.clear();
        cfg.key_map.insert(" up ".into(), " SCROLL_UP ".into());
        assert!(cfg.sanitize().is_ok());
        assert_eq!(cfg.remote_addr, "47:54:51:4C:AE:A3");
        assert_eq!(cfg.app_name, "com.android.chrome");
        assert_eq!(cfg.gain, 4.0);
        assert_eq!(cfg.att_hid_handle, 0x0029);
        assert_eq!(cfg.key_map.get("up").map(String::as_str), Some("SCROLL_UP"));

        cfg.gain = 99.0;
        assert!(cfg.sanitize().is_ok());
        assert_eq!(cfg.gain, 12.0);

        cfg.gain = 0.1;
        assert!(cfg.sanitize().is_ok());
        assert_eq!(cfg.gain, 0.5);

        cfg.remote_addr = "not-a-mac".into();
        assert!(cfg.sanitize().is_err());

        cfg.remote_addr = "   ".into();
        assert!(cfg.sanitize().is_ok());
        assert_eq!(cfg.remote_addr, "");
    }
}
