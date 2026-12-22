//! 同步轻量 WebSocket 客户端引擎（Android `.so` 内运行，不依赖 Tokio）：
//! - 单个后台线程跑阻塞式命令通道 + 短超时（15 ms）`tungstenite::WebSocket<TcpStream>` 读写循环；
//! - 断线指数退避自动重连（500 ms → 1 s → 2 s → 3 s）；
//! - 10 秒 `Ping`/`Pong` 心跳，实时计算 `rtt_ms`；
//! - 首连用 6 位配对码，`Welcome` 里签发 Token 后自动记住，重连免配对码；
//! - 集成共享 `Pcm16Framer`：Kotlin 送入原始 PCM16 直接切 640B 帧发出，并返回当前 RMS 电平。

use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tungstenite::client::client as ws_client;
use tungstenite::{Error as WsError, Message, WebSocket};

use vibemote_core::pcm::{Pcm16Framer, PCM_CHANNELS, PCM_SAMPLE_RATE};
use vibemote_core::presets::{ActionButton, MacroStep};
use vibemote_core::protocol::{ClientMsg, ServerMsg};

/// 指数退避序列（毫秒）：500 → 1s → 2s → 3s（封顶）。
pub const BACKOFF_MS: [u64; 4] = [500, 1000, 2000, 3000];
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const HELLO_REPLY_TIMEOUT: Duration = Duration::from_secs(5);
const WS_READ_TIMEOUT_MS: u64 = 15;
const WS_WRITE_TIMEOUT: Duration = Duration::from_secs(2);

/// 回调宿主（JNI 桥实现）：网络线程直接触发。
pub trait NetCallback: Send + Sync {
    fn on_connection_changed(&self, state: &str, host: &str, rtt_ms: u32);
    fn on_server_message(&self, json: &str);
}

/// 连接参数。
#[derive(Clone, Debug)]
pub struct ConnectParams {
    pub host: String,
    pub port: u16,
    pub pin: String,
    pub token: String,
    pub device_name: String,
}

enum NetCmd {
    Connect(ConnectParams),
    Disconnect,
    SendText(ClientMsg),
    SendBinary(Vec<u8>),
    Shutdown,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn backoff_delay(idx: usize) -> Duration {
    Duration::from_millis(BACKOFF_MS[idx.min(BACKOFF_MS.len() - 1)])
}

/// 对外句柄（可跨线程 clone / 在 JNI 方法里直接调用）。
pub struct NetClient {
    tx: Sender<NetCmd>,
    join: Mutex<Option<JoinHandle<()>>>,
    framer: Mutex<Pcm16Framer>,
}

impl NetClient {
    pub fn spawn(callback: Arc<dyn NetCallback>) -> Self {
        let (tx, rx) = mpsc::channel::<NetCmd>();
        let handle = thread::Builder::new()
            .name("vibemote-net".into())
            .spawn(move || {
                let mut runner = NetRunner::new(callback);
                runner.run(rx);
            })
            .ok();
        Self {
            tx,
            join: Mutex::new(handle),
            framer: Mutex::new(Pcm16Framer::new(false)),
        }
    }

    pub fn connect(&self, host: &str, port: u16, pin: &str, token: &str, device_name: &str) {
        let _ = self.tx.send(NetCmd::Connect(ConnectParams {
            host: host.trim().to_string(),
            port,
            pin: pin.trim().to_string(),
            token: token.trim().to_string(),
            device_name: device_name.trim().to_string(),
        }));
    }

    pub fn disconnect(&self) {
        let _ = self.tx.send(NetCmd::Disconnect);
    }

    pub fn send_text(&self, msg: ClientMsg) {
        let _ = self.tx.send(NetCmd::SendText(msg));
    }

    pub fn send_binary(&self, data: Vec<u8>) {
        if !data.is_empty() {
            let _ = self.tx.send(NetCmd::SendBinary(data));
        }
    }

    pub fn trigger_action(&self, preset_id: &str, action_id: &str) {
        self.send_text(ClientMsg::ActionTrigger {
            preset_id: preset_id.to_string(),
            action_id: action_id.to_string(),
        });
    }

