//! 本地网页控制台：`http://127.0.0.1:18787`（端口被占用时顺延到 18788…）。
//!
//! 只监听回环地址，风格沿用原 Python 版 vibe-mote 的网页控制台（Radix 配色 + 侧边栏 +
//! 卡片式布局）；接口只开放本程序实际拥有的能力：状态、语音设置、悬浮标志与日志。
//! 页面本身内嵌进 exe（`include_str!`），不依赖外部资源。
//!
//! 基于 `crate::doubao::shared_runtime()` 的 `tokio::net::TcpListener` 异步运行，
//! 零额外常驻 OS 线程，支持 `log_seq` 增量日志轮询与配置保存真实回执。

use crate::config::{self, Config};
use crate::doubao::shared_runtime;
use crate::logging;
use crate::overlay::{UiEmitter, UiEvent};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{oneshot, Notify, Semaphore};
use vibemote_core::presets::AgentPreset;
use vibemote_core::protocol::{AgentStatusPayload, AGENT_STATES};

const WEB_HTML: &str = include_str!("../web/index.html");
const BASE_PORT: u16 = 18787;
const MAX_PORT_TRIES: u16 = 16;
const MAX_BODY: usize = 64 * 1024;
const HEADER_LIMIT: usize = 64 * 1024;
const MAX_CONCURRENT_CONNS: usize = 32;

/// 主线程定期更新、网页控制台轮询读取的快照。
#[derive(Clone)]
pub struct Snapshot {
    pub connected: bool,
    pub remote_msg: String,
    pub keys_ready: bool,
    pub keys_msg: String,
    pub last_key: String,
    pub active_key: String,
    /// idle | listening | polishing | error
    pub phase: String,
    pub partial: String,
    pub last_text: String,
    pub last_error: Option<String>,
    pub started_at: u64,
    pub log_path: String,
    pub config_path: String,
    pub exe_dir: String,
    pub config: Config,
    // ---- 手机遥控 / 模板管理 ----
    pub mobile_enabled: bool,
    pub mobile_port: u16,
    pub mobile_pin: String,
    pub mobile_connected: bool,
    pub mobile_client_name: String,
    pub mobile_rtt_ms: Option<u32>,
    pub mobile_tokens_count: usize,
    pub mobile_locked: bool,
    /// 当前手机连接方式：`"ws"` | `"bt_spp"` | `""`。
    pub mobile_transport: String,
    pub bt_server_ready: bool,
    pub bt_server_msg: String,
    pub mobile_auto_follow: bool,
    pub active_preset: String,
    pub presets: Vec<AgentPreset>,
    /// 当前缓存的 Agent / Harness 状态（GET /api/agent/status 直接返回）。
    pub agent_status: Option<AgentStatusPayload>,
}

pub struct Console {
    state: Arc<Mutex<Snapshot>>,
    port: u16,
    stop: Arc<Notify>,
}

