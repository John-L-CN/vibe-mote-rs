//! 豆包输入法 ASR 直连 + 二次纠错（二次整理）。
//!
//! 协议来自 `John-L-CN/doubaoime-asr-reverse` 对豆包输入法 1.5.10 APK 的逆向：
//!
//! 1. 匿名设备注册 `POST log.snssdk.com/service/2/device_register/`
//! 2. 取 ASR token `POST is.snssdk.com/service/settings/v3/` -> `asr_config.app_key`
//! 3. 语音识别 `wss://frontier-audio-ime-ws.doubao.com/ocean/api/v1/ws`
//!    Protobuf 二进制帧；`audio_info.format = "pcm"` 时直接上传 16 kHz / 单声道 /
//!    i16 PCM（20 ms 一帧 = 320 采样 = 640 字节），无需 Opus。
//! 4. 二次纠错 `POST ime.doubao.com/api/v2/ai/text_organization`（scene=6）：
//!    去口头语、补标点、整理成文。`no_rewrite` / 空内容 / 失败时沿用 ASR 原文。
//!
//! 凭据只保存在程序目录的 `doubao_creds.json`（已 gitignore），不入库。

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};
use uuid::Uuid;

/// 全局复用的异步运行时，避免每次按下语音键都重新创建 OS 线程与 Tokio Runtime。
pub(crate) fn shared_runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("doubao-rt")
            .enable_io()
            .enable_time()
            .build()
            .expect("failed to build shared tokio runtime")
    })
}

// ============================================================ 协议常量
pub const REGISTER_URL: &str = "https://log.snssdk.com/service/2/device_register/";
pub const SETTINGS_URL: &str = "https://is.snssdk.com/service/settings/v3/";
pub const WS_BASE: &str = "wss://frontier-audio-ime-ws.doubao.com/ocean/api/v1/ws";
pub const ORGANIZE_URL: &str = "https://ime.doubao.com/api/v2/ai/text_organization";

pub const AID: &str = "401734";
pub const APP_NAME: &str = "oime";
pub const CHANNEL: &str = "official";
pub const VERSION_CODE: &str = "100510012";
pub const VERSION_NAME: &str = "1.5.10";
/// Android 1.5.10 (`IAsr.java:98`) 与 Windows `ImeService.exe` 双端硬编码的主 ASR appKey，
/// 路由到旗舰三遍复核集群（`lastpkt_threepass_latency` + `nonstream_result` + `deep_text_format`）。
pub const ASR_APP_KEY: &str = "OrnqKvSSrs";

pub const USER_AGENT: &str = "com.bytedance.android.doubaoime/100510012 (Linux; U; Android 16; en_US; Pixel 7 Pro; Build/BP2A.250605.031.A2; Cronet/TTNetVersion:94cf429a 2025-11-17 QuicVersion:1f89f732 2025-05-08)";
/// md5("body=null").to_uppercase()
pub const X_SS_STUB: &str = "46C03B52742B3F2615A3ABDF1636B754";
pub const SESSION_APP_NAME: &str = "com.android.chrome";

pub const FRAME_BYTES: usize = 640;
pub const FRAME_MS: i64 = 20;
const FRAME_STATE_FIRST: u32 = 1;
const FRAME_STATE_MIDDLE: u32 = 3;
const FRAME_STATE_LAST: u32 = 9;
const ORGANIZE_SCENE: i64 = 6;
/// `VoiceDdcMode.LIGHT`（豆包输入法默认口语顺滑模式）
const DDC_MODE_LIGHT: i64 = 1;
const END_SMOOTH_WINDOW_MS: i64 = 800;
const SHOW_PUNC_TYPE_ALL: i64 = 4;

/// 内置高频开发/AI/系统热词（补齐云端 `settings/v3` `brand_words` 里未覆盖的常用词）
pub const DEFAULT_BUILTIN_HOTWORDS: &[&str] = &[
    "token", "tokens", "API", "PR", "Git", "GitHub", "commit", "branch", "merge", "diff",
    "rebase", "stash", "log", "bug", "debug", "Rust", "Cargo", "Python", "Node", "TypeScript",
    "Docker", "SSH", "NAS", "JSON", "YAML", "HTTP", "HTTPS", "WebSocket", "URL", "CLI", "GUI",
    "UI", "UX", "SDK", "LLM", "Prompt", "Agent", "Skill", "Model", "Context", "Cache", "GPU",
    "CPU", "BLE", "WAV", "PCM", "Opus", "ASR", "TTS", "VAD", "AGC", "README", "Antigravity",
    "VibeMote",
];

// ============================================================ 小工具
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn pct(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

fn qs(pairs: &[(&str, String)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", pct(k), pct(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn new_uuid() -> String {
    Uuid::new_v4().to_string()
}

fn new_openudid() -> String {
    let s = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    s.chars().take(32).collect()
}

fn b64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((input.len() + 2) / 3 * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// 合并云端 `settings/v3` 的 `asr_params` 与本地热词（去重追加到 `brand_words`）。
fn merge_asr_params(cloud_asr_params: &str, hotwords: &[String]) -> String {
    if hotwords.is_empty() {
        return cloud_asr_params.to_string();
    }
    let mut obj = serde_json::from_str::<Value>(cloud_asr_params)
        .ok()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let mut words: Vec<String> = obj
        .get("brand_words")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    let mut seen: std::collections::HashSet<String> =
        words.iter().map(|w| w.to_ascii_lowercase()).collect();
    for hw in hotwords {
        let t = hw.trim();
        if !t.is_empty() && seen.insert(t.to_ascii_lowercase()) {
            words.push(t.to_string());
        }
    }
    obj.insert("brand_words".into(), json!(words));
    if !obj.contains_key("enable_global_tracking") {
        obj.insert("enable_global_tracking".into(), json!(true));
    }
    Value::Object(obj).to_string()
}

/// 按豆包输入法 `AsrContext` / `AsrContextBuilder` 协议构造 `extra.context`（Base64 JSON）。
fn build_context_b64(app_name: &str, history: &[ChatTurn], hotwords: &[String]) -> Option<String> {
    if history.is_empty() && hotwords.is_empty() {
        return None;
    }
    let mut root = serde_json::Map::new();
    if !history.is_empty() {
        // 与 Android AsrManager.java 一致：最新一条在前（倒序）
        let chat: Vec<Value> = history
            .iter()
            .rev()
            .take(20)
            .map(|turn| {
                let data_str = json!({
                    "cursor_position": turn.text.chars().count(),
                    "text": turn.text,
                })
                .to_string();
                json!({
                    "type": "asr_input",
                    "data": data_str,
                    "time": turn.time_ms.to_string(),
                    "app_apk_name": app_name,
                })
            })
            .collect();
        root.insert("chat".into(), Value::Array(chat));
    }
    if !hotwords.is_empty() {
        let hws: Vec<Value> = hotwords
            .iter()
            .filter(|w| !w.trim().is_empty())
            .take(200)
            .map(|w| {
                json!({
                    "word": w.trim(),
                    "class": "user",
                    "frequency": 100,
                })
            })
            .collect();
        if !hws.is_empty() {
            root.insert("hotwords".into(), Value::Array(hws));
        }
    }
    root.insert(
        "ime_info".into(),
        json!({
            "app_apk_name": app_name,
            "input_type": "text",
        }),
    );
    root.insert("loc_info".into(), json!({ "ip": "" }));
    let json_str = Value::Object(root).to_string();
    Some(b64_encode(json_str.as_bytes()))
}

fn id_string(v: Option<&Value>) -> Option<String> {
    match v {
        Some(Value::String(s)) if !s.trim().is_empty() => {
            let t = s.trim();
            if t == "0" {
                None
            } else {
                Some(t.to_string())
            }
        }
        Some(Value::Number(n)) => {
            let s = n.to_string();
            if s == "0" {
                None
            } else {
                Some(s)
            }
        }
        _ => None,
    }
}

#[derive(Clone, Debug)]
struct DErr {
    msg: String,
    retryable: bool,
    auth_error: bool,
}

impl DErr {
    fn new(msg: impl Into<String>, retryable: bool) -> Self {
        Self {
            msg: msg.into(),
            retryable,
            auth_error: false,
        }
    }

    fn auth(msg: impl Into<String>) -> Self {
        Self {
            msg: msg.into(),
            retryable: true,
            auth_error: true,
        }
    }
}

// ============================================================ 凭据
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Creds {
    pub device_id: String,
    pub install_id: String,
    pub cdid: String,
    pub openudid: String,
    pub clientudid: String,
    pub token: String,
    /// `settings/v3` 下发的 `asr_config.asr_params`（含云端动态 `brand_words` 热词表等）
    #[serde(default)]
    pub asr_params: String,
    #[serde(default)]
    pub saved_at: i64,
}

pub fn load_creds(path: &Path) -> Option<Creds> {
    let raw = fs::read_to_string(path).ok()?;
    let v: Value = serde_json::from_str(raw.trim_start_matches('\u{feff}')).ok()?;
    let device_id = v
        .get("device_id")
        .or_else(|| v.get("deviceId"))
        .and_then(|x| id_string(Some(x)))?;
    let token = v
        .get("token")
        .and_then(|x| x.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| ASR_APP_KEY.to_string());
    let sget = |a: &str, b: &str| -> String {
        v.get(a)
            .or_else(|| v.get(b))
            .map(|x| match x {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => String::new(),
            })
            .unwrap_or_default()
    };
    Some(Creds {
        device_id,
        install_id: sget("install_id", "installId"),
        cdid: sget("cdid", "cdid"),
        openudid: sget("openudid", "openudid"),
        clientudid: sget("clientudid", "clientudid"),
        token,
        asr_params: sget("asr_params", "asrParams"),
        saved_at: v.get("saved_at").and_then(|x| x.as_i64()).unwrap_or(0),
    })
}

pub fn save_creds(path: &Path, creds: &Creds) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let body = serde_json::to_string_pretty(creds).map_err(|e| format!("保存豆包凭据失败：{e}"))?;
    let tmp = path.with_extension(format!(
        "json.{}.{}.tmp",
        std::process::id(),
        now_ms()
    ));
    fs::write(&tmp, body).map_err(|e| format!("保存豆包凭据失败：{e}"))?;
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("保存豆包凭据失败：{e}"));
    }
    Ok(())
}

