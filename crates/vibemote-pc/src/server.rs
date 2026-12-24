//! PC 上位机手机服务端：
//! - `0.0.0.0:<mobile_port>`（默认 18788，被占用时顺延）WebSocket 明文 `ws://` 服务；
//! - 首条 `Hello` 5 秒超时鉴权：持久 Token 或 6 位 PIN（PIN 首次通过即签发并持久化新 Token）；
//! - 有界 PCM 音频队列：弱网突发积压时丢弃过期旧帧，保证实时低延迟；
//! - `0.0.0.0:18789` UDP 自动发现（收到 `VIBEMOTE_DISCOVER_V1` 单播回复 `DiscoverReply`，不暴露 PIN/Token）。
//!
//! 复用 `doubao::shared_runtime()`，与本地网页控制台共享同一个 Tokio 运行时。

use std::collections::VecDeque;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio_tungstenite::tungstenite::Message;

use vibemote_core::presets::{fixed_actions, AgentPreset};
use vibemote_core::protocol::{
    ClientMsg, DiscoverReply, ServerMsg, DISCOVER_PORT, DISCOVER_REQUEST, PROTOCOL_VERSION,
};

use crate::doubao::shared_runtime;
use crate::logging;

/// 首条 Hello 鉴权超时。
const HELLO_TIMEOUT: Duration = Duration::from_secs(5);
/// 端口被占用时的顺延尝试次数。
const MAX_PORT_TRIES: u16 = 16;
/// 手机音频有界队列容量（帧）；满时丢弃队首最旧帧。
pub(crate) const AUDIO_QUEUE_CAP: usize = 32;

/// 手机服务端 -> 主线程 `DaemonState` 的事件。
#[derive(Debug, Clone)]
pub enum MobileEvent {
    Connected {
        id: u64,
        device_name: String,
        client_version: String,
        addr: String,
        /// `"ws"`（WiFi / USB WebSocket）或 `"bt_spp"`（蓝牙串口）。
        transport: String,
    },
    Rejected {
        addr: String,
        reason: String,
    },
    Disconnected {
        id: u64,
        device_name: String,
    },
    Message {
        id: u64,
        msg: ClientMsg,
    },
    Audio {
        id: u64,
        pcm: Vec<u8>,
    },
    TokenIssued {
        token: String,
    },
}

/// 连接建立 / 模板变更时随 `Welcome` 下发给手机的快照。
#[derive(Clone, Debug)]
pub struct WelcomeContext {
    pub server_version: String,
    pub host_name: String,
    pub active_preset: String,
    pub auto_follow: bool,
    pub presets: Vec<AgentPreset>,
    pub fixed_actions: Vec<vibemote_core::presets::ActionButton>,
    pub agent_status: Option<vibemote_core::protocol::AgentStatusPayload>,
}

impl WelcomeContext {
    pub fn new(active_preset: impl Into<String>, auto_follow: bool, presets: Vec<AgentPreset>) -> Self {
        Self {
            server_version: env!("CARGO_PKG_VERSION").into(),
            host_name: host_name(),
            active_preset: active_preset.into(),
            auto_follow,
            presets,
            fixed_actions: fixed_actions(),
            agent_status: None,
        }
    }
}

/// 本机主机名（Windows `COMPUTERNAME`）。
pub fn host_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "VibeMote-PC".to_string())
}