    pub fn send_scroll(&self, delta: i32) {
        self.send_text(ClientMsg::Scroll { delta });
    }

    pub fn mouse_move(&self, dx: i32, dy: i32) {
        self.send_text(ClientMsg::MouseMove { dx, dy });
    }

    pub fn mouse_button(&self, button: &str, down: bool) {
        self.send_text(ClientMsg::MouseButton {
            button: button.to_string(),
            down,
        });
    }

    pub fn mouse_click(&self, button: &str, double: bool) {
        self.send_text(ClientMsg::MouseClick {
            button: button.to_string(),
            double,
        });
    }

    pub fn type_text(&self, text: &str) {
        if !text.is_empty() {
            self.send_text(ClientMsg::TypeText {
                text: text.to_string(),
            });
        }
    }

    pub fn send_key(&self, spec: &str) {
        if !spec.trim().is_empty() {
            self.send_text(ClientMsg::Key {
                spec: spec.to_string(),
            });
        }
    }

    pub fn select_preset(&self, preset_id: &str, locked: bool) {
        self.send_text(ClientMsg::PresetSelect {
            preset_id: preset_id.to_string(),
            locked,
        });
    }

    pub fn set_auto_follow(&self, enabled: bool) {
        self.send_text(ClientMsg::PresetAutoFollow { enabled });
    }

    pub fn update_action(&self, preset_id: &str, action: ActionButton) {
        self.send_text(ClientMsg::UpdateAction {
            preset_id: preset_id.to_string(),
            action,
        });
    }

    pub fn send_macro(&self, steps: Vec<MacroStep>) {
        self.send_text(ClientMsg::Macro { steps });
    }

    // ---- 语音：Pcm16Framer 集成 ----

    /// 开始语音：清空分帧器并发 `VoiceStart`（16 kHz / 单声道 / pcm_s16le）。
    pub fn voice_start(&self) {
        {
            let mut f = self.framer.lock().unwrap_or_else(|p| p.into_inner());
            f.reset();
        }
        self.send_text(ClientMsg::VoiceStart {
            sample_rate: PCM_SAMPLE_RATE,
            channels: PCM_CHANNELS,
            format: "pcm_s16le".into(),
        });
    }

    /// 喂入原始 PCM16 LE：立即切 640B 帧发出，返回当前平滑 RMS 电平（0..=1）。
    pub fn feed_pcm16(&self, pcm: &[u8]) -> f32 {
        let (frames, level) = {
            let mut f = self.framer.lock().unwrap_or_else(|p| p.into_inner());
            let frames = f.feed(pcm);
            (frames, f.level())
        };
        for frame in frames {
            self.send_binary(frame);
        }
        level
    }

    /// 结束语音：不足 640B 的尾巴补零成一帧发出，再发 `VoiceEnd`。
    pub fn voice_end(&self) {
        let tail = {
            let mut f = self.framer.lock().unwrap_or_else(|p| p.into_inner());
            f.flush_partial()
        };
        if let Some(tail) = tail {
            self.send_binary(tail);
        }
        self.send_text(ClientMsg::VoiceEnd);
    }

    /// 取消语音：清空分帧器并发 `VoiceCancel`。
    pub fn voice_cancel(&self) {
        {
            let mut f = self.framer.lock().unwrap_or_else(|p| p.into_inner());
            f.reset();
        }
        self.send_text(ClientMsg::VoiceCancel);
    }

    pub fn shutdown(&self) {
        let _ = self.tx.send(NetCmd::Shutdown);
        if let Ok(mut g) = self.join.lock() {
            if let Some(h) = g.take() {
                let _ = h.join();
            }
        }
    }
}

impl Drop for NetClient {
    fn drop(&mut self) {
        // 不 join：避免在持锁上下文中回调重入；只通知线程退出
        let _ = self.tx.send(NetCmd::Shutdown);
    }
}

struct NetRunner {
    cb: Arc<dyn NetCallback>,
    params: Option<ConnectParams>,
    /// 本会话有效 Token（Welcome 签发后覆盖初始 token，重连自动复用）
    session_token: String,
    ws: Option<WebSocket<TcpStream>>,
    connected: bool,
    auth_failed: bool,
    backoff_idx: usize,
    next_attempt: Instant,
    hello_at: Option<Instant>,
    last_ping: Instant,
    host_display: String,
    last_emitted: (String, String, u32),
}

impl NetRunner {
    fn new(cb: Arc<dyn NetCallback>) -> Self {
        Self {
            cb,
            params: None,
            session_token: String::new(),
            ws: None,
            connected: false,
            auth_failed: false,
            backoff_idx: 0,
            next_attempt: Instant::now(),
            hello_at: None,
            last_ping: Instant::now(),
            host_display: String::new(),
            last_emitted: (String::new(), String::new(), u32::MAX),
        }
    }