// ============================================================ HTTPS（ureq + native-tls）
fn make_agent(timeout: Duration) -> ureq::Agent {
    // ureq 3 不会自动选 native-tls（Windows 上是 schannel，不依赖系统证书包）；必须显式指定。
    use ureq::tls::{TlsConfig, TlsProvider};
    let tls = TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .build();
    ureq::config::Config::builder()
        .timeout_global(Some(timeout))
        .tls_config(tls)
        .build()
        .into()
}

fn http_post_json(
    agent: &ureq::Agent,
    url: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Result<Value, String> {
    let mut req = agent.post(url);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let mut resp = req
        .send(body)
        .map_err(|e| format!("豆包接口请求失败：{e}"))?;
    let text = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("读取豆包响应失败：{e}"))?;
    serde_json::from_str(&text).map_err(|e| format!("豆包响应不是合法 JSON：{e}"))
}

/// 匿名注册一台虚拟安卓设备。
fn register_device(agent: &ureq::Agent) -> Result<Creds, String> {
    let cdid = new_uuid();
    let openudid = new_openudid();
    let clientudid = new_uuid();
    let uid = now_ms();
    let q = qs(&[
        ("device_platform", "android".into()),
        ("os", "android".into()),
        ("resolution", "1080*2400".into()),
        ("dpi", "420".into()),
        ("device_type", "Pixel 7 Pro".into()),
        ("device_brand", "google".into()),
        ("language", "zh".into()),
        ("os_api", "34".into()),
        ("os_version", "16".into()),
        ("channel", CHANNEL.into()),
        ("aid", AID.into()),
        ("app_name", APP_NAME.into()),
        ("version_code", VERSION_CODE.into()),
        ("version_name", VERSION_NAME.into()),
        ("manifest_version_code", VERSION_CODE.into()),
        ("update_version_code", VERSION_CODE.into()),
        ("ssmix", "a".into()),
        ("_rticket", uid.to_string()),
        ("cdid", cdid.clone()),
        ("ac", "wifi".into()),
    ]);
    let body = json!({
        "magic_tag": "ss_app_log",
        "header": {
            "device_id": 0, "install_id": 0, "aid": 401734, "app_name": APP_NAME,
            "version_code": 100510012, "version_name": VERSION_NAME,
            "manifest_version_code": 100510012, "update_version_code": 100510012,
            "channel": CHANNEL, "package": "com.bytedance.android.doubaoime",
            "device_platform": "android", "os": "android", "os_api": "34", "os_version": "16",
            "device_type": "Pixel 7 Pro", "device_brand": "google", "device_model": "Pixel 7 Pro",
            "resolution": "1080*2400", "dpi": "420", "language": "zh", "timezone": 8,
            "access": "wifi", "rom": "UP1A.231005.007", "rom_version": "UP1A.231005.007",
            "cdid": cdid, "openudid": openudid, "clientudid": clientudid,
            "region": "CN", "tz_name": "Asia/Shanghai", "tz_offset": 28800,
            "sim_region": "cn", "carrier_region": "cn", "cpu_abi": "arm64-v8a",
            "build_serial": "unknown", "not_request_sender": 0, "sig_hash": "",
            "google_aid": "", "mc": "", "serial_number": ""
        },
        "_gen_time": uid
    });
    let url = format!("{REGISTER_URL}?{q}");
    let v = http_post_json(
        agent,
        &url,
        &[
            ("User-Agent", USER_AGENT),
            ("Content-Type", "application/json"),
        ],
        &body.to_string(),
    )?;
    let device_id = id_string(v.get("device_id"))
        .ok_or_else(|| "豆包设备注册失败：响应里没有 device_id".to_string())?;
    Ok(Creds {
        device_id,
        install_id: v
            .get("install_id")
            .map(|x| x.to_string().trim_matches('"').to_string())
            .unwrap_or_else(|| "0".into()),
        cdid,
        openudid,
        clientudid,
        token: ASR_APP_KEY.to_string(),
        asr_params: String::new(),
        saved_at: 0,
    })
}

/// 用 settings 接口拉取 `asr_config`：提取云端动态热词 `asr_params`（与备用 `app_key`）。
fn fetch_asr_settings(
    agent: &ureq::Agent,
    device_id: &str,
    cdid: &str,
) -> Result<(String, String), String> {
    let q = qs(&[
        ("device_platform", "android".into()),
        ("os", "android".into()),
        ("ssmix", "a".into()),
        ("_rticket", now_ms().to_string()),
        ("cdid", if cdid.is_empty() { new_uuid() } else { cdid.to_string() }),
        ("channel", CHANNEL.into()),
        ("aid", AID.into()),
        ("app_name", APP_NAME.into()),
        ("version_code", VERSION_CODE.into()),
        ("version_name", VERSION_NAME.into()),
        ("device_id", device_id.to_string()),
    ]);
    let url = format!("{SETTINGS_URL}?{q}");
    let v = http_post_json(
        agent,
        &url,
        &[
            ("User-Agent", USER_AGENT),
            ("Content-Type", "application/x-www-form-urlencoded"),
            ("x-ss-stub", X_SS_STUB),
        ],
        "body=null",
    )?;
    let app_key = v
        .pointer("/data/settings/asr_config/app_key")
        .and_then(|x| x.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| ASR_APP_KEY.to_string());
    let asr_params = v
        .pointer("/data/settings/asr_config/asr_params")
        .and_then(|x| x.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    Ok((app_key, asr_params))
}

fn register_and_fetch(agent: &ureq::Agent, path: &Path) -> Result<Creds, String> {
    let mut c = register_device(agent)?;
    if let Ok((_app_key, asr_params)) = fetch_asr_settings(agent, &c.device_id, &c.cdid) {
        c.asr_params = asr_params;
    }
    c.token = ASR_APP_KEY.to_string();
    c.saved_at = now_ms() / 1000;
    save_creds(path, &c)?;
    Ok(c)
}

fn build_deep_text_param(creds: &Creds) -> String {
    let iid = if creds.install_id.is_empty() {
        "0".to_string()
    } else {
        creds.install_id.clone()
    };
    let cdid = if creds.cdid.is_empty() {
        new_uuid()
    } else {
        creds.cdid.clone()
    };
    qs(&[
        ("aid", AID.into()),
        ("device_id", creds.device_id.clone()),
        ("iid", iid.clone()),
        ("install_id", iid),
        ("device_platform", "android".into()),
        ("os", "android".into()),
        ("os_api", "34".into()),
        ("os_version", "16".into()),
        ("device_type", "Pixel 7 Pro".into()),
        ("device_brand", "google".into()),
        ("resolution", "1080*2400".into()),
        ("dpi", "420".into()),
        ("language", "zh".into()),
        ("ac", "wifi".into()),
        ("ssmix", "a".into()),
        ("version_code", VERSION_CODE.into()),
        ("version_name", VERSION_NAME.into()),
        ("update_version_code", VERSION_CODE.into()),
        ("manifest_version_code", VERSION_CODE.into()),
        ("channel", CHANNEL.into()),
        ("app_name", APP_NAME.into()),
        ("cdid", cdid),
    ])
}

// ============================================================ Protobuf 最小编解码
fn pb_varint(buf: &mut Vec<u8>, mut v: u64) {
    loop {
        let mut b = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            b |= 0x80;
        }
        buf.push(b);
        if v == 0 {
            break;
        }
    }
}