/// 枚举本机局域网 IPv4 地址（UDP connect 路由探测，不发包）。
pub fn local_ipv4_addrs() -> Vec<String> {
    let mut out = Vec::new();
    for target in ["8.8.8.8:80", "192.168.1.1:80", "10.0.0.1:80"] {
        if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
            if sock.connect(target).is_ok() {
                if let Ok(addr) = sock.local_addr() {
                    if let IpAddr::V4(v4) = addr.ip() {
                        // 只返回局域网私网地址：排除 Clash TUN fake-ip（198.18.0.0/15）等虚拟接口
                        if v4.is_private() && !v4.is_loopback() && !v4.is_unspecified() {
                            let s = v4.to_string();
                            if !out.contains(&s) {
                                out.push(s);
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

pub(crate) struct AuthState {
    pub(crate) pin: String,
    pub(crate) tokens: Vec<String>,
}

pub(crate) struct ClientConn {
    pub(crate) id: u64,
    pub(crate) device_name: String,
    pub(crate) tx: tokio::sync::mpsc::UnboundedSender<ServerMsg>,
}

/// WebSocket 与蓝牙 SPP 共用的一套鉴权 / 单活跃客户端 / Welcome / 事件回调状态。
pub(crate) struct Shared {
    pub(crate) auth: Mutex<AuthState>,
    pub(crate) welcome: Mutex<WelcomeContext>,
    pub(crate) client: Mutex<Option<ClientConn>>,
    pub(crate) next_id: AtomicU64,
    pub(crate) on_event: Arc<dyn Fn(MobileEvent) + Send + Sync>,
}

impl Shared {
    pub(crate) fn new(
        pin: String,
        tokens: Vec<String>,
        context: WelcomeContext,
        on_event: Arc<dyn Fn(MobileEvent) + Send + Sync>,
    ) -> Arc<Shared> {
        Arc::new(Shared {
            auth: Mutex::new(AuthState {
                pin: pin.trim().to_string(),
                tokens: tokens
                    .into_iter()
                    .map(|t| t.trim().to_string())
                    .filter(|t| !t.is_empty())
                    .take(16)
                    .collect(),
            }),
            welcome: Mutex::new(context),
            client: Mutex::new(None),
            next_id: AtomicU64::new(1),
            on_event,
        })
    }

    pub(crate) fn emit(&self, ev: MobileEvent) {
        (self.on_event)(ev);
    }

    pub(crate) fn welcome_snapshot(&self) -> WelcomeContext {
        self.welcome
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// 按当前 Welcome 快照组装 `Welcome` 消息（WS / 蓝牙 SPP 共用）。
    pub(crate) fn welcome_message(&self, token: String) -> ServerMsg {
        let ctx = self.welcome_snapshot();
        ServerMsg::Welcome {
            server_version: ctx.server_version,
            host_name: ctx.host_name,
            token,
            active_preset: ctx.active_preset,
            auto_follow: ctx.auto_follow,
            presets: ctx.presets,
            fixed_actions: ctx.fixed_actions,
            agent_status: ctx.agent_status,
        }
    }

    /// 注册为当前唯一活跃手机客户端（平滑替换旧连接：旧连接的发送端被释放后退出）。
    pub(crate) fn register_client(
        &self,
        id: u64,
        device_name: String,
        tx: tokio::sync::mpsc::UnboundedSender<ServerMsg>,
    ) {
        let mut slot = self.client.lock().unwrap_or_else(|p| p.into_inner());
        *slot = Some(ClientConn {
            id,
            device_name,
            tx,
        });
    }

    pub(crate) fn broadcast(&self, msg: &ServerMsg) -> bool {
        let tx = self
            .client
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .map(|c| c.tx.clone());
        match tx {
            Some(tx) => tx.send(msg.clone()).is_ok(),
            None => false,
        }
    }

    /// 仅当 `id` 仍是当前活跃客户端时向其发送一条消息；已被新连接抢占或已断开时返回 `false`。
    pub(crate) fn send_if_current(&self, id: u64, msg: ServerMsg) -> bool {
        let tx = self
            .client
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .filter(|c| c.id == id)
            .map(|c| c.tx.clone());
        match tx {
            Some(tx) => tx.send(msg).is_ok(),
            None => false,
        }
    }

    pub(crate) fn clear_client_if(&self, id: u64) {
        let mut g = self.client.lock().unwrap_or_else(|p| p.into_inner());
        if g.as_ref().map(|c| c.id == id).unwrap_or(false) {
            *g = None;
        }
    }
}

pub(crate) enum AuthOutcome {
    Ok {
        token: String,
        issued: Option<String>,
    },
    Err(String),
}

impl Shared {
    pub(crate) fn authenticate(&self, token: &str, pin: &str) -> AuthOutcome {
        let token = token.trim();
        let pin = pin.trim();
        let mut auth = self.auth.lock().unwrap_or_else(|p| p.into_inner());
        if !token.is_empty() && auth.tokens.iter().any(|t| t == token) {
            return AuthOutcome::Ok {
                token: token.to_string(),
                issued: None,
            };
        }
        if !pin.is_empty() && !auth.pin.is_empty() && pin == auth.pin {
            let new_token = uuid::Uuid::new_v4().to_string();
            auth.tokens.push(new_token.clone());
            if auth.tokens.len() > 16 {
                let drop_n = auth.tokens.len() - 16;
                auth.tokens.drain(..drop_n);
            }
            return AuthOutcome::Ok {
                token: new_token.clone(),
                issued: Some(new_token),
            };
        }
        AuthOutcome::Err("配对码或令牌无效".into())
    }
}

/// 可跨线程 clone 的下行推送 / 状态查询接口。
#[derive(Clone)]
pub struct MobileBroadcaster {
    shared: Arc<Shared>,
}

impl MobileBroadcaster {
    pub(crate) fn from_shared(shared: Arc<Shared>) -> Self {
        MobileBroadcaster { shared }
    }

    /// 向当前已鉴权手机推送一条服务端消息。
    pub fn send(&self, msg: ServerMsg) -> bool {
        self.shared.broadcast(&msg)
    }

    pub fn send_state(
        &self,
        phase: &str,
        partial: &str,
        final_text: &str,
        error: Option<String>,
        level: f32,
    ) -> bool {
        self.send(ServerMsg::State {
            phase: phase.to_string(),
            partial: partial.to_string(),
            final_text: final_text.to_string(),
            error,
            level,
        })
    }

    pub fn is_connected(&self) -> bool {
        self.shared
            .client
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_some()
    }

    pub fn connected_name(&self) -> Option<String> {
        self.shared
            .client
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .map(|c| c.device_name.clone())
    }

    /// 更新 Welcome 快照（当前模板 / 自动跟随 / 预设列表变化时调用）。
    pub fn update_welcome(&self, ctx: WelcomeContext) {
        *self
            .shared
            .welcome
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = ctx;
    }

    /// 同步鉴权配置（刷新配对码 / 清空 Token 后由主线程调用）。
    pub fn set_auth(&self, pin: String, tokens: Vec<String>) {
        let mut auth = self.shared.auth.lock().unwrap_or_else(|p| p.into_inner());
        auth.pin = pin;
        auth.tokens = tokens;
    }

    /// 断开当前手机连接（清空 Token 时调用）。
    pub fn disconnect_client(&self) {
        let old = self
            .shared
            .client
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        drop(old);
    }
}

/// 运行中的手机服务端（Drop 时自动停止监听与 UDP 发现）。
pub struct MobileServer {
    pub port: u16,
    pub broadcaster: MobileBroadcaster,
    stop: Arc<Notify>,
    discovery_stop: Arc<AtomicBool>,
    discovery_handle: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for MobileServer {
    fn drop(&mut self) {
        self.stop();
    }
}

impl MobileServer {
    /// 在 `0.0.0.0:<base_port>` 上启动 WebSocket 服务与 UDP 自动发现。
    /// 返回 `None` 表示所有候选端口都绑定失败。
    pub fn start(
        base_port: u16,
        pin: String,
        tokens: Vec<String>,
        context: WelcomeContext,
        on_event: Arc<dyn Fn(MobileEvent) + Send + Sync>,
    ) -> Option<MobileServer> {
        let shared = Shared::new(pin, tokens, context, on_event);
        Self::start_with_shared(shared, base_port)
    }

    /// 使用外部共享状态启动 WebSocket 服务（蓝牙 SPP 服务端共用同一份 `Shared`）。
    pub fn start_with_shared(shared: Arc<Shared>, base_port: u16) -> Option<MobileServer> {
        let rt = shared_runtime();
        let start_port = if base_port == 0 { 18788 } else { base_port };
        let bound: Option<(TcpListener, u16)> = rt.block_on(async {
            for offset in 0..MAX_PORT_TRIES {
                let Some(port) = start_port.checked_add(offset) else {
                    break;
                };
                match TcpListener::bind(("0.0.0.0", port)).await {
                    Ok(listener) => return Some((listener, port)),
                    Err(e) => {
                        logging::info(&format!("手机服务端：端口 {port} 绑定失败（{e}）"));
                    }
                }
            }
            None
        });
        let (listener, port) = match bound {
            Some(x) => x,
            None => {
                logging::info("手机服务端：候选端口全部被占用，未启动");
                return None;
            }
        };

        let stop = Arc::new(Notify::new());
        let stop_rx = Arc::clone(&stop);
        let sh = Arc::clone(&shared);
        rt.spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = stop_rx.notified() => break,
                    res = listener.accept() => match res {
                        Ok((stream, addr)) => {
                            let sh2 = Arc::clone(&sh);
                            tokio::spawn(async move {
                                handle_connection(stream, addr, sh2).await;
                            });
                        }
                        Err(_) => {
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                    }
                }
            }
        });

        // UDP 自动发现：绑定失败仅记日志，不影响 WS 主服务
        let discovery_stop = Arc::new(AtomicBool::new(false));
        let discovery_handle = spawn_discovery(Arc::clone(&shared), port, Arc::clone(&discovery_stop));

        Some(MobileServer {
            port,
            broadcaster: MobileBroadcaster { shared },
            stop,
            discovery_stop,
            discovery_handle: Mutex::new(discovery_handle),
        })
    }

    pub fn stop(&self) {
        self.stop.notify_one();
        self.discovery_stop.store(true, Ordering::SeqCst);
        if let Ok(mut g) = self.discovery_handle.lock() {
            if let Some(h) = g.take() {
                let _ = h.join();
            }
        }
    }
}

fn spawn_discovery(
    shared: Arc<Shared>,
    ws_port: u16,
    stop: Arc<AtomicBool>,
) -> Option<JoinHandle<()>> {
    let sock = match UdpSocket::bind(("0.0.0.0", DISCOVER_PORT)) {
        Ok(s) => s,
        Err(e) => {
            logging::info(&format!(
                "UDP 自动发现：端口 {DISCOVER_PORT} 绑定失败（{e}），仅 WS 主服务可用"
            ));
            return None;
        }
    };
    let _ = sock.set_read_timeout(Some(Duration::from_millis(400)));
    thread::Builder::new()
        .name("vibemote-discovery".into())
        .spawn(move || {
            let mut buf = [0u8; 512];
            while !stop.load(Ordering::Relaxed) {
                match sock.recv_from(&mut buf) {
                    Ok((n, src)) => {
                        if buf[..n].trim_ascii() == DISCOVER_REQUEST {
                            let ctx = shared.welcome_snapshot();
                            let reply = DiscoverReply {
                                protocol_version: PROTOCOL_VERSION,
                                server_version: ctx.server_version,
                                host_name: ctx.host_name,
                                ws_port,
                                active_preset: Some(ctx.active_preset),
                            };
                            if let Ok(json) = serde_json::to_vec(&reply) {
                                let _ = sock.send_to(&json, src);
                            }
                        }
                    }
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) => {}
                    Err(_) => thread::sleep(Duration::from_millis(200)),
                }
            }
        })
        .ok()
}

/// 有界音频队列：满时优先丢弃队首最旧的 PCM 帧（WS 与蓝牙 SPP 共用）。
pub(crate) struct AudioQueue {
    inner: Mutex<VecDeque<Vec<u8>>>,
    notify: Notify,
}

impl AudioQueue {
    pub(crate) fn new(cap: usize) -> Self {
        Self {
            inner: Mutex::new(VecDeque::with_capacity(cap)),
            notify: Notify::new(),
        }
    }

    pub(crate) fn push_drop_oldest(&self, pcm: Vec<u8>, cap: usize) {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        while g.len() >= cap.max(1) {
            g.pop_front();
        }
        g.push_back(pcm);
        drop(g);
        self.notify.notify_one();
    }

    pub(crate) async fn pop(&self) -> Vec<u8> {
        loop {
            if let Some(v) = self
                .inner
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .pop_front()
            {
                return v;
            }
            self.notify.notified().await;
        }
    }
}

async fn send_server_msg(
    sink: &mut futures_util::stream::SplitSink<
        tokio_tungstenite::WebSocketStream<TcpStream>,
        Message,
    >,
    msg: &ServerMsg,
) -> bool {
    sink.send(Message::Text(msg.to_json().into())).await.is_ok()
}

async fn handle_connection(stream: TcpStream, addr: SocketAddr, shared: Arc<Shared>) {
    let addr_s = addr.to_string();
    let _ = stream.set_nodelay(true);
    let ws = match tokio::time::timeout(HELLO_TIMEOUT, tokio_tungstenite::accept_async(stream)).await
    {
        Ok(Ok(ws)) => ws,
        _ => return,
    };
    let (mut sink, mut stream) = ws.split();

    // ---- 首条消息必须是 ClientMsg::Hello（5 秒超时）----
    let first = tokio::time::timeout(HELLO_TIMEOUT, async {
        while let Some(item) = stream.next().await {
            match item {
                Ok(Message::Text(txt)) => {
                    return Some(ClientMsg::from_json(txt.as_str()));
                }
                Ok(Message::Binary(_)) => return None,
                Ok(Message::Close(_)) => return None,
                Ok(_) => continue,
                Err(_) => return None,
            }
        }
        None
    })
    .await;

    let (device_name, client_version, token, pin) = match first {
        Ok(Some(Ok(ClientMsg::Hello {
            device_name,
            client_version,
            token,
            pin,
        }))) => (device_name, client_version, token, pin),
        _ => {
            let msg = ServerMsg::AuthError {
                message: "首条消息必须为 Hello（5 秒内完成）".into(),
            };
            let _ = send_server_msg(&mut sink, &msg).await;
            let _ = sink.close().await;
            shared.emit(MobileEvent::Rejected {
                addr: addr_s,
                reason: "缺少 Hello".into(),
            });
            return;
        }
    };

    let (token, issued) = match shared.authenticate(&token, &pin) {
        AuthOutcome::Ok { token, issued } => (token, issued),
        AuthOutcome::Err(reason) => {
            let msg = ServerMsg::AuthError {
                message: reason.clone(),
            };
            let _ = send_server_msg(&mut sink, &msg).await;
            let _ = sink.close().await;
            logging::info(&format!("手机服务端：来自 {addr_s} 的鉴权失败（{reason}）"));
            shared.emit(MobileEvent::Rejected {
                addr: addr_s,
                reason,
            });
            return;
        }
    };
    if let Some(t) = issued {
        shared.emit(MobileEvent::TokenIssued { token: t });
    }

    let id = shared.next_id.fetch_add(1, Ordering::SeqCst);
    let device_name = {
        let trimmed = device_name.trim();
        if trimmed.is_empty() {
            "Android".to_string()
        } else {
            trimmed.chars().take(48).collect()
        }
    };
    let client_version = client_version.trim().chars().take(32).collect::<String>();

    // ---- 注册为当前客户端：平滑替换旧连接 ----
    let (out_tx, mut out_rx) = tokio::sync::mpsc::unbounded_channel::<ServerMsg>();
    shared.register_client(id, device_name.clone(), out_tx);

    // 客户端已被新连接替换 / 主动断开时关闭发送端，由对端事件循环感知
    let welcome = shared.welcome_message(token);
    if !send_server_msg(&mut sink, &welcome).await {
        shared.clear_client_if(id);
        return;
    }
    shared.emit(MobileEvent::Connected {
        id,
        device_name: device_name.clone(),
        client_version,
        addr: addr_s,
        transport: "ws".into(),
    });

    // ---- 有界音频队列 + 独立转发任务（弱网积压丢弃旧帧）----
    let queue = Arc::new(AudioQueue::new(AUDIO_QUEUE_CAP));
    let q2 = Arc::clone(&queue);
    let sh_audio = Arc::clone(&shared);
    let drain = shared_runtime().spawn(async move {
        loop {
            let pcm = q2.pop().await;
            sh_audio.emit(MobileEvent::Audio { id, pcm });
        }
    });

    loop {
        tokio::select! {
            biased;
            out = out_rx.recv() => match out {
                Some(msg) => {
                    if !send_server_msg(&mut sink, &msg).await {
                        break;
                    }
                }
                None => break, // 被新合法连接替换或主动断开
            },
            inbound = stream.next() => match inbound {
                Some(Ok(Message::Text(txt))) => {
                    match ClientMsg::from_json(txt.as_str()) {
                        Ok(ClientMsg::Ping { ts }) => {
                            let pong = ServerMsg::Pong { ts };
                            if !send_server_msg(&mut sink, &pong).await {
                                break;
                            }
                        }
                        Ok(ClientMsg::Hello { .. }) => {}
                        Ok(msg) => shared.emit(MobileEvent::Message { id, msg }),
                        Err(_) => {}
                    }
                }
                Some(Ok(Message::Binary(data))) => {
                    queue.push_drop_oldest(data.to_vec(), AUDIO_QUEUE_CAP);
                }
                Some(Ok(Message::Ping(payload))) => {
                    if sink.send(Message::Pong(payload)).await.is_err() {
                        break;
                    }
                }
                Some(Ok(Message::Pong(_))) => {}
                Some(Ok(Message::Close(_))) | None => break,
                Some(Ok(_)) => {}
                Some(Err(_)) => break,
            }
        }
    }

    drain.abort();
    let was_current = {
        let mut slot = shared.client.lock().unwrap_or_else(|p| p.into_inner());
        if slot.as_ref().map(|c| c.id == id).unwrap_or(false) {
            *slot = None;
            true
        } else {
            false
        }
    };
    if was_current {
        shared.emit(MobileEvent::Disconnected { id, device_name });
    }
    let _ = sink.close().await;
}

/// 供集成测试 / 调试使用的 JSON 文本解析辅助。
#[allow(dead_code)]
fn json_string<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(|x| x.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use serde_json::json;
    use tokio::net::TcpStream as TokioTcpStream;
    use vibemote_core::presets::builtin_presets;

    async fn connect_ws(
        url: &str,
    ) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TokioTcpStream>> {
        let mut last_err = String::new();
        for attempt in 0..10 {
            match tokio_tungstenite::connect_async(url).await {
                Ok((ws, _)) => return ws,
                Err(e) => {
                    // Windows 快速连续连接同一回环端口偶发 WSAEADDRINUSE(10048)，短暂退避重试
                    last_err = e.to_string();
                    tokio::time::sleep(Duration::from_millis(50 * (attempt + 1))).await;
                }
            }
        }
        panic!("connect_async 重试 10 次仍失败：{last_err}");
    }

    fn next_json(
        rx: &mut futures_util::stream::SplitStream<
            tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TokioTcpStream>>,
        >,
        rt: &tokio::runtime::Runtime,
    ) -> Value {
        rt.block_on(async {
            let msg = tokio::time::timeout(Duration::from_secs(3), rx.next())
                .await
                .expect("等待服务端消息超时")
                .expect("连接已关闭")
                .expect("读取消息失败");
            let text = msg.into_text().expect("应为文本帧");
            serde_json::from_str(&text).expect("JSON 解析失败")
        })
    }

    #[test]
    fn audio_queue_drops_oldest_when_full() {
        let q = AudioQueue::new(3);
        for i in 0..5u8 {
            q.push_drop_oldest(vec![i], 3);
        }
        let g = q.inner.lock().unwrap();
        let got: Vec<Vec<u8>> = g.iter().cloned().collect();
        assert_eq!(got, vec![vec![2u8], vec![3], vec![4]]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn authenticate_issues_token_and_accepts_token_without_pin() {
        let (ev_tx, mut ev_rx) = tokio::sync::mpsc::unbounded_channel();
        let tx = ev_tx.clone();
        let _keep = ev_tx;
        let shared = Arc::new(Shared {
            auth: Mutex::new(AuthState {
                pin: "123456".into(),
                tokens: vec![],
            }),
            welcome: Mutex::new(WelcomeContext::new("cursor", true, builtin_presets())),
            client: Mutex::new(None),
            next_id: AtomicU64::new(1),
            on_event: Arc::new(move |ev| {
                let _ = tx.send(ev);
            }),
        });

        // 错误 PIN
        match shared.authenticate("", "000000") {
            AuthOutcome::Err(_) => {}
            _ => panic!("错误 PIN 不应通过"),
        }
        // 正确 PIN -> 签发 Token
        let token = match shared.authenticate("", "123456") {
            AuthOutcome::Ok { token, issued } => {
                assert_eq!(issued.as_deref(), Some(token.as_str()));
                token
            }
            _ => panic!("正确 PIN 应通过"),
        };
        // 已签发 Token 免 PIN 重连
        match shared.authenticate(&token, "") {
            AuthOutcome::Ok { issued, .. } => assert!(issued.is_none()),
            _ => panic!("有效 Token 应通过"),
        }
        // 空凭据拒绝
        assert!(matches!(
            shared.authenticate("", ""),
            AuthOutcome::Err(_)
        ));
        let _ = ev_rx.try_recv();
    }

    /// Phase 1 验收：WS 错误 PIN 被拒 -> 正确 PIN 签发 Token -> 携带 Token 免 PIN 重连
    /// -> 发送 ActionTrigger / Scroll / Binary PCM16 均被路由到状态机并收到 ServerMsg 响应。
    #[test]
    fn mobile_server_end_to_end_auth_routing_and_state_push() {
        let (ev_tx, mut ev_rx) =
            tokio::sync::mpsc::unbounded_channel::<MobileEvent>();
        let tx = ev_tx.clone();
        let server = MobileServer::start(
            28788,
            "246810".into(),
            vec![],
            WelcomeContext::new("cursor", true, builtin_presets()),
            Arc::new(move |ev| {
                let _ = tx.send(ev);
            }),
        )
        .expect("MobileServer 应能绑定端口");
        let port = server.port;
        let url = format!("ws://127.0.0.1:{port}");
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();

        rt.block_on(async {
            // 1) 错误 PIN 被拒
            {
                let ws = connect_ws(&url).await;
                let (mut sink, mut stream) = ws.split();
                sink.send(Message::Text(
                    json!({"type":"hello","device_name":"BadPhone","client_version":"0.3.0","token":"","pin":"000000"})
                        .to_string()
                        .into(),
                ))
                .await
                .unwrap();
                let msg = tokio::time::timeout(Duration::from_secs(3), stream.next())
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
                let v: Value = serde_json::from_str(msg.to_text().unwrap()).unwrap();
                assert_eq!(v["type"], "auth_error");
                // 事件：Rejected
                let mut rejected = false;
                while let Ok(Some(ev)) =
                    tokio::time::timeout(Duration::from_millis(500), ev_rx.recv()).await
                {
                    if matches!(ev, MobileEvent::Rejected { .. }) {
                        rejected = true;
                        break;
                    }
                }
                assert!(rejected, "应收到 Rejected 事件");
            }

            // 2) 正确 PIN -> Welcome + 新 Token
            let mut token = String::new();
            {
                let ws = connect_ws(&url).await;
                let (mut sink, mut stream) = ws.split();
                sink.send(Message::Text(
                    json!({"type":"hello","device_name":"Pixel 7","client_version":"0.3.0","token":"","pin":"246810"})
                        .to_string()
                        .into(),
                ))
                .await
                .unwrap();
                let msg = tokio::time::timeout(Duration::from_secs(3), stream.next())
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
                let v: Value = serde_json::from_str(msg.to_text().unwrap()).unwrap();
                assert_eq!(v["type"], "welcome");
                assert_eq!(v["active_preset"], "cursor");
                assert_eq!(v["auto_follow"], true);
                assert_eq!(v["presets"].as_array().unwrap().len(), 12);
                assert_eq!(v["fixed_actions"].as_array().unwrap().len(), 4);
                token = v["token"].as_str().unwrap().to_string();
                assert_eq!(token.len(), 36);
                let mut saw_token = false;
                let mut saw_conn = false;
                for _ in 0..6 {
                    match tokio::time::timeout(Duration::from_secs(1), ev_rx.recv()).await {
                        Ok(Some(MobileEvent::TokenIssued { token: t })) => {
                            assert_eq!(t, token);
                            saw_token = true;
                        }
                        Ok(Some(MobileEvent::Connected { device_name, .. })) => {
                            assert_eq!(device_name, "Pixel 7");
                            saw_conn = true;
                            break;
                        }
                        Ok(Some(_)) => {}
                        _ => break,
                    }
                }
                assert!(saw_token && saw_conn);
            }
            // 等上一条连接清理完成
            tokio::time::sleep(Duration::from_millis(100)).await;
            while ev_rx.try_recv().is_ok() {}

            // 3) 携带 Token 免 PIN 重连
            let ws = connect_ws(&url).await;
            let (mut sink, mut stream) = ws.split();
            sink.send(Message::Text(
                json!({"type":"hello","device_name":"Pixel 7","client_version":"0.3.0","token":token,"pin":""})
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
            let welcome = tokio::time::timeout(Duration::from_secs(3), stream.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let v: Value = serde_json::from_str(welcome.to_text().unwrap()).unwrap();
            assert_eq!(v["type"], "welcome");
            assert_eq!(v["token"], token);
            // 等待 Connected 事件
            let mut connected_id = None;
            for _ in 0..8 {
                if let Ok(Some(ev)) =
                    tokio::time::timeout(Duration::from_secs(1), ev_rx.recv()).await
                {
                    if let MobileEvent::Connected { id, .. } = ev {
                        connected_id = Some(id);
                        break;
                    }
                } else {
                    break;
                }
            }
            let client_id = connected_id.expect("应收到 Connected 事件");

            // 4) Ping -> Pong
            sink.send(Message::Text(
                json!({"type":"ping","ts": 1700000000123i64}).to_string().into(),
            ))
            .await
            .unwrap();
            let pong = tokio::time::timeout(Duration::from_secs(3), stream.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let pv: Value = serde_json::from_str(pong.to_text().unwrap()).unwrap();
            assert_eq!(pv["type"], "pong");
            assert_eq!(pv["ts"], 1700000000123i64);

            // 5) ActionTrigger / Scroll / Binary PCM16 路由到状态机
            sink.send(Message::Text(
                json!({"type":"action_trigger","preset_id":"cursor","action_id":"chat"})
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
            sink.send(Message::Text(
                json!({"type":"scroll","delta": -3}).to_string().into(),
            ))
            .await
            .unwrap();
            sink.send(Message::Binary(vec![1u8, 2, 3, 4, 5, 6, 7, 8].into()))
                .await
                .unwrap();

            let mut got_action = false;
            let mut got_scroll = false;
            let mut got_audio = false;
            for _ in 0..16 {
                match tokio::time::timeout(Duration::from_secs(1), ev_rx.recv()).await {
                    Ok(Some(MobileEvent::Message { id, msg })) if id == client_id => {
                        match msg {
                            ClientMsg::ActionTrigger { preset_id, action_id } => {
                                assert_eq!(preset_id, "cursor");
                                assert_eq!(action_id, "chat");
                                got_action = true;
                                // 模拟状态机收到 ActionTrigger 后下发 State 响应
                                server.broadcaster.send_state("listening", "", "", None, 0.5);
                            }
                            ClientMsg::Scroll { delta } => {
                                assert_eq!(delta, -3);
                                got_scroll = true;
                                server.broadcaster.send_state("idle", "", "滚动完成", None, 0.0);
                            }
                            _ => {}
                        }
                    }
                    Ok(Some(MobileEvent::Audio { id, pcm })) if id == client_id => {
                        assert_eq!(pcm, vec![1u8, 2, 3, 4, 5, 6, 7, 8]);
                        got_audio = true;
                        server.broadcaster.send_state("listening", "实时字幕", "", None, 0.25);
                    }
                    Ok(Some(_)) => {}
                    _ => break,
                }
                if got_action && got_scroll && got_audio {
                    break;
                }
            }
            assert!(got_action && got_scroll && got_audio, "action={got_action} scroll={got_scroll} audio={got_audio}");

            // 状态机下发的 State 应到达手机
            let mut states = Vec::new();
            for _ in 0..6 {
                if let Ok(Some(line)) =
                    tokio::time::timeout(Duration::from_secs(2), stream.next()).await
                {
                    if let Some(m) = line.ok() {
                        if let Ok(v) = serde_json::from_str::<Value>(&m.to_text().unwrap_or("")) {
                            if v["type"] == "state" {
                                states.push(v);
                                if states.len() == 3 {
                                    break;
                                }
                            }
                        }
                    }
                } else {
                    break;
                }
            }
            assert_eq!(states.len(), 3, "应收到 3 条 State，实际 {states:?}");
            assert_eq!(states[0]["phase"], "listening");
            assert_eq!(states[0]["level"], 0.5);
            assert_eq!(states[2]["partial"], "实时字幕");

            // 6) 新合法连接平滑替换旧连接
            let ws_new = connect_ws(&url).await;
            let (mut sink_new, mut stream_new) = ws_new.split();
            sink_new
                .send(Message::Text(
                    json!({"type":"hello","device_name":"Pixel 8","client_version":"0.3.0","token":token,"pin":""})
                        .to_string()
                        .into(),
                ))
                .await
                .unwrap();
            let w2 = tokio::time::timeout(Duration::from_secs(3), stream_new.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let v2: Value = serde_json::from_str(w2.to_text().unwrap()).unwrap();
            assert_eq!(v2["type"], "welcome");
            // 旧连接应被服务端关闭 / 发送通道被替换
            let old_closed = tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    match stream.next().await {
                        None => break true,
                        Some(Err(_)) => break true,
                        Some(Ok(_)) => continue,
                    }
                }
            })
            .await
            .unwrap_or(false);
            assert!(old_closed, "旧连接应被新合法连接替换关闭");
            let _ = sink_new.close().await;
        });

        drop(server);
    }

    #[test]
    fn send_if_current_closes_replaced_client_channel() {
        let shared = Shared::new(
            "123456".into(),
            vec![],
            WelcomeContext::new("cursor", true, builtin_presets()),
            Arc::new(|_| {}),
        );
        let (tx1, mut rx1) = tokio::sync::mpsc::unbounded_channel::<ServerMsg>();
        shared.register_client(1, "PhoneA".into(), tx1);
        assert!(shared.send_if_current(1, ServerMsg::Pong { ts: 42 }));
        assert_eq!(rx1.try_recv().ok(), Some(ServerMsg::Pong { ts: 42 }));

        // 新连接抢占后，旧通道发送端被彻底释放且 send_if_current 返回 false
        let (tx2, mut rx2) = tokio::sync::mpsc::unbounded_channel::<ServerMsg>();
        shared.register_client(2, "PhoneB".into(), tx2);
        assert!(!shared.send_if_current(1, ServerMsg::Pong { ts: 99 }));
        assert!(matches!(
            rx1.try_recv(),
            Err(tokio::sync::mpsc::error::TryRecvError::Disconnected)
        ));
        assert!(shared.send_if_current(2, ServerMsg::Pong { ts: 100 }));
        assert_eq!(rx2.try_recv().ok(), Some(ServerMsg::Pong { ts: 100 }));
    }
}