    fn emit_state(&mut self, state: &str, rtt_ms: u32) {
        let key = (state.to_string(), self.host_display.clone(), rtt_ms);
        if key != self.last_emitted {
            self.last_emitted = key;
            self.cb
                .on_connection_changed(state, &self.host_display, rtt_ms);
        }
    }

    fn run(&mut self, rx: Receiver<NetCmd>) {
        self.emit_state("disconnected", 0);
        loop {
            // 1) 先处理所有排队命令
            loop {
                match rx.try_recv() {
                    Ok(cmd) => {
                        if !self.handle_cmd(cmd) {
                            return;
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return,
                }
            }

            // 2) 无连接：按需重连或阻塞等待命令
            if self.ws.is_none() {
                if let Some(params) = self.params.clone() {
                    if !self.auth_failed && Instant::now() >= self.next_attempt {
                        self.try_connect(&params);
                        continue;
                    }
                    let wait = if self.auth_failed {
                        Duration::from_millis(120)
                    } else {
                        self.next_attempt
                            .saturating_duration_since(Instant::now())
                            .min(Duration::from_millis(40))
                    };
                    match rx.recv_timeout(wait) {
                        Ok(cmd) => {
                            if !self.handle_cmd(cmd) {
                                return;
                            }
                        }
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                } else {
                    // 空闲：完全阻塞，零轮询
                    match rx.recv() {
                        Ok(cmd) => {
                            if !self.handle_cmd(cmd) {
                                return;
                            }
                        }
                        Err(_) => return,
                    }
                }
                continue;
            }

            // 3) 已握手的 WS：短超时读取一条消息（阻塞上限 15 ms）
            self.poll_ws();
            self.maybe_heartbeat();
        }
    }

    fn handle_cmd(&mut self, cmd: NetCmd) -> bool {
        match cmd {
            NetCmd::Shutdown => false,
            NetCmd::Connect(p) => {
                let host = p.host.trim().to_string();
                if host.is_empty() || p.port == 0 {
                    self.params = None;
                    self.ws = None;
                    self.connected = false;
                    self.host_display.clear();
                    self.emit_state("disconnected", 0);
                    return true;
                }
                self.host_display = format!("{host}:{}", p.port);
                self.session_token = p.token.trim().to_string();
                let mut p2 = p;
                p2.host = host;
                p2.pin = p2.pin.trim().to_string();
                p2.token = p2.token.trim().to_string();
                p2.device_name = p2.device_name.trim().to_string();
                self.params = Some(p2);
                self.auth_failed = false;
                self.backoff_idx = 0;
                self.next_attempt = Instant::now();
                self.connected = false;
                self.hello_at = None;
                if let Some(mut ws) = self.ws.take() {
                    let _ = ws.close(None);
                }
                self.emit_state("connecting", 0);
                true
            }
            NetCmd::Disconnect => {
                if let Some(mut ws) = self.ws.take() {
                    let _ = ws.close(None);
                }
                self.params = None;
                self.connected = false;
                self.auth_failed = false;
                self.hello_at = None;
                self.host_display.clear();
                self.emit_state("disconnected", 0);
                true
            }
            NetCmd::SendText(msg) => {
                if self.ws.is_some() {
                    let _ = self.send_ws(Message::Text(msg.to_json()));
                }
                true
            }
            NetCmd::SendBinary(data) => {
                if !data.is_empty() && self.ws.is_some() {
                    let _ = self.send_ws(Message::Binary(data));
                }
                true
            }
        }
    }

    fn send_ws(&mut self, msg: Message) -> bool {
        let res = match self.ws.as_mut() {
            Some(ws) => ws.send(msg),
            None => return false,
        };
        match res {
            Ok(()) => true,
            Err(_) => {
                self.drop_and_schedule();
                false
            }
        }
    }

    fn try_connect(&mut self, params: &ConnectParams) {
        let port = params.port;
        self.emit_state("connecting", 0);
        let url = format!("ws://{}:{}/", params.host, port);
        let addr_text = format!("{}:{}", params.host, port);
        let addrs: Vec<SocketAddr> = match addr_text.to_socket_addrs() {
            Ok(it) => it.collect(),
            Err(_) => Vec::new(),
        };
        let mut last_err = "无法解析主机地址".to_string();
        for addr in addrs {
            let stream = match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
                Ok(s) => s,
                Err(e) => {
                    last_err = format!("TCP 连接失败：{e}");
                    continue;
                }
            };
            let _ = stream.set_nodelay(true);
            let _ = stream.set_read_timeout(Some(CONNECT_TIMEOUT));
            let _ = stream.set_write_timeout(Some(CONNECT_TIMEOUT));
            match ws_client(url.as_str(), stream) {
                Ok((mut ws, _resp)) => {
                    let _ = ws
                        .get_mut()
                        .set_read_timeout(Some(Duration::from_millis(WS_READ_TIMEOUT_MS)));
                    let _ = ws.get_mut().set_write_timeout(Some(WS_WRITE_TIMEOUT));
                    let token = if !self.session_token.is_empty() {
                        self.session_token.clone()
                    } else {
                        params.token.clone()
                    };
                    let pin = if token.is_empty() {
                        params.pin.clone()
                    } else {
                        String::new()
                    };
                    let hello = ClientMsg::Hello {
                        device_name: if params.device_name.is_empty() {
                            "Android".into()
                        } else {
                            params.device_name.clone()
                        },
                        client_version: env!("CARGO_PKG_VERSION").into(),
                        token,
                        pin,
                    };
                    if ws.send(Message::Text(hello.to_json())).is_err() {
                        last_err = "发送 Hello 失败".into();
                        continue;
                    }
                    self.ws = Some(ws);
                    self.connected = false;
                    self.hello_at = Some(Instant::now());
                    self.emit_state("connecting", 0);
                    return;
                }
                Err(e) => {
                    last_err = format!("WS 握手失败：{e}");
                }
            }
        }
        let _ = last_err;
        self.schedule_reconnect();
    }

    fn poll_ws(&mut self) {
        let read = match self.ws.as_mut() {
            Some(ws) => Some(ws.read()),
            None => None,
        };
        match read {
            None => {}
            Some(Ok(msg)) => self.handle_ws_msg(msg),
            Some(Err(WsError::Io(e)))
                if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted) => {}
            Some(Err(_)) => {
                self.drop_and_schedule();
                return;
            }
        }
        // 首连 Hello 5 秒内没有任何回应：按连接失败处理
        if self.ws.is_some() && !self.connected {
            if let Some(t) = self.hello_at {
                if t.elapsed() >= HELLO_REPLY_TIMEOUT {
                    self.drop_and_schedule();
                }
            }
        }
    }

    fn handle_ws_msg(&mut self, msg: Message) {
        match msg {
            Message::Text(text) => match serde_json::from_str::<ServerMsg>(&text) {
                Ok(ServerMsg::Welcome { token, .. }) => {
                    self.session_token = token;
                    self.connected = true;
                    self.auth_failed = false;
                    self.backoff_idx = 0;
                    self.hello_at = None;
                    // 连接建立后立即发一次心跳计算 RTT
                    self.last_ping = Instant::now() - HEARTBEAT_INTERVAL;
                    self.emit_state("connected", 0);
                    (self.cb).on_server_message(&text);
                }
                Ok(ServerMsg::AuthError { .. }) => {
                    self.auth_failed = true;
                    self.connected = false;
                    self.hello_at = None;
                    if let Some(mut ws) = self.ws.take() {
                        let _ = ws.close(None);
                    }
                    self.emit_state("auth_failed", 0);
                    (self.cb).on_server_message(&text);
                }
                Ok(ServerMsg::Pong { ts }) => {
                    let rtt = (now_ms() - ts).clamp(0, i32::MAX as i64) as u32;
                    self.emit_state("connected", rtt);
                    (self.cb).on_server_message(&text);
                }
                Ok(_) => {
                    (self.cb).on_server_message(&text);
                }
                Err(_) => {}
            },
            Message::Ping(payload) => {
                let _ = self.send_ws(Message::Pong(payload));
            }
            Message::Close(_) => {
                self.drop_and_schedule();
            }
            _ => {}
        }
    }

    fn maybe_heartbeat(&mut self) {
        if !self.connected || self.ws.is_none() {
            return;
        }
        if self.last_ping.elapsed() >= HEARTBEAT_INTERVAL {
            let ping = ClientMsg::Ping { ts: now_ms() };
            if self.send_ws(Message::Text(ping.to_json())) {
                self.last_ping = Instant::now();
            }
        }
    }

    fn drop_and_schedule(&mut self) {
        if let Some(mut ws) = self.ws.take() {
            let _ = ws.close(None);
        }
        self.connected = false;
        self.hello_at = None;
        self.schedule_reconnect();
    }

    fn schedule_reconnect(&mut self) {
        if self.auth_failed {
            self.emit_state("auth_failed", 0);
            return;
        }
        if self.params.is_none() {
            self.emit_state("disconnected", 0);
            return;
        }
        let wait = backoff_delay(self.backoff_idx);
        if self.backoff_idx + 1 < BACKOFF_MS.len() {
            self.backoff_idx += 1;
        }
        self.next_attempt = Instant::now() + wait;
        self.emit_state("reconnecting", 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn backoff_sequence_is_500_1000_2000_3000_capped() {
        assert_eq!(backoff_delay(0), Duration::from_millis(500));
        assert_eq!(backoff_delay(1), Duration::from_millis(1000));
        assert_eq!(backoff_delay(2), Duration::from_millis(2000));
        assert_eq!(backoff_delay(3), Duration::from_millis(3000));
        assert_eq!(backoff_delay(99), Duration::from_millis(3000));
    }

    struct TestCallback {
        states: Mutex<Vec<(String, String, u32)>>,
        messages: Mutex<Vec<String>>,
    }

    impl NetCallback for TestCallback {
        fn on_connection_changed(&self, state: &str, host: &str, rtt_ms: u32) {
            self.states.lock().unwrap().push((
                state.to_string(),
                host.to_string(),
                rtt_ms,
            ));
        }
        fn on_server_message(&self, json: &str) {
            self.messages.lock().unwrap().push(json.to_string());
        }
    }

    fn wait_until(timeout_ms: u64, mut cond: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        while Instant::now() < deadline {
            if cond() {
                return true;
            }
            thread::sleep(Duration::from_millis(15));
        }
        cond()
    }

    #[test]
    fn net_client_auths_voices_and_handles_heartbeat_with_sync_ws() {
        // 本地假 PC 服务端：tungstenite 同步 accept（复用共享协议的 ServerMsg/ClientMsg）
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (srv_tx, srv_rx) = mpsc::channel::<String>();
        let server_done = Arc::new(AtomicBool::new(false));
        let done2 = Arc::clone(&server_done);
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut ws = tungstenite::accept(stream).unwrap();
            ws.get_mut()
                .set_read_timeout(Some(Duration::from_millis(40)))
                .unwrap();
            // 1) Hello 必须带配对码
            let hello = loop {
                match ws.read() {
                    Ok(Message::Text(t)) => break t,
                    Ok(_) => continue,
                    Err(WsError::Io(e))
                        if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                    {
                        continue
                    }
                    Err(e) => panic!("server read hello failed: {e}"),
                }
            };
            let hv: serde_json::Value = serde_json::from_str(&hello).unwrap();
            assert_eq!(hv["type"], "hello");
            assert_eq!(hv["pin"], "123456");
            assert_eq!(hv["token"], "");
            let welcome = ServerMsg::Welcome {
                server_version: "0.3.0".into(),
                host_name: "TEST-PC".into(),
                token: "issued-token-123".into(),
                active_preset: "cursor".into(),
                auto_follow: true,
                presets: vec![],
                fixed_actions: vec![],
                agent_status: None,
            };
            ws.send(Message::Text(welcome.to_json())).unwrap();
            let _ = srv_tx.send("welcomed".into());

            let mut binary_bytes = 0usize;
            let mut queue: VecDeque<ClientMsg> = VecDeque::new();
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(5) {
                match ws.read() {
                    Ok(Message::Text(t)) => {
                        if let Ok(msg) = ClientMsg::from_json(&t) {
                            match &msg {
                                ClientMsg::Ping { ts } => {
                                    let _ = ws.send(Message::Text(
                                        ServerMsg::Pong { ts: *ts }.to_json(),
                                    ));
                                    let _ = srv_tx.send("pong".into());
                                }
                                ClientMsg::Hello { .. } => {}
                                _ => {
                                    queue.push_back(msg);
                                    if matches!(queue.back(), Some(ClientMsg::VoiceEnd)) {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    Ok(Message::Binary(b)) => {
                        binary_bytes += b.len();
                        if binary_bytes >= 1280 {
                            let _ = srv_tx.send(format!("bin:{binary_bytes}"));
                        }
                    }
                    Ok(_) => {}
                    Err(WsError::Io(e))
                        if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                    {
                        continue
                    }
                    Err(_) => break,
                }
            }
            let _ = srv_tx.send(format!("end:{}", binary_bytes));
            done2.store(true, Ordering::SeqCst);
        });

        let cb = Arc::new(TestCallback {
            states: Mutex::new(Vec::new()),
            messages: Mutex::new(Vec::new()),
        });
        let net = NetClient::spawn(Arc::clone(&cb) as Arc<dyn NetCallback>);
        net.connect("127.0.0.1", port, "123456", "", "TestPhone");

        // 等待进入 connected 状态
        assert!(
            wait_until(5000, || {
                cb.states
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(s, host, _)| s == "connected" && host.starts_with("127.0.0.1:"))
            }),
            "NetClient 未能在 5 秒内连接并鉴权成功：states={:?}",
            cb.states.lock().unwrap()
        );
        assert!(wait_until(2000, || {
            cb.messages
                .lock()
                .unwrap()
                .iter()
                .any(|m| m.contains("issued-token-123"))
        }));

        // 语音链路：VoiceStart -> 1280B PCM（2 帧 640B）-> VoiceEnd
        net.voice_start();
        let level = net.feed_pcm16(&vec![0u8; 1280]);
        assert!((0.0..=1.0).contains(&level));
        net.voice_end();

        let mut seen_bin = false;
        let mut seen_end = false;
        assert!(
            wait_until(4000, || {
                while let Ok(ev) = srv_rx.try_recv() {
                    if ev == "bin:1280" {
                        seen_bin = true;
                    }
                    if ev.starts_with("end:") {
                        seen_end = true;
                    }
                    if ev == "pong" {
                        // 心跳被服务端正确回应，客户端应转发 Pong JSON
                    }
                }
                seen_bin && seen_end
            }),
            "服务端未收齐语音帧/结束帧（bin={seen_bin}, end={seen_end}）"
        );
        // 等待心跳 Pong 到达客户端回调（连接后立即发送一次 Ping）
        assert!(
            wait_until(3000, || {
                cb.messages
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|m| m.contains("\"type\":\"pong\""))
            }),
            "客户端未收到/转发 Pong：messages={:?}",
            cb.messages.lock().unwrap()
        );

        // 发送动作 / 滚轮 / 模板指令不会 panic
        net.trigger_action("cursor", "chat");
        net.send_scroll(2);
        net.mouse_move(-3, 4);
        net.mouse_button("left", true);
        net.mouse_button("left", false);
        net.mouse_click("right", true);
        net.type_text("hello");
        net.send_key("ENTER");
        net.select_preset("claude_code", true);
        net.set_auto_follow(true);
        net.disconnect();
        net.shutdown();
        let _ = server.join();
        assert!(server_done.load(Ordering::SeqCst));
    }
}