fn pb_bytes(buf: &mut Vec<u8>, field: u32, data: &[u8]) {
    pb_varint(buf, ((field as u64) << 3) | 2);
    pb_varint(buf, data.len() as u64);
    buf.extend_from_slice(data);
}

fn pb_string(buf: &mut Vec<u8>, field: u32, s: &str) {
    pb_bytes(buf, field, s.as_bytes());
}

fn pb_uint(buf: &mut Vec<u8>, field: u32, v: u64) {
    pb_varint(buf, ((field as u64) << 3) | 0);
    pb_varint(buf, v);
}

/// asr.AsrRequest：token=2, service_name=3, method_name=5, payload=6,
/// audio_data=7, request_id=8, frame_state=9
pub fn encode_request(
    token: &str,
    method: &str,
    payload: Option<&str>,
    audio: Option<&[u8]>,
    request_id: &str,
    frame_state: Option<u32>,
) -> Vec<u8> {
    let mut b = Vec::with_capacity(64 + audio.map_or(0, |a| a.len()));
    if !token.is_empty() {
        pb_string(&mut b, 2, token);
    }
    pb_string(&mut b, 3, "ASR");
    pb_string(&mut b, 5, method);
    if let Some(p) = payload {
        pb_string(&mut b, 6, p);
    }
    if let Some(a) = audio {
        pb_bytes(&mut b, 7, a);
    }
    pb_string(&mut b, 8, request_id);
    if let Some(fs) = frame_state {
        pb_uint(&mut b, 9, fs as u64);
    }
    b
}

fn read_varint(data: &[u8], pos: &mut usize) -> Result<u64, DErr> {
    let mut v: u64 = 0;
    let mut shift = 0u32;
    loop {
        let b = *data
            .get(*pos)
            .ok_or_else(|| DErr::new("豆包 ASR 响应被截断", false))?;
        *pos += 1;
        if shift >= 64 {
            return Err(DErr::new("豆包 ASR 响应里的 varint 过长", false));
        }
        v |= ((b & 0x7f) as u64) << shift;
        if b & 0x80 == 0 {
            return Ok(v);
        }
        shift += 7;
    }
}

#[derive(Default, Debug)]
struct AsrResp {
    message_type: String,
    status_code: i32,
    status_message: String,
    result_json: String,
}

/// asr.AsrResponse：request_id=1, task_id=2, service_name=3, message_type=4,
/// status_code=5, status_message=6, result_json=7, unknown_field_9=9
fn decode_response(data: &[u8]) -> Result<AsrResp, DErr> {
    let mut r = AsrResp::default();
    let mut pos = 0usize;
    let n = data.len();
    while pos < n {
        let key = read_varint(data, &mut pos)?;
        let field = (key >> 3) as u32;
        let wire = (key & 7) as u8;
        match wire {
            0 => {
                let v = read_varint(data, &mut pos)?;
                if field == 5 {
                    r.status_code = v as i32;
                }
            }
            1 => {
                if pos + 8 > n {
                    return Err(DErr::new("豆包 ASR 响应被截断", false));
                }
                pos += 8;
            }
            2 => {
                let ln = read_varint(data, &mut pos)? as usize;
                if pos + ln > n {
                    return Err(DErr::new("豆包 ASR 响应被截断", false));
                }
                let raw = &data[pos..pos + ln];
                pos += ln;
                let s = String::from_utf8_lossy(raw).into_owned();
                match field {
                    4 => r.message_type = s,
                    6 => r.status_message = s,
                    7 => r.result_json = s,
                    _ => {}
                }
            }
            5 => {
                if pos + 4 > n {
                    return Err(DErr::new("豆包 ASR 响应被截断", false));
                }
                pos += 4;
            }
            _ => return Err(DErr::new(format!("豆包 ASR 响应含未知 wire type {wire}"), false)),
        }
    }
    Ok(r)
}

// ============================================================ 结果解析
struct ParsedResult {
    text: String,
    is_final: bool,
    deep_format_delta: Option<String>,
    deep_format_completed: Option<String>,
    deep_format_no_rewrite: bool,
}

/// 从 result_json 取主识别文本、终态标记以及流内 `deep_text_format`（智能整理）事件。
///
/// 注意：`OrnqKvSSrs` 旗舰集群的 `results[]` 通常包含 2 条元素（`results[0]` 带标点展示/流内整理，
/// `results[1]` 为原始流式或 `extra.nonstream_result=true` 复核结果），绝不能拼接所有元素，
/// 否则整句话会重复两遍。
fn parse_result_json(raw: &str) -> Option<ParsedResult> {
    let v: Value = serde_json::from_str(raw).ok()?;
    let results = v.get("results")?.as_array()?;
    if results.is_empty() {
        return Some(ParsedResult {
            text: String::new(),
            is_final: false,
            deep_format_delta: None,
            deep_format_completed: None,
            deep_format_no_rewrite: false,
        });
    }

    let mut nonstream_text: Option<&str> = None;
    let mut primary_text: Option<&str> = None;
    let mut is_interim = true;
    let mut vad_finished = false;
    let mut nonstream = v
        .get("extra")
        .and_then(|e| e.get("nonstream_result"))
        .and_then(|x| x.as_bool())
        .unwrap_or(false);
    let mut deep_format_delta: Option<String> = None;
    let mut deep_format_completed: Option<String> = None;
    let mut deep_format_no_rewrite = false;

    for item in results {
        let t = item
            .get("text")
            .and_then(|x| x.as_str())
            .filter(|s| !s.is_empty());
        let item_nonstream = item
            .pointer("/extra/nonstream_result")
            .and_then(|x| x.as_bool())
            .unwrap_or(false);
        if item_nonstream {
            nonstream = true;
            if let Some(s) = t {
                nonstream_text = Some(s);
            }
        }
        if primary_text.is_none() {
            if let Some(s) = t {
                primary_text = Some(s);
            }
        }
        if item.get("is_interim").and_then(|x| x.as_bool()) == Some(false) {
            is_interim = false;
        }
        if item
            .get("is_vad_finished")
            .and_then(|x| x.as_bool())
            .unwrap_or(false)
        {
            vad_finished = true;
        }
        if let Some(ev) = item
            .pointer("/extra/deep_text_format_event")
            .and_then(|x| x.as_str())
        {
            if let Some(data_str) = item
                .pointer("/extra/deep_text_format_data")
                .and_then(|x| x.as_str())
            {
                if let Ok(dj) = serde_json::from_str::<Value>(data_str) {
                    if dj.get("no_rewrite").and_then(|x| x.as_bool()) == Some(true) {
                        deep_format_no_rewrite = true;
                    }
                    if let Some(content) = dj
                        .get("content")
                        .and_then(|x| x.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        match ev {
                            "scene.completed" => deep_format_completed = Some(content.to_string()),
                            "scene.delta" => deep_format_delta = Some(content.to_string()),
                            _ => {}
                        }
                    }
                }
            }
        }
    }

    let text = nonstream_text.or(primary_text).unwrap_or("").to_string();
    Some(ParsedResult {
        text,
        is_final: nonstream || (!is_interim && vad_finished),
        deep_format_delta,
        deep_format_completed,
        deep_format_no_rewrite,
    })
}

struct Transcribed {
    raw: String,
    inline_organized: Option<String>,
    inline_no_rewrite: bool,
}

struct RecvState {
    /// 同一 Session 内已经定稿封存的前序句子（长句/多句连说时服务端会按 VAD 切句，
    /// 新一句的 result_json 不再包含前面的句子；必须累积保存，否则流式替换会把前面全删光）。
    committed: String,
    /// 当前正在识别的这一句文本
    current: String,
    /// 当前句是否已收到终态（is_final / vad_finished / nonstream_result）
    current_finalized: bool,
    /// 服务端流内 `deep_text_format` 返回的整理文本（单句场景可直接免去二次 HTTP 往返）
    deep_format_text: Option<String>,
    /// 服务端流内 `deep_text_format` 明确返回 `no_rewrite: true`
    deep_format_no_rewrite: bool,
    finished: bool,
    error: Option<DErr>,
}

