//! 本地网页控制台：`http://127.0.0.1:18787`（端口被占用时顺延到 18788…）。
//!
//! 只监听回环地址，风格沿用原 Python 版 vibe-mote 的网页控制台（Radix 配色 + 侧边栏 +
//! 卡片式布局）；接口只开放本程序实际拥有的能力：状态、语音设置、悬浮标志与日志。
//! 页面本身内嵌进 exe（`include_str!`），不依赖外部资源。

use crate::config::{self, Config};
use crate::logging;
use crate::overlay::UiEvent;
use crate::remote;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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
}

pub struct Console {
    state: Arc<Mutex<Snapshot>>,
    port: u16,
}

impl Console {
    /// 绑定 127.0.0.1 端口并启动 HTTP 服务线程。返回 None 表示所有候选端口都绑定失败。
    pub fn start(cfg: &Config, tx: mpsc::Sender<UiEvent>) -> Option<Console> {
        let mut bound: Option<(TcpListener, u16)> = None;
        for offset in 0..MAX_PORT_TRIES {
            let port = BASE_PORT + offset;
            match TcpListener::bind(("127.0.0.1", port)) {
                Ok(l) => {
                    bound = Some((l, port));
                    break;
                }
                Err(_) => continue,
            }
        }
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
        }));
        let st = Arc::clone(&state);
        let active_conns = Arc::new(AtomicUsize::new(0));
        let spawn = thread::Builder::new()
            .name("console-http".into())
            .spawn(move || {
                for incoming in listener.incoming() {
                    match incoming {
                        Ok(stream) => {
                            if active_conns.fetch_add(1, Ordering::AcqRel) >= MAX_CONCURRENT_CONNS {
                                active_conns.fetch_sub(1, Ordering::AcqRel);
                                drop(stream);
                                continue;
                            }
                            let st2 = Arc::clone(&st);
                            let tx2 = tx.clone();
                            let cnt = Arc::clone(&active_conns);
                            if thread::Builder::new()
                                .name("console-conn".into())
                                .spawn(move || {
                                    let _ = handle_connection(stream, &st2, &tx2, port);
                                    cnt.fetch_sub(1, Ordering::AcqRel);
                                })
                                .is_err()
                            {
                                active_conns.fetch_sub(1, Ordering::AcqRel);
                            }
                        }
                        Err(_) => thread::sleep(Duration::from_millis(50)),
                    }
                }
            });
        if spawn.is_err() {
            logging::info("网页控制台：HTTP 线程启动失败");
            return None;
        }
        Some(Console { state, port })
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn update<F: FnOnce(&mut Snapshot)>(&self, f: F) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        f(&mut guard);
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
    host: String,
    origin: String,
    body: Vec<u8>,
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn read_request(stream: &mut TcpStream) -> Result<Request, String> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut raw = Vec::with_capacity(4096);
    let mut buf = [0u8; 4096];
    let header_end;
    loop {
        let n = stream.read(&mut buf).map_err(|e| e.to_string())?;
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
    let path = target.split('?').next().unwrap_or("/").to_string();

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
        let n = stream.read(&mut buf).map_err(|e| e.to_string())?;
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

fn write_response(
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
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn write_json(stream: &mut TcpStream, code: u16, reason: &str, value: &Value) {
    let body = value.to_string();
    write_response(
        stream,
        code,
        reason,
        "application/json; charset=utf-8",
        body.as_bytes(),
    );
}

fn bad_request(stream: &mut TcpStream, code: u16, reason: &str, msg: &str) {
    write_json(stream, code, reason, &json!({ "ok": false, "error": msg }));
}

fn send_ui(stream: &mut TcpStream, tx: &mpsc::Sender<UiEvent>, event: UiEvent) -> bool {
    match tx.send(event) {
        Ok(()) => true,
        Err(_) => {
            bad_request(stream, 503, "Service Unavailable", "主程序未响应");
            false
        }
    }
}

fn handle_connection(
    mut stream: TcpStream,
    state: &Arc<Mutex<Snapshot>>,
    tx: &mpsc::Sender<UiEvent>,
    port: u16,
) -> Result<(), String> {
    let _ = stream.set_nodelay(true);
    let req = match read_request(&mut stream) {
        Ok(r) => r,
        Err(_) => return Ok(()),
    };

    // 防 DNS rebinding / 跨站请求：只接受回环 Host；带 Origin 的请求必须也是本机页面
    let origin_ok = req.origin.is_empty()
        || req.origin == format!("http://127.0.0.1:{port}")
        || req.origin == format!("http://localhost:{port}");
    if !host_is_local(&req.host) || !origin_ok {
        bad_request(&mut stream, 403, "Forbidden", "只允许本机回环访问");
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
            );
        }
        ("GET", "/api/state") => {
            let snap = state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            let payload = json!({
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
                "logs": logging::recent_logs(),
                "version": env!("CARGO_PKG_VERSION"),
                "port": port,
                "pid": std::process::id(),
            });
            write_json(&mut stream, 200, "OK", &payload);
        }
        ("POST", "/api/config") => {
            let mut cfg: Config = match serde_json::from_slice(&req.body) {
                Ok(c) => c,
                Err(e) => {
                    bad_request(&mut stream, 400, "Bad Request", &format!("配置格式错误：{e}"));
                    return Ok(());
                }
            };
            cfg.remote_addr = cfg.remote_addr.trim().to_string();
            if !cfg.remote_addr.is_empty() && remote::parse_addr(&cfg.remote_addr).is_none() {
                bad_request(
                    &mut stream,
                    400,
                    "Bad Request",
                    "遥控器蓝牙地址格式无效（应形如 AA:BB:CC:DD:EE:FF）",
                );
                return Ok(());
            }
            cfg.app_name = cfg.app_name.trim().to_string();
            if cfg.app_name.is_empty() {
                cfg.app_name = "com.android.chrome".into();
            }
            if !cfg.gain.is_finite() {
                cfg.gain = 4.0;
            }
            cfg.gain = cfg.gain.clamp(0.5, 12.0);
            let resp = if send_ui(&mut stream, tx, UiEvent::UpdateConfig(cfg)) {
                json!({ "ok": true })
            } else {
                return Ok(());
            };
            write_json(&mut stream, 200, "OK", &resp);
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
                    );
                    return Ok(());
                }
            };
            if send_ui(&mut stream, tx, event) {
                write_json(&mut stream, 200, "OK", &json!({ "ok": true }));
            }
        }
        _ => {
            bad_request(&mut stream, 404, "Not Found", "未知接口");
        }
    }
    Ok(())
}