impl Console {
    /// 绑定 127.0.0.1 端口并在共享 Tokio 运行时上启动异步 HTTP 服务。
    /// 返回 None 表示所有候选端口都绑定失败。
    pub fn start(cfg: &Config, on_ui: UiEmitter) -> Option<Console> {
        let rt = shared_runtime();
        let bound: Option<(TcpListener, u16)> = rt.block_on(async {
            for offset in 0..MAX_PORT_TRIES {
                let port = BASE_PORT + offset;
                if let Ok(l) = TcpListener::bind(("127.0.0.1", port)).await {
                    return Some((l, port));
                }
            }
            None
        });
        let (listener, port) = match bound {
            Some(x) => x,
            None => {
                logging::info("网页控制台：18787-18802 端口全部被占用，控制台未启动");
                return None;
            }
        };
        let started_at = unix_secs();
        let state = Arc::new(Mutex::new(Snapshot {
            connected: false,
            remote_msg: String::new(),
            keys_ready: false,
            keys_msg: String::new(),
            last_key: String::new(),
            active_key: String::new(),
            phase: "idle".into(),
            partial: String::new(),
            last_text: String::new(),
            last_error: None,
            started_at,
            log_path: config::log_path().display().to_string(),
            config_path: config::config_path().display().to_string(),
            exe_dir: config::exe_dir().display().to_string(),
            config: cfg.clone(),
            mobile_enabled: cfg.mobile_enabled,
            mobile_port: cfg.mobile_port,
            mobile_pin: cfg.mobile_pin.clone(),
            mobile_connected: false,
            mobile_client_name: String::new(),
            mobile_rtt_ms: None,
            mobile_tokens_count: cfg.mobile_tokens.len(),
            mobile_locked: false,
            mobile_transport: String::new(),
            bt_server_ready: false,
            bt_server_msg: "蓝牙 SPP 服务未启动".into(),
            mobile_auto_follow: cfg.auto_follow_preset,
            active_preset: cfg.active_preset.clone(),
            presets: vibemote_core::presets::builtin_presets(),
            agent_status: None,
        }));
        let stop = Arc::new(Notify::new());
        let st = Arc::clone(&state);
        let stop_rx = Arc::clone(&stop);
        let sem = Arc::new(Semaphore::new(MAX_CONCURRENT_CONNS));

        rt.spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = stop_rx.notified() => break,
                    res = listener.accept() => {
                        match res {
                            Ok((stream, _peer)) => {
                                let Ok(permit) = Arc::clone(&sem).try_acquire_owned() else {
                                    drop(stream);
                                    continue;
                                };
                                let st2 = Arc::clone(&st);
                                let ui2 = Arc::clone(&on_ui);
                                tokio::spawn(async move {
                                    let _permit = permit;
                                    let _ = handle_connection(stream, &st2, &ui2, port).await;
                                });
                            }
                            Err(_) => {
                                tokio::time::sleep(Duration::from_millis(50)).await;
                            }
                        }
                    }
                }
            }
        });

        Some(Console { state, port, stop })
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn stop(&self) {
        self.stop.notify_one();
    }

    pub fn update<F: FnOnce(&mut Snapshot)>(&self, f: F) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        f(&mut guard);
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        self.stop();
    }
}

fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

struct Request {
    method: String,
    path: String,
    query: String,
    host: String,
    origin: String,
    body: Vec<u8>,
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn parse_query_u64(query: &str, key: &str) -> Option<u64> {
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return v.parse::<u64>().ok();
            }
        }
    }
    None
}

async fn read_request(stream: &mut TcpStream) -> Result<Request, String> {
    let mut raw = Vec::with_capacity(4096);
    let mut buf = [0u8; 4096];
    let header_end;
    loop {
        let n = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buf))
            .await
            .map_err(|_| "read timeout".to_string())?
            .map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("empty request".into());
        }
        raw.extend_from_slice(&buf[..n]);
        if let Some(pos) = find_bytes(&raw, b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
        if raw.len() > HEADER_LIMIT {
            return Err("request header too large".into());
        }
    }

    let head = String::from_utf8_lossy(&raw[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let first = lines.next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("").to_ascii_uppercase();
    let target = parts.next().unwrap_or("/").to_string();
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (target, String::new()),
    };

    let mut content_length = 0usize;
    let mut host = String::new();
    let mut origin = String::new();
    for line in lines {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim().to_string();
        match key.as_str() {
            "content-length" => content_length = value.parse().unwrap_or(0),
            "host" => host = value,
            "origin" => origin = value,
            _ => {}
        }
    }
    if content_length > MAX_BODY {
        return Err("request body too large".into());
    }
    let mut body = raw[header_end..].to_vec();
    while body.len() < content_length {
        let n = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buf))
            .await
            .map_err(|_| "read body timeout".to_string())?
            .map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&buf[..n]);
        if body.len() > MAX_BODY {
            return Err("request body too large".into());
        }
    }
    body.truncate(content_length);
    Ok(Request {
        method,
        path,
        query,
        host,
        origin,
        body,
    })
}

fn host_is_local(host: &str) -> bool {
    let h = host.trim().to_ascii_lowercase();
    let name = h.split(':').next().unwrap_or("");
    name == "127.0.0.1" || name == "localhost"
}

