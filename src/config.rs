//! 配置：程序目录 `config.json`（可用环境变量 `VIBEMOTE_CONFIG` 覆盖路径）。
//! 兼容旧 Python 版的 `remote_addr` 与 `audio.gain/agc` 字段。

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

fn default_true() -> bool {
    true
}

fn default_att_hid_handle() -> u16 {
    0x0029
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

impl Config {
    pub fn load() -> Self {
        let path = config_path();
        let mut cfg = Config::default();
        let Ok(raw) = fs::read_to_string(&path) else {
            return cfg;
        };
        let Ok(v) = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')) else {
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