fn ends_with_sentence_punct(s: &str) -> bool {
    matches!(
        s.trim_end().chars().last(),
        Some('。' | '！' | '？' | '.' | '!' | '?' | '；' | ';')
    )
}

fn shares_prefix(a: &str, b: &str) -> bool {
    let mut ca = a.chars();
    let mut cb = b.chars();
    match (ca.next(), cb.next()) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

impl RecvState {
    fn new() -> Self {
        Self {
            committed: String::new(),
            current: String::new(),
            current_finalized: false,
            deep_format_text: None,
            deep_format_no_rewrite: false,
            finished: false,
            error: None,
        }
    }

    fn full_text(&self) -> String {
        if self.committed.is_empty() {
            self.current.clone()
        } else if self.current.is_empty() {
            self.committed.clone()
        } else {
            let mut out = String::with_capacity(self.committed.len() + self.current.len());
            out.push_str(&self.committed);
            out.push_str(&self.current);
            out
        }
    }

    fn absorb(&mut self, r: &AsrResp) -> Option<(String, bool)> {
        match r.message_type.as_str() {
            "TaskFailed" | "SessionFailed" => {
                let mut detail = r.status_message.trim().to_string();
                if detail.is_empty() {
                    detail = format!("code {}", r.status_code);
                } else if r.status_code != 0 {
                    detail = format!("{detail}（code {}）", r.status_code);
                }
                let lower = detail.to_ascii_lowercase();
                let is_auth = lower.contains("token")
                    || lower.contains("auth")
                    || lower.contains("unauthor")
                    || lower.contains("forbidden")
                    || r.status_code == 401
                    || r.status_code == 403;
                let msg = format!("豆包语音识别失败：{detail}");
                self.error = Some(if is_auth {
                    DErr::auth(msg)
                } else {
                    DErr::new(msg, true)
                });
                self.finished = true;
                return None;
            }
            "SessionFinished" => {
                self.finished = true;
                return None;
            }
            _ => {}
        }
        if !r.result_json.is_empty() {
            if let Some(parsed) = parse_result_json(&r.result_json) {
                if parsed.deep_format_no_rewrite {
                    self.deep_format_no_rewrite = true;
                }
                if let Some(c) = parsed.deep_format_completed {
                    self.deep_format_text = Some(c);
                } else if let Some(d) = parsed.deep_format_delta {
                    // 仅在未收到 completed 时保留 delta 累积/最新内容
                    if self.deep_format_text.is_none() {
                        self.deep_format_text = Some(d);
                    }
                }
                let text = parsed.text;
                let is_final = parsed.is_final;
                if !text.is_empty() {
                    // 若服务端下发了包含已封存前缀的整段复核结果，避免重复拼接
                    if !self.committed.is_empty() && text.starts_with(&self.committed) {
                        self.committed.clear();
                        self.current = text;
                        self.current_finalized = is_final;
                        return Some((self.full_text(), is_final));
                    }

                    if self.current_finalized {
                        if !is_final {
                            // 上一句已终态，新包重新进入 interim → 明确开启新一句
                            self.committed.push_str(&self.current);
                            self.current = text;
                            self.current_finalized = false;
                            self.deep_format_text = None;
                            self.deep_format_no_rewrite = false;
                        } else if !self.current.is_empty()
                            && ends_with_sentence_punct(&self.current)
                            && !shares_prefix(&self.current, &text)
                            && self.current.chars().count() >= 4
                        {
                            // 上一句已以句末标点终态，新包直接出终态且开头完全不同 → 新一句
                            self.committed.push_str(&self.current);
                            self.current = text;
                            self.current_finalized = true;
                            self.deep_format_text = None;
                            self.deep_format_no_rewrite = false;
                        } else {
                            // 同一句的二 pass / 三 pass 终态修订
                            self.current = text;
                            self.current_finalized = true;
                        }
                    } else {
                        // 兜底：若上一句已经较长且以句末标点结尾，而新包突然变成极短且完全不同的开头，
                        // 即使没收到显式 is_vad_finished 也按切句封存，避免删掉前面所有字。
                        let cur_chars = self.current.chars().count();
                        let new_chars = text.chars().count();
                        if cur_chars >= 10
                            && new_chars <= 4
                            && ends_with_sentence_punct(&self.current)
                            && !shares_prefix(&self.current, &text)
                        {
                            self.committed.push_str(&self.current);
                            self.deep_format_text = None;
                            self.deep_format_no_rewrite = false;
                        }
                        self.current = text;
                        self.current_finalized = is_final;
                    }
                    return Some((self.full_text(), is_final));
                }
            }
        }
        None
    }

    fn text(&self) -> String {
        self.full_text().trim().to_string()
    }

    fn into_transcribed(self) -> Transcribed {
        let raw = self.text();
        // 仅当整段只有单句（committed 为空）时直接采用流内 deep_text_format；
        // 多句累积时回退整段 HTTP text_organization，避免只润色了最后一句。
        let (inline_organized, inline_no_rewrite) = if self.committed.is_empty() {
            (self.deep_format_text, self.deep_format_no_rewrite)
        } else {
            (None, false)
        };
        Transcribed {
            raw,
            inline_organized,
            inline_no_rewrite,
        }
    }
}

// ============================================================ 客户端
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatTurn {
    pub text: String,
    pub time_ms: i64,
}

#[derive(Clone, Debug)]
pub struct StreamOptions {
    pub organize: bool,
    pub space_cn_en_nb: bool,
    pub space_newline: bool,
    pub app_name: String,
    /// 最近识别历史（用于 `extra.context.chat` 上下文）
    pub chat_history: Vec<ChatTurn>,
    /// 本次会话生效的热词列表（内置 + 自定义，已合并去重）
    pub hotwords: Vec<String>,
    pub timeout: Duration,
    pub connect_timeout: Duration,
}

impl Default for StreamOptions {
    fn default() -> Self {
        Self {
            organize: true,
            space_cn_en_nb: false,
            space_newline: false,
            app_name: SESSION_APP_NAME.to_string(),
            chat_history: Vec::new(),
            hotwords: Vec::new(),
            timeout: Duration::from_secs(130),
            connect_timeout: Duration::from_secs(12),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct StreamResult {
    pub raw: String,
    pub final_text: String,
    pub error: Option<String>,
    pub organize_error: Option<String>,
    pub polished: bool,
}

pub type PartialFn = Arc<dyn Fn(&str, bool) + Send + Sync>;
pub type DoneFn = Arc<dyn Fn(StreamResult) + Send + Sync>;

pub struct DoubaoClient {
    creds_path: PathBuf,
    agent: ureq::Agent,
    creds: Mutex<Option<Creds>>,
    /// 仅用于串行化网络注册/刷新，避免持 `creds` 锁做同步 HTTP 阻塞其他会话读缓存。
    register_lock: Mutex<()>,
    pub timeout: Duration,
}

impl DoubaoClient {
    pub fn new(creds_path: PathBuf) -> Self {
        Self {
            creds_path,
            agent: make_agent(Duration::from_secs(15)),
            creds: Mutex::new(None),
            register_lock: Mutex::new(()),
            timeout: Duration::from_secs(20),
        }
    }

    pub fn ensure_creds(&self, force: bool) -> Result<Creds, String> {
        if !force {
            let mut guard = self.creds.lock().unwrap();
            if let Some(c) = guard.as_ref() {
                if !c.asr_params.is_empty() {
                    return Ok(c.clone());
                }
            } else if let Some(c) = load_creds(&self.creds_path) {
                if !c.asr_params.is_empty() {
                    *guard = Some(c.clone());
                    return Ok(c);
                }
            }
        }
        let _reg = self.register_lock.lock().unwrap();
        if !force {
            let existing = {
                let guard = self.creds.lock().unwrap();
                guard.clone().or_else(|| load_creds(&self.creds_path))
            };
            if let Some(mut c) = existing {
                if c.asr_params.is_empty() && !c.device_id.is_empty() {
                    if let Ok((_app_key, asr_params)) =
                        fetch_asr_settings(&self.agent, &c.device_id, &c.cdid)
                    {
                        c.asr_params = asr_params;
                        c.token = ASR_APP_KEY.to_string();
                        c.saved_at = now_ms() / 1000;
                        let _ = save_creds(&self.creds_path, &c);
                    }
                }
                *self.creds.lock().unwrap() = Some(c.clone());
                return Ok(c);
            }
        }
        let c = register_and_fetch(&self.agent, &self.creds_path)?;
        *self.creds.lock().unwrap() = Some(c.clone());
        Ok(c)
    }

    /// 优先沿用已有 device_id 刷新云端 `asr_params`；仅当刷新失败或无 device_id 时才重新注册设备。
    pub fn refresh_token(&self) -> Result<Creds, String> {
        let _reg = self.register_lock.lock().unwrap();
        let existing = {
            let guard = self.creds.lock().unwrap();
            guard.clone().or_else(|| load_creds(&self.creds_path))
        };
        if let Some(mut c) = existing {
            if !c.device_id.is_empty() {
                if let Ok((_app_key, asr_params)) =
                    fetch_asr_settings(&self.agent, &c.device_id, &c.cdid)
                {
                    c.token = ASR_APP_KEY.to_string();
                    c.asr_params = asr_params;
                    c.saved_at = now_ms() / 1000;
                    let _ = save_creds(&self.creds_path, &c);
                    *self.creds.lock().unwrap() = Some(c.clone());
                    return Ok(c);
                }
            }
        }
        let c = register_and_fetch(&self.agent, &self.creds_path)?;
        *self.creds.lock().unwrap() = Some(c.clone());
        Ok(c)
    }

    /// 二次纠错（智能文字整理）。失败返回 Err，由调用方沿用 ASR 原文。
    pub fn organize(
        &self,
        text: &str,
        space_cn_en_nb: bool,
        space_newline: bool,
        device_id: Option<&str>,
    ) -> Result<String, String> {
        let original = text.trim();
        if original.is_empty() {
            return Ok(String::new());
        }
        let did = match device_id {
            Some(d) if !d.is_empty() => d.to_string(),
            _ => self.ensure_creds(false)?.device_id,
        };
        let url = format!("{ORGANIZE_URL}?aid={AID}&device_id={}", pct(&did));
        let x_tt_e_k = format!("{did}+W");
        let headers = [
            ("User-Agent", USER_AGENT),
            ("Content-Type", "application/json"),
            ("x-tt-e-k", x_tt_e_k.as_str()),
            ("x-tt-e-b", "1"),
            ("x-metasec-bp-body-compress", "1"),
        ];
        let body = json!({
            "scene": ORGANIZE_SCENE,
            "query": original,
            "space_at_cn_en_nb": if space_cn_en_nb { 1 } else { 0 },
            "space_at_newline": if space_newline { 1 } else { 0 },
            "stream": false
        });
        let v = http_post_json(&self.agent, &url, &headers, &body.to_string())?;
        let code = v.get("code").and_then(|c| c.as_i64()).unwrap_or(-1);
        if code != 0 {
            return Err(format!(
                "豆包智能整理失败：{}（code {}）",
                v.get("msg").and_then(|m| m.as_str()).unwrap_or(""),
                code
            ));
        }
        let data = v.get("data");
        let no_rewrite = data
            .and_then(|d| d.get("no_rewrite"))
            .and_then(|x| x.as_bool())
            .unwrap_or(false);
        let content = data
            .and_then(|d| d.get("content"))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if no_rewrite || content.is_empty() {
            return Ok(original.to_string());
        }
        Ok(content)
    }

    /// 开一个流式会话（非阻塞，返回后由调用方 feed / finish）。
    pub fn open_stream(
        self: &Arc<Self>,
        opts: StreamOptions,
        on_partial: Option<PartialFn>,
        on_done: DoneFn,
    ) -> Arc<StreamSession> {
        Arc::new(StreamSession {
            shared: Arc::new(Shared {
                buf: Mutex::new(Vec::new()),
                finished: AtomicBool::new(false),
                cancelled: AtomicBool::new(false),
                audio_notify: tokio::sync::Notify::new(),
                cancel_notify: tokio::sync::Notify::new(),
            }),
            client: Arc::clone(self),
            opts,
            on_partial,
            on_done,
            started: AtomicBool::new(false),
        })
    }

    /// 一次性识别一段 16k 单声道 i16 PCM（自检 / 命令行 / 测试用）。
    pub fn transcribe_pcm(
        self: &Arc<Self>,
        pcm: &[u8],
        opts: StreamOptions,
    ) -> Result<StreamResult, String> {
        let (tx, rx) = std::sync::mpsc::channel::<StreamResult>();
        let tx = Mutex::new(tx);
        let done: DoneFn = Arc::new(move |r| {
            let _ = tx.lock().unwrap().send(r);
        });
        let sess = self.open_stream(opts.clone(), None, done);
        sess.start();
        sess.feed(pcm);
        sess.finish();
        let r = rx
            .recv_timeout(opts.timeout + Duration::from_secs(10))
            .map_err(|_| "豆包语音识别超时".to_string())?;
        Ok(r)
    }
}

// ============================================================ 流式会话
struct Shared {
    buf: Mutex<Vec<u8>>,
    finished: AtomicBool,
    cancelled: AtomicBool,
    /// 新音频到达或 finish() 时立即唤醒发送循环（替代 8ms 轮询）
    audio_notify: tokio::sync::Notify,
    /// 取消时立即唤醒正在等网络回包的 ASR 任务（否则要等到 ws 超时）
    cancel_notify: tokio::sync::Notify,
}

pub struct StreamSession {
    shared: Arc<Shared>,
    client: Arc<DoubaoClient>,
    opts: StreamOptions,
    on_partial: Option<PartialFn>,
    on_done: DoneFn,
    started: AtomicBool,
}

impl StreamSession {
    pub fn start(self: &Arc<Self>) {
        if self.started.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = Arc::clone(self);
        shared_runtime().spawn(async move {
            me.run_async().await;
        });
    }

    pub fn feed(&self, pcm: &[u8]) {
        if pcm.is_empty() {
            return;
        }
        if self.shared.finished.load(Ordering::Relaxed)
            || self.shared.cancelled.load(Ordering::Relaxed)
        {
            return;
        }
        self.shared.buf.lock().unwrap().extend_from_slice(pcm);
        self.shared.audio_notify.notify_one();
    }

    pub fn finish(&self) {
        self.shared.finished.store(true, Ordering::SeqCst);
        self.shared.audio_notify.notify_one();
    }

    pub fn cancel(&self) {
        self.shared.cancelled.store(true, Ordering::SeqCst);
        self.shared.finished.store(true, Ordering::SeqCst);
        // notify_one 会留一个 permit：即使取消发生在等待之前，后面的 notified() 也会立即返回
        self.shared.cancel_notify.notify_one();
        self.shared.audio_notify.notify_one();
    }

    async fn run_async(self: Arc<Self>) {
        let mut raw = String::new();
        let mut final_text = String::new();
        let mut error: Option<String> = None;
        let mut organize_error: Option<String> = None;
        let mut polished = false;

        let client_for_creds = Arc::clone(&self.client);
        let creds_handle =
            tokio::task::spawn_blocking(move || client_for_creds.ensure_creds(false));
        let mut creds = tokio::select! {
            biased;
            _ = self.shared.cancel_notify.notified() => {
                (self.on_done)(StreamResult {
                    error: Some("已取消".into()),
                    ..Default::default()
                });
                return;
            }
            res = creds_handle => {
                match res
                    .map_err(|e| format!("凭据任务异常：{e}"))
                    .and_then(|r| r)
                {
                    Ok(c) => c,
                    Err(e) => {
                        (self.on_done)(StreamResult {
                            error: Some(e),
                            ..Default::default()
                        });
                        return;
                    }
                }
            }
        };

        let mut res = self.transcribe_async(&creds).await;
        // 服务端偶发 "service discovery failure" / 连接被关闭：最多重试 2 次。
        // 仅在认证失败或第 2 次重试时刷新 token（且优先复用 device_id），避免普通抖动就反复重注册设备。
        let mut retries = 0u32;
        while let Err(e) = &res {
            if !e.retryable || self.shared.cancelled.load(Ordering::Relaxed) || retries >= 2 {
                break;
            }
            retries += 1;
            let wait = Duration::from_millis(250 * retries as u64);
            tokio::select! {
                biased;
                _ = self.shared.cancel_notify.notified() => break,
                _ = tokio::time::sleep(wait) => {}
            }
            if self.shared.cancelled.load(Ordering::Relaxed) {
                break;
            }
            if e.auth_error || retries == 2 {
                let c2 = Arc::clone(&self.client);
                let refresh_handle = tokio::task::spawn_blocking(move || c2.refresh_token());
                tokio::select! {
                    biased;
                    _ = self.shared.cancel_notify.notified() => break,
                    r = refresh_handle => {
                        if let Ok(Ok(fresh)) = r {
                            creds = fresh;
                        }
                    }
                }
                if self.shared.cancelled.load(Ordering::Relaxed) {
                    break;
                }
            }
            res = self.transcribe_async(&creds).await;
        }

        let mut inline_organized: Option<String> = None;
        let mut inline_no_rewrite = false;
        match res {
            Ok(t) => {
                raw = t.raw;
                final_text = raw.clone();
                inline_organized = t.inline_organized;
                inline_no_rewrite = t.inline_no_rewrite;
            }
            Err(e) => error = Some(e.msg),
        }
        // 空白识别结果不算错误：当作“本段没说话/太短”，由 UI 决定续接或收起，不要闪红。
        if error.is_none()
            && !self.shared.cancelled.load(Ordering::Relaxed)
            && self.opts.organize
            && !raw.trim().is_empty()
        {
            if let Some(t) = inline_organized.filter(|s| !s.trim().is_empty()) {
                if t != raw {
                    polished = true;
                }
                final_text = t;
            } else if inline_no_rewrite {
                final_text = raw.clone();
            } else {
                let c2 = Arc::clone(&self.client);
                let raw_clone = raw.clone();
                let space_cn_en_nb = self.opts.space_cn_en_nb;
                let space_newline = self.opts.space_newline;
                let did = creds.device_id.clone();
                let org_handle = tokio::task::spawn_blocking(move || {
                    c2.organize(&raw_clone, space_cn_en_nb, space_newline, Some(did.as_str()))
                });
                tokio::select! {
                    biased;
                    _ = self.shared.cancel_notify.notified() => {
                        error = Some("已取消".into());
                    }
                    org_res = org_handle => {
                        match org_res {
                            Ok(Ok(t)) if !t.trim().is_empty() => {
                                if t != raw {
                                    polished = true;
                                }
                                final_text = t;
                            }
                            Ok(Ok(_)) => final_text = raw.clone(),
                            Ok(Err(e)) => {
                                organize_error = Some(e);
                                final_text = raw.clone();
                            }
                            Err(e) => {
                                organize_error = Some(format!("二次纠错任务异常：{e}"));
                                final_text = raw.clone();
                            }
                        }
                    }
                }
            }
        }
        (self.on_done)(StreamResult {
            raw,
            final_text,
            error,
            organize_error,
            polished,
        });
    }

    async fn transcribe_async(&self, creds: &Creds) -> Result<Transcribed, DErr> {
        let url = format!(
            "{WS_BASE}?aid={AID}&device_id={}",
            pct(&creds.device_id)
        );
        let mut req = url
            .as_str()
            .into_client_request()
            .map_err(|e| DErr::new(format!("豆包语音地址无效：{e}"), false))?;
        {
            let h = req.headers_mut();
            h.insert("User-Agent", HeaderValue::from_static(USER_AGENT));
            h.insert("proto-version", HeaderValue::from_static("v2"));
            h.insert("sdk-version", HeaderValue::from_static("2"));
            h.insert("x-custom-keepalive", HeaderValue::from_static("true"));
        }
        let (mut ws, _resp) = tokio::time::timeout(self.opts.connect_timeout, connect_async(req))
            .await
            .map_err(|_| DErr::new("豆包语音连接超时", true))?
            .map_err(|e| DErr::new(format!("豆包语音连接失败：{e}"), true))?;
        let deadline = Instant::now() + self.opts.timeout;
        let rid = new_uuid();
        let token = ASR_APP_KEY;

        let start_task = encode_request(token, "StartTask", None, None, &rid, None);
        ws.send(Message::Binary(start_task.into()))
            .await
            .map_err(|e| DErr::new(format!("发送 StartTask 失败：{e}"), true))?;
        let mut st = RecvState::new();
        wait_for(
            &mut ws,
            &mut st,
            &self.shared,
            deadline,
            "TaskStarted",
            "任务启动",
            &self.on_partial,
        )
        .await?;

        let remove_space = !self.opts.space_cn_en_nb;
        let mut extra = serde_json::Map::new();
        extra.insert("app_name".into(), json!(self.opts.app_name));
        extra.insert("cell_compress_rate".into(), json!(8));
        extra.insert("did".into(), json!(creds.device_id));
        extra.insert("enable_asr_twopass".into(), json!(true));
        extra.insert("enable_asr_threepass".into(), json!(true));
        extra.insert("use_twopass_retry".into(), json!(true));
        extra.insert("enable_text_filter".into(), json!(false));
        extra.insert("enable_print_chinese".into(), json!(false));
        extra.insert("end_smooth_window_ms".into(), json!(END_SMOOTH_WINDOW_MS));
        extra.insert("show_punc_type".into(), json!(SHOW_PUNC_TYPE_ALL));
        extra.insert("remove_space_between_han_num".into(), json!(remove_space));
        extra.insert("remove_space_between_han_eng".into(), json!(remove_space));
        extra.insert("ddc_mode".into(), json!(DDC_MODE_LIGHT));
        extra.insert("s2a_send_enable".into(), json!(false));
        extra.insert("input_mode".into(), json!("tool"));
        let merged_asr_params = merge_asr_params(&creds.asr_params, &self.opts.hotwords);
        if !merged_asr_params.is_empty() {
            extra.insert("asr_params".into(), json!(merged_asr_params));
        }
        if let Some(ctx_b64) = build_context_b64(
            &self.opts.app_name,
            &self.opts.chat_history,
            &self.opts.hotwords,
        ) {
            extra.insert("context".into(), json!(ctx_b64));
        }
        if self.opts.organize {
            extra.insert("deep_text_format".into(), json!(true));
            extra.insert("deep_text_format_v2".into(), json!(true));
            extra.insert("deep_text_param".into(), json!(build_deep_text_param(creds)));
            extra.insert(
                "format_space_at_newline".into(),
                json!(self.opts.space_newline),
            );
        }
        let session = serde_json::json!({
            "audio_info": {"channel": 1, "format": "pcm", "sample_rate": 16000},
            "enable_punctuation": true,
            "enable_speech_rejection": false,
            "extra": Value::Object(extra),
        });
        let start_session = encode_request(
            token,
            "StartSession",
            Some(&session.to_string()),
            None,
            &rid,
            None,
        );
        ws.send(Message::Binary(start_session.into()))
            .await
            .map_err(|e| DErr::new(format!("发送 StartSession 失败：{e}"), true))?;
        wait_for(
            &mut ws,
            &mut st,
            &self.shared,
            deadline,
            "SessionStarted",
            "会话启动",
            &self.on_partial,
        )
        .await?;

        // 流式发送音频：事件驱动（零轮询），每有 640B 就发一帧；同时接收中间结果。
        // 握手期间积攒的帧分批节流发出（每批最多 4 帧后让出 4ms），避免 0ms burst 触发服务端 VAD 秒断。
        let mut sent = 0usize;
        let mut frames = 0u32;
        let base_ts = now_ms();
        loop {
            if st.finished {
                break;
            }
            if let Some(e) = st.error.take() {
                return Err(e);
            }
            if self.shared.cancelled.load(Ordering::Relaxed) {
                return Err(DErr::new("已取消", false));
            }
            if Instant::now() >= deadline {
                return Err(DErr::new("豆包语音识别超时", true));
            }

            // 先把已就绪的完整帧发送出去（每轮最多 4 帧，避免 burst 压垮 VAD/缓冲）
            let mut batch_sent = 0u32;
            while batch_sent < 4 {
                let chunk = {
                    let buf = self.shared.buf.lock().unwrap();
                    if buf.len() >= sent + FRAME_BYTES {
                        Some(buf[sent..sent + FRAME_BYTES].to_vec())
                    } else {
                        None
                    }
                };
                let Some(chunk) = chunk else { break };
                let state = if frames == 0 {
                    FRAME_STATE_FIRST
                } else {
                    FRAME_STATE_MIDDLE
                };
                let payload = format!(
                    r#"{{"extra":{{}},"timestamp_ms":{}}}"#,
                    base_ts + frames as i64 * FRAME_MS
                );
                let msg = encode_request(
                    token,
                    "TaskRequest",
                    Some(&payload),
                    Some(&chunk),
                    &rid,
                    Some(state),
                );
                ws.send(Message::Binary(msg.into()))
                    .await
                    .map_err(|e| DErr::new(format!("发送音频失败：{e}"), true))?;
                sent += FRAME_BYTES;
                frames += 1;
                batch_sent += 1;
            }

            if self.shared.finished.load(Ordering::Relaxed) {
                break;
            }

            // 如果还有积压帧，短暂让出 4ms 顺便处理服务端回包；否则事件驱动等待新音频或回包
            let has_more = {
                let buf = self.shared.buf.lock().unwrap();
                buf.len() >= sent + FRAME_BYTES
            };
            let deadline_sleep =
                tokio::time::sleep_until(tokio::time::Instant::from_std(deadline));
            tokio::pin!(deadline_sleep);
            if has_more {
                tokio::select! {
                    biased;
                    _ = self.shared.cancel_notify.notified() => {
                        return Err(DErr::new("已取消", false));
                    }
                    msg = ws.next() => {
                        match msg {
                            Some(Ok(m)) => handle_ws_msg(m, &mut ws, &mut st, &self.on_partial).await?,
                            Some(Err(e)) => return Err(DErr::new(format!("豆包语音连接异常：{e}"), true)),
                            None => return Err(DErr::new("豆包语音连接已关闭", true)),
                        }
                    }
                    _ = tokio::time::sleep(Duration::from_millis(4)) => {}
                }
            } else {
                tokio::select! {
                    biased;
                    _ = self.shared.cancel_notify.notified() => {
                        return Err(DErr::new("已取消", false));
                    }
                    _ = &mut deadline_sleep => {
                        return Err(DErr::new("豆包语音识别超时", true));
                    }
                    _ = self.shared.audio_notify.notified() => {}
                    msg = ws.next() => {
                        match msg {
                            Some(Ok(m)) => handle_ws_msg(m, &mut ws, &mut st, &self.on_partial).await?,
                            Some(Err(e)) => return Err(DErr::new(format!("豆包语音连接异常：{e}"), true)),
                            None => return Err(DErr::new("豆包语音连接已关闭", true)),
                        }
                    }
                }
            }
        }

        // 收尾：如果用户松手时还有没发完的音频，在这里全部发完；
        // 最后一段不足 640B 补零成 LAST 帧；若整段只有 1 帧（FIRST）或正好发完但发过帧，
        // 则补一帧静音 LAST；完全没有音频就只发 FinishSession。
        if !st.finished && st.error.is_none() {
            let rem = {
                let buf = self.shared.buf.lock().unwrap();
                if sent >= buf.len() {
                    Vec::new()
                } else {
                    buf[sent..].to_vec()
                }
            };
            let mut sent_last = false;
            if !rem.is_empty() {
                let chunks = (rem.len() + FRAME_BYTES - 1) / FRAME_BYTES;
                let mut i = 0usize;
                while i < chunks {
                    if st.finished || st.error.is_some() {
                        break;
                    }
                    if self.shared.cancelled.load(Ordering::Relaxed) {
                        return Err(DErr::new("已取消", false));
                    }
                    if Instant::now() >= deadline {
                        return Err(DErr::new("豆包语音识别超时", true));
                    }
                    let mut batch_sent = 0u32;
                    while i < chunks && batch_sent < 4 {
                        let s = i * FRAME_BYTES;
                        let e = (s + FRAME_BYTES).min(rem.len());
                        let mut audio = vec![0u8; FRAME_BYTES];
                        audio[..e - s].copy_from_slice(&rem[s..e]);
                        let is_first = frames == 0;
                        let is_last = i == chunks - 1 && (frames > 0 || chunks > 1);
                        let state = if is_last {
                            sent_last = true;
                            FRAME_STATE_LAST
                        } else if is_first {
                            FRAME_STATE_FIRST
                        } else {
                            FRAME_STATE_MIDDLE
                        };
                        let payload = if is_last {
                            format!(
                                r#"{{"extra":{{"force_asr_twopass":true,"finish_audio":true}},"timestamp_ms":{}}}"#,
                                base_ts + frames as i64 * FRAME_MS
                            )
                        } else {
                            format!(
                                r#"{{"extra":{{}},"timestamp_ms":{}}}"#,
                                base_ts + frames as i64 * FRAME_MS
                            )
                        };
                        let msg = encode_request(
                            token,
                            "TaskRequest",
                            Some(&payload),
                            Some(&audio),
                            &rid,
                            Some(state),
                        );
                        ws.send(Message::Binary(msg.into()))
                            .await
                            .map_err(|e| DErr::new(format!("发送末段音频失败：{e}"), true))?;
                        frames += 1;
                        i += 1;
                        batch_sent += 1;
                    }
                    if i < chunks {
                        let deadline_sleep = tokio::time::sleep_until(
                            tokio::time::Instant::from_std(deadline),
                        );
                        tokio::pin!(deadline_sleep);
                        tokio::select! {
                            biased;
                            _ = self.shared.cancel_notify.notified() => {
                                return Err(DErr::new("已取消", false));
                            }
                            _ = &mut deadline_sleep => {
                                return Err(DErr::new("豆包语音识别超时", true));
                            }
                            msg = ws.next() => {
                                match msg {
                                    Some(Ok(m)) => {
                                        handle_ws_msg(m, &mut ws, &mut st, &self.on_partial).await?
                                    }
                                    Some(Err(e)) => {
                                        return Err(DErr::new(format!("豆包语音连接异常：{e}"), true))
                                    }
                                    None => return Err(DErr::new("豆包语音连接已关闭", true)),
                                }
                            }
                            _ = tokio::time::sleep(Duration::from_millis(4)) => {}
                        }
                    }
                }
            }
            if !st.finished && st.error.is_none() {
                if frames > 0 && !sent_last {
                    let audio = vec![0u8; FRAME_BYTES];
                    let payload = format!(
                        r#"{{"extra":{{"force_asr_twopass":true,"finish_audio":true}},"timestamp_ms":{}}}"#,
                        base_ts + frames as i64 * FRAME_MS
                    );
                    let msg = encode_request(
                        token,
                        "TaskRequest",
                        Some(&payload),
                        Some(&audio),
                        &rid,
                        Some(FRAME_STATE_LAST),
                    );
                    ws.send(Message::Binary(msg.into()))
                        .await
                        .map_err(|e| DErr::new(format!("发送末帧失败：{e}"), true))?;
                }
                let finish = encode_request(token, "FinishSession", None, None, &rid, None);
                ws.send(Message::Binary(finish.into()))
                    .await
                    .map_err(|e| DErr::new(format!("发送 FinishSession 失败：{e}"), true))?;
            }
            let wait_deadline = Instant::now() + self.opts.timeout.min(Duration::from_secs(20));
            while !st.finished && st.error.is_none() {
                if self.shared.cancelled.load(Ordering::Relaxed) {
                    return Err(DErr::new("已取消", false));
                }
                let now = Instant::now();
                if now >= wait_deadline {
                    return Err(DErr::new("豆包语音识别超时（等待结果）", true));
                }
                let deadline_sleep =
                    tokio::time::sleep_until(tokio::time::Instant::from_std(wait_deadline));
                tokio::pin!(deadline_sleep);
                tokio::select! {
                    biased;
                    _ = self.shared.cancel_notify.notified() => {
                        return Err(DErr::new("已取消", false));
                    }
                    _ = &mut deadline_sleep => {
                        return Err(DErr::new("豆包语音识别超时（等待结果）", true));
                    }
                    msg = ws.next() => match msg {
                        None => return Err(DErr::new("豆包语音连接已关闭", true)),
                        Some(Err(e)) => return Err(DErr::new(format!("豆包语音连接异常：{e}"), true)),
                        Some(Ok(m)) => handle_ws_msg(m, &mut ws, &mut st, &self.on_partial).await?,
                    }
                }
            }
            if let Some(e) = st.error.take() {
                return Err(e);
            }
        }
        let _ = ws.close(None).await;
        Ok(st.into_transcribed())
    }
}

async fn handle_ws_msg(
    msg: Message,
    ws: &mut WebSocketStream<MaybeTlsStream<TcpStream>>,
    st: &mut RecvState,
    on_partial: &Option<PartialFn>,
) -> Result<(), DErr> {
    match msg {
        Message::Binary(b) => {
            let r = decode_response(&b)?;
            if let Some((text, is_final)) = st.absorb(&r) {
                if let Some(cb) = on_partial {
                    cb(&text, is_final);
                }
            }
        }
        Message::Text(t) => {
            let s = t.as_str();
            if let Ok(r) = decode_response(s.as_bytes()) {
                if let Some((text, is_final)) = st.absorb(&r) {
                    if let Some(cb) = on_partial {
                        cb(&text, is_final);
                    }
                }
            }
        }
        Message::Ping(p) => {
            let _ = ws.send(Message::Pong(p)).await;
        }
        Message::Close(_) => {
            if !st.finished {
                return Err(DErr::new("豆包语音连接已关闭", true));
            }
        }
        _ => {}
    }
    Ok(())
}

async fn wait_for(
    ws: &mut WebSocketStream<MaybeTlsStream<TcpStream>>,
    st: &mut RecvState,
    shared: &Shared,
    deadline: Instant,
    want: &str,
    step: &str,
    on_partial: &Option<PartialFn>,
) -> Result<(), DErr> {
    loop {
        if let Some(e) = st.error.take() {
            return Err(e);
        }
        if shared.cancelled.load(Ordering::Relaxed) {
            return Err(DErr::new("已取消", false));
        }
        if st.finished {
            return Err(DErr::new(format!("豆包{step}失败：会话提前结束"), true));
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(DErr::new(format!("豆包{step}超时"), true));
        }
        let deadline_sleep = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline));
        tokio::pin!(deadline_sleep);
        let msg = tokio::select! {
            biased;
            _ = shared.cancel_notify.notified() => {
                return Err(DErr::new("已取消", false));
            }
            _ = &mut deadline_sleep => {
                return Err(DErr::new(format!("豆包{step}超时"), true));
            }
            msg = ws.next() => msg,
        };
        match msg {
            None => {
                return Err(DErr::new(format!("豆包{step}失败：连接已关闭"), true))
            }
            Some(Err(e)) => {
                return Err(DErr::new(format!("豆包{step}失败：{e}"), true))
            }
            Some(Ok(m)) => {
                if let Message::Binary(b) = &m {
                    if let Ok(r) = decode_response(b) {
                        if r.message_type == want {
                            // 成功响应，先处理附带信息（若有 result_json）
                            let _ = st.absorb(&r);
                            return Ok(());
                        }
                    }
                }
                handle_ws_msg(m, ws, st, on_partial).await?;
            }
        }
    }
}

// ============================================================ WAV 读取
/// 读 16 kHz / 单声道 / 16-bit PCM WAV，返回裸 PCM 字节。
pub fn read_wav_pcm(path: &Path) -> Result<Vec<u8>, String> {
    let data = fs::read(path).map_err(|e| format!("读取 WAV 失败：{e}"))?;
    if data.len() < 44 || &data[0..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        return Err("不是合法的 WAV 文件".into());
    }
    let mut fmt: Option<(u16, u16, u32, u16)> = None;
    let mut pcm: Option<Vec<u8>> = None;
    let mut off = 12usize;
    while off + 8 <= data.len() {
        let cid = &data[off..off + 4];
        let size = u32::from_le_bytes(data[off + 4..off + 8].try_into().unwrap()) as usize;
        let start = off + 8;
        let end = (start + size).min(data.len());
        let body = &data[start..end];
        if cid == b"fmt " && body.len() >= 16 {
            let audio_format = u16::from_le_bytes(body[0..2].try_into().unwrap());
            let channels = u16::from_le_bytes(body[2..4].try_into().unwrap());
            let rate = u32::from_le_bytes(body[4..8].try_into().unwrap());
            let bits = u16::from_le_bytes(body[14..16].try_into().unwrap());
            fmt = Some((audio_format, channels, rate, bits));
        } else if cid == b"data" {
            pcm = Some(body.to_vec());
        }
        off = end + (size & 1);
    }
    let (af, ch, rate, bits) = fmt.ok_or_else(|| "WAV 缺少 fmt 块".to_string())?;
    let pcm = pcm.ok_or_else(|| "WAV 缺少 data 块".to_string())?;
    if af != 1 || ch != 1 || bits != 16 {
        return Err("只支持 16-bit PCM 单声道 WAV（请先转成 16k/mono）".into());
    }
    if rate != 16000 {
        return Err(format!("采样率必须是 16000（当前 {rate}）"));
    }
    Ok(pcm)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_resp(text: &str, is_interim: bool, vad_finished: bool) -> AsrResp {
        AsrResp {
            message_type: "TaskResponse".into(),
            status_code: 0,
            status_message: String::new(),
            result_json: serde_json::json!({
                "results": [{
                    "text": text,
                    "is_interim": is_interim,
                    "is_vad_finished": vad_finished,
                }]
            })
            .to_string(),
        }
    }

    #[test]
    fn recv_state_accumulates_multiple_utterances() {
        let mut st = RecvState::new();
        assert_eq!(
            st.absorb(&mk_resp("主机座椅就是", true, false)),
            Some(("主机座椅就是".into(), false))
        );
        assert_eq!(
            st.absorb(&mk_resp("主机座椅就是左翻转。", false, true)),
            Some(("主机座椅就是左翻转。".into(), true))
        );
        // 同一 Session 内第二句开始（is_interim 重新为 true）
        assert_eq!(
            st.absorb(&mk_resp("摇", true, false)),
            Some(("主机座椅就是左翻转。摇".into(), false))
        );
        assert_eq!(
            st.absorb(&mk_resp("摇杆的作用。", false, true)),
            Some(("主机座椅就是左翻转。摇杆的作用。".into(), true))
        );
        assert_eq!(st.text(), "主机座椅就是左翻转。摇杆的作用。");
    }

    #[test]
    fn recv_state_keeps_twopass_revision_on_same_utterance() {
        let mut st = RecvState::new();
        assert_eq!(
            st.absorb(&mk_resp("今天天气很好。", false, true)),
            Some(("今天天气很好。".into(), true))
        );
        // 同句二 pass 终态修订不应重复拼接
        assert_eq!(
            st.absorb(&mk_resp("今天天气真好！", false, true)),
            Some(("今天天气真好！".into(), true))
        );
        assert_eq!(st.text(), "今天天气真好！");
    }

    #[test]
    fn recv_state_fallback_when_vad_flag_missing() {
        let mut st = RecvState::new();
        st.absorb(&mk_resp("往左翻转右翻转，对应的是。", true, false));
        assert_eq!(
            st.absorb(&mk_resp("摇", true, false)),
            Some(("往左翻转右翻转，对应的是。摇".into(), false))
        );
    }

    #[test]
    fn parse_result_json_does_not_double_ornq_two_item_results() {
        let interim = r#"{"results":[{"text":"牙牙。","is_interim":true},{"text":"牙牙","is_interim":true,"stream_asr_finish":false}]}"#;
        let p = parse_result_json(interim).unwrap();
        assert_eq!(p.text, "牙牙。");
        assert!(!p.is_final);

        let final_pkt = r#"{"results":[{"text":"雅雅宝贝快坐好。","is_interim":false,"is_vad_finished":true},{"text":"雅雅宝贝快坐好，我们讲故事。","is_interim":false,"extra":{"nonstream_result":true}}]}"#;
        let p2 = parse_result_json(final_pkt).unwrap();
        assert_eq!(p2.text, "雅雅宝贝快坐好，我们讲故事。");
        assert!(p2.is_final);
    }

    #[test]
    fn recv_state_captures_inline_deep_text_format() {
        let mut st = RecvState::new();
        let final_resp = AsrResp {
            message_type: "TaskResponse".into(),
            status_code: 0,
            status_message: String::new(),
            result_json: serde_json::json!({
                "results": [
                    {
                        "text": "嗯那个明天八点开会",
                        "is_interim": false,
                        "is_vad_finished": true,
                        "extra": {
                            "deep_text_format_event": "scene.completed",
                            "deep_text_format_data": "{\"content\":\"明天八点开会。\"}"
                        }
                    },
                    {
                        "text": "嗯那个明天八点开会",
                        "is_interim": false,
                        "extra": {"nonstream_result": true}
                    }
                ]
            })
            .to_string(),
        };
        st.absorb(&final_resp);
        let tr = st.into_transcribed();
        assert_eq!(tr.raw, "嗯那个明天八点开会");
        assert_eq!(tr.inline_organized.as_deref(), Some("明天八点开会。"));
    }

    #[test]
    fn merge_asr_params_and_context_b64_work() {
        let merged = merge_asr_params(
            r#"{"brand_words":["GPT","Claude"],"enable_global_tracking":true}"#,
            &["token".into(), "gpt".into(), "VibeMote".into()],
        );
        let v: Value = serde_json::from_str(&merged).unwrap();
        let bw: Vec<&str> = v["brand_words"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|x| x.as_str())
            .collect();
        assert_eq!(bw, vec!["GPT", "Claude", "token", "VibeMote"]);

        let b64 = build_context_b64(
            "com.android.chrome",
            &[ChatTurn {
                text: "节省token提升效率".into(),
                time_ms: 1700000000000,
            }],
            &["token".into()],
        )
        .unwrap();
        assert!(!b64.is_empty());
        assert_eq!(b64_encode(b"hello"), "aGVsbG8=");
    }
}