async fn write_response(
    stream: &mut TcpStream,
    code: u16,
    reason: &str,
    content_type: &str,
    body: &[u8],
) {
    let head = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(body).await;
    let _ = stream.flush().await;
}

async fn write_json(stream: &mut TcpStream, code: u16, reason: &str, value: &Value) {
    let body = value.to_string();
    write_response(
        stream,
        code,
        reason,
        "application/json; charset=utf-8",
        body.as_bytes(),
    )
    .await;
}

async fn bad_request(stream: &mut TcpStream, code: u16, reason: &str, msg: &str) {
    write_json(stream, code, reason, &json!({ "ok": false, "error": msg })).await;
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 解析 POST /api/agent/status 的入参：完整载荷或极简 `{"state":"...","summary":"..."}` 均可。
fn parse_agent_status_body(body: &[u8]) -> Result<AgentStatusPayload, String> {
    let value: Value =
        serde_json::from_slice(body).map_err(|e| format!("Agent 状态 JSON 解析失败：{e}"))?;
    if !value.is_object() {
        return Err("Agent 状态必须是 JSON 对象".into());
    }
    let state = value
        .get("state")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    if state.is_empty() {
        return Err("缺少 state".into());
    }
    if !AGENT_STATES.contains(&state.as_str()) {
        return Err(format!(
            "未知 state「{state}」（允许：{}）",
            AGENT_STATES.join(" / ")
        ));
    }
    let mut st: AgentStatusPayload =
        serde_json::from_value(value).map_err(|e| format!("Agent 状态字段格式错误：{e}"))?;
    st.normalize(now_ms());
    Ok(st)
}

async fn handle_connection(
    mut stream: TcpStream,
    state: &Arc<Mutex<Snapshot>>,
    on_ui: &UiEmitter,
    port: u16,
) -> Result<(), String> {
    let _ = stream.set_nodelay(true);
    let req = match read_request(&mut stream).await {
        Ok(r) => r,
        Err(_) => return Ok(()),
    };

    // 防 DNS rebinding / 跨站请求：只接受回环 Host；带 Origin 的请求必须也是本机页面
    let origin_ok = req.origin.is_empty()
        || req.origin == format!("http://127.0.0.1:{port}")
        || req.origin == format!("http://localhost:{port}");
    if !host_is_local(&req.host) || !origin_ok {
        bad_request(&mut stream, 403, "Forbidden", "只允许本机回环访问").await;
        return Ok(());
    }

    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/") | ("GET", "/index.html") => {
            write_response(
                &mut stream,
                200,
                "OK",
                "text/html; charset=utf-8",
                WEB_HTML.as_bytes(),
            )
            .await;
        }
        ("GET", "/api/state") => {
            let snap = state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            let client_seq = parse_query_u64(&req.query, "log_seq");
            let (cur_seq, maybe_logs) = logging::recent_logs_since(client_seq);
            let mut payload = json!({
                "connected": snap.connected,
                "remote_msg": snap.remote_msg,
                "keys_ready": snap.keys_ready,
                "keys_msg": snap.keys_msg,
                "last_key": snap.last_key,
                "active_key": snap.active_key,
                "phase": snap.phase,
                "partial": snap.partial,
                "last_text": snap.last_text,
                "last_error": snap.last_error,
                "started_at": snap.started_at,
                "log_path": snap.log_path,
                "config_path": snap.config_path,
                "exe_dir": snap.exe_dir,
                "config": snap.config.clone(),
                "log_seq": cur_seq,
                "logs_unchanged": maybe_logs.is_none(),
                "version": env!("CARGO_PKG_VERSION"),
                "port": port,
                "pid": std::process::id(),
                "agent_status": snap.agent_status,
                "bt_server_enabled": snap.config.bt_server_enabled,
                "bt_server_ready": snap.bt_server_ready,
                "bt_server_msg": snap.bt_server_msg,
                "mobile_transport": snap.mobile_transport,
                "mobile_connected": snap.mobile_connected,
                "mobile_client_name": snap.mobile_client_name,
            });
            if let Some(logs) = maybe_logs {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("logs".into(), json!(logs));
                }
            }
            write_json(&mut stream, 200, "OK", &payload).await;
        }
        ("GET", "/api/agent/status") => {
            let cached = state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .agent_status
                .clone();
            match cached {
                Some(st) => write_json(&mut stream, 200, "OK", &json!(st)).await,
                None => write_json(&mut stream, 200, "OK", &Value::Null).await,
            }
        }
        ("POST", "/api/agent/status") => {
            match parse_agent_status_body(&req.body) {
                Ok(st) => {
                    let echo = json!(st);
                    on_ui(UiEvent::AgentStatusPush(st));
                    write_json(
                        &mut stream,
                        200,
                        "OK",
                        &json!({ "ok": true, "status": echo }),
                    )
                    .await;
                }
                Err(e) => {
                    bad_request(&mut stream, 400, "Bad Request", &e).await;
                }
            }
        }
        ("DELETE", "/api/agent/status") => {
            on_ui(UiEvent::AgentStatusClear);
            write_json(&mut stream, 200, "OK", &json!({ "ok": true })).await;
        }
        ("POST", "/api/config") => {
            let mut cfg: Config = match serde_json::from_slice(&req.body) {
                Ok(c) => c,
                Err(e) => {
                    bad_request(
                        &mut stream,
                        400,
                        "Bad Request",
                        &format!("配置格式错误：{e}"),
                    )
                    .await;
                    return Ok(());
                }
            };
            if let Err(msg) = cfg.sanitize() {
                bad_request(&mut stream, 400, "Bad Request", &msg).await;
                return Ok(());
            }
            let (reply_tx, reply_rx) = oneshot::channel::<Result<(), String>>();
            on_ui(UiEvent::UpdateConfig {
                cfg,
                reply: Some(reply_tx),
            });
            match tokio::time::timeout(Duration::from_secs(2), reply_rx).await {
                Ok(Ok(Ok(()))) => {
                    write_json(&mut stream, 200, "OK", &json!({ "ok": true })).await;
                }
                Ok(Ok(Err(e))) => {
                    bad_request(&mut stream, 500, "Internal Server Error", &e).await;
                }
                Ok(Err(_)) | Err(_) => {
                    bad_request(
                        &mut stream,
                        500,
                        "Internal Server Error",
                        "保存配置超时或主程序未响应",
                    )
                    .await;
                }
            }
        }
        ("POST", "/api/action") => {
            let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
            let action = body.get("action").and_then(|v| v.as_str()).unwrap_or("");
            let event = match action {
                "cancel" => UiEvent::CancelSession,
                "toggle_polish" => UiEvent::TogglePolish,
                "open_log" => UiEvent::OpenLog,
                "open_config" => UiEvent::OpenConfig,
                other => {
                    bad_request(
                        &mut stream,
                        400,
                        "Bad Request",
                        &format!("未知操作：{other}"),
                    )
                    .await;
                    return Ok(());
                }
            };
            on_ui(event);
            write_json(&mut stream, 200, "OK", &json!({ "ok": true })).await;
        }
        ("GET", "/api/mobile/info") => {
            let snap = state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            let addrs = crate::server::local_ipv4_addrs();
            let payload = json!({
                "enabled": snap.mobile_enabled,
                "port": snap.mobile_port,
                "ws_port": snap.mobile_port,
                "addrs": addrs,
                "pin": snap.mobile_pin,
                "connected": snap.mobile_connected,
                "client_name": snap.mobile_client_name,
                "rtt_ms": snap.mobile_rtt_ms,
                "auto_follow": snap.mobile_auto_follow,
                "locked": snap.mobile_locked,
                "active_preset": snap.active_preset,
                "presets": snap.presets,
                "tokens_count": snap.mobile_tokens_count,
                "usb_host": "127.0.0.1",
                "usb_port": 18788,
                "usb_command": "adb reverse tcp:18788 tcp:18788",
                "bt_server_enabled": snap.config.bt_server_enabled,
                "bt_server_ready": snap.bt_server_ready,
                "bt_server_msg": snap.bt_server_msg,
                "mobile_transport": snap.mobile_transport,
                "version": env!("CARGO_PKG_VERSION"),
            });
            write_json(&mut stream, 200, "OK", &payload).await;
        }
        ("POST", "/api/mobile/refresh_pin") => {
            let (reply_tx, reply_rx) = oneshot::channel::<Result<String, String>>();
            on_ui(UiEvent::MobileRefreshPin {
                reply: Some(reply_tx),
            });
            match tokio::time::timeout(Duration::from_secs(2), reply_rx).await {
                Ok(Ok(Ok(pin))) => {
                    write_json(&mut stream, 200, "OK", &json!({ "ok": true, "pin": pin }))
                        .await;
                }
                Ok(Ok(Err(e))) => {
                    bad_request(&mut stream, 400, "Bad Request", &e).await;
                }
                Ok(Err(_)) | Err(_) => {
                    bad_request(
                        &mut stream,
                        500,
                        "Internal Server Error",
                        "刷新配对码超时或主程序未响应",
                    )
                    .await;
                }
            }
        }
        ("POST", "/api/mobile/revoke_tokens") => {
            let (reply_tx, reply_rx) = oneshot::channel::<Result<(), String>>();
            on_ui(UiEvent::MobileRevokeTokens {
                reply: Some(reply_tx),
            });
            match tokio::time::timeout(Duration::from_secs(2), reply_rx).await {
                Ok(Ok(Ok(()))) => {
                    write_json(&mut stream, 200, "OK", &json!({ "ok": true })).await;
                }
                Ok(Ok(Err(e))) => {
                    bad_request(&mut stream, 400, "Bad Request", &e).await;
                }
                Ok(Err(_)) | Err(_) => {
                    bad_request(
                        &mut stream,
                        500,
                        "Internal Server Error",
                        "清空已授权设备超时或主程序未响应",
                    )
                    .await;
                }
            }
        }
        ("POST", "/api/presets/select") => {
            let body: Value = match serde_json::from_slice(&req.body) {
                Ok(v) => v,
                Err(e) => {
                    bad_request(&mut stream, 400, "Bad Request", &format!("请求格式错误：{e}"))
                        .await;
                    return Ok(());
                }
            };
            let preset_id = body
                .get("preset_id")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            if preset_id.is_empty() {
                bad_request(&mut stream, 400, "Bad Request", "缺少 preset_id").await;
                return Ok(());
            }
            let (reply_tx, reply_rx) = oneshot::channel::<Result<(), String>>();
            on_ui(UiEvent::PresetSelect {
                preset_id,
                reply: Some(reply_tx),
            });
            match tokio::time::timeout(Duration::from_secs(2), reply_rx).await {
                Ok(Ok(Ok(()))) => {
                    write_json(&mut stream, 200, "OK", &json!({ "ok": true })).await;
                }
                Ok(Ok(Err(e))) => {
                    bad_request(&mut stream, 400, "Bad Request", &e).await;
                }
                Ok(Err(_)) | Err(_) => {
                    bad_request(
                        &mut stream,
                        500,
                        "Internal Server Error",
                        "切换模板超时或主程序未响应",
                    )
                    .await;
                }
            }
        }
        ("POST", "/api/presets/reset") => {
            let (reply_tx, reply_rx) = oneshot::channel::<Result<(), String>>();
            on_ui(UiEvent::PresetsReset {
                reply: Some(reply_tx),
            });
            match tokio::time::timeout(Duration::from_secs(2), reply_rx).await {
                Ok(Ok(Ok(()))) => {
                    write_json(&mut stream, 200, "OK", &json!({ "ok": true })).await;
                }
                Ok(Ok(Err(e))) => {
                    bad_request(&mut stream, 400, "Bad Request", &e).await;
                }
                Ok(Err(_)) | Err(_) => {
                    bad_request(
                        &mut stream,
                        500,
                        "Internal Server Error",
                        "重置模板超时或主程序未响应",
                    )
                    .await;
                }
            }
        }
        _ => {
            bad_request(&mut stream, 404, "Not Found", "未知接口").await;
        }
    }
    Ok(())
}
