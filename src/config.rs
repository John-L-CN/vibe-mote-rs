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
    /// 通过 USBPcap 接管遥控器普通按键
    #[serde(default = "default_true")]
    pub keys_enabled: bool,
    /// 按键 ID -> 快捷键动作（如 "CTRL+C" / "VOLUME_UP" / "SCROLL_DOWN" / ""）
    #[serde(default = "crate::keys::default_key_map")]
    pub key_map: BTreeMap<String, String>,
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
            keys_enabled: true,
            key_map: crate::keys::default_key_map(),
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
