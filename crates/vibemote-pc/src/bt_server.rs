//! PC 端蓝牙 SPP（RFCOMM 串口）服务端：与 WebSocket 共用同一套 `server::Shared`。
//!
//! - 使用 Win32 Winsock2 Classic Bluetooth：`WSAStartup`、`socket(AF_BTH, SOCK_STREAM, BTHPROTO_RFCOMM)`、
//!   `bind(BT_PORT_ANY)`、`listen`、`WSASetServiceW(RNRSERVICE_REGISTER)` 注册 SDP 服务
//!   `BT_SPP_SERVICE_NAME` / `BT_SPP_SERVICE_UUID_STR`；
//! - 单连接模型：接受新连接即通过 `Shared::register_client` 平滑替换旧连接（与 WiFi 抢占规则一致）；
//! - 帧协议复用 `vibemote_core::framing`（5 字节头：`[1B kind][4B u32 BE len][payload]`）：
//!   文本帧 `ClientMsg` / `ServerMsg`，二进制帧 16 kHz PCM16 LE 音频块走有界 `AudioQueue`；
//! - 无蓝牙适配器 / 蓝牙未开启 / SDP 注册失败：仅记录日志并更新 `bt_status()`，绝不影响 WiFi/USB 主服务。

use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows::core::{GUID, PWSTR};
use windows::Win32::Devices::Bluetooth::{
    BluetoothFindFirstRadio, BluetoothFindRadioClose, BLUETOOTH_FIND_RADIO_PARAMS, SOCKADDR_BTH,
    AF_BTH, BTHPROTO_RFCOMM, NS_BTH,
};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Networking::WinSock::{
    accept, bind, closesocket, getpeername, ioctlsocket, listen, recv, send, setsockopt, shutdown,
    socket, WSAGetLastError, WSASetServiceW, WSAStartup, WSACleanup, WSAQUERYSETW, CSADDR_INFO,
    FIONBIO, RNRSERVICE_DELETE, RNRSERVICE_REGISTER, SD_BOTH, SEND_RECV_FLAGS, SOCKADDR, SOCKET,
    SOCKET_ADDRESS, SO_RCVTIMEO, SO_SNDTIMEO, SOL_SOCKET, WSAEWOULDBLOCK, WSAEINTR, WSAETIMEDOUT,
    WSAENOTSOCK, SOCK_STREAM, WSADATA,
};

use vibemote_core::framing::{
    self, FRAME_KIND_BINARY, FRAME_KIND_TEXT, BT_SPP_SERVICE_NAME, BT_SPP_SERVICE_UUID_STR,
};
use vibemote_core::protocol::{ClientMsg, ServerMsg};

use crate::doubao::shared_runtime;
use crate::logging;
use crate::server::{self, AudioQueue, MobileEvent, Shared, AUDIO_QUEUE_CAP};

/// 蓝牙 RFCOMM 任意本地端口（`BT_PORT_ANY = (ULONG)-1`）。
const BT_PORT_ANY: u32 = 0xFFFF_FFFF;
/// 首帧 Hello 读超时（5 秒）。
const HELLO_TIMEOUT_MS: u32 = 5_000;
/// 正常读循环单次阻塞上限，便于周期性检查服务停止标志。
const READ_POLL_TIMEOUT_MS: u32 = 500;
/// 写超时：手机长时间不读时避免写线程永久阻塞。
const WRITE_TIMEOUT_MS: u32 = 2_000;

static BT_STATUS: Mutex<Option<(bool, String)>> = Mutex::new(None);

fn set_status(ready: bool, msg: impl Into<String>) {
    let mut g = BT_STATUS.lock().unwrap_or_else(|p| p.into_inner());
    *g = Some((ready, msg.into()));
}

/// 蓝牙 SPP 服务就绪状态 `(ready, message)`，供网页控制台实时展示。
pub fn bt_status() -> (bool, String) {
    let g = BT_STATUS.lock().unwrap_or_else(|p| p.into_inner());
    g.clone()
        .unwrap_or_else(|| (false, "蓝牙 SPP 服务未启动".to_string()))
}

/// 解析双端共享的 SPP 服务 UUID。
fn service_guid() -> Result<GUID, String> {
    match uuid::Uuid::parse_str(BT_SPP_SERVICE_UUID_STR) {
        Ok(u) => Ok(GUID::from_u128(u.as_u128())),
        Err(e) => Err(format!("蓝牙 SPP 服务 UUID 无效：{e}")),
    }
}

unsafe fn set_timeout(sock: SOCKET, optname: i32, ms: u32) {
    let bytes = ms.to_le_bytes();
    let _ = setsockopt(sock, SOL_SOCKET, optname, Some(&bytes));
}

fn win32_error_text(e: &windows::core::Error) -> String {
    format!("{e}")
}

unsafe fn error_code() -> i32 {
    WSAGetLastError().0
}

/// 绑定在原始 WinSock RFCOMM 套接字上的阻塞流。
struct BtStream {
    sock: SOCKET,
}

impl Read for BtStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let n = unsafe { recv(self.sock, buf, SEND_RECV_FLAGS(0)) };
        if n >= 0 {
            return Ok(n as usize);
        }
        let code = unsafe { error_code() };
        if code == WSAETIMEDOUT.0 || code == WSAEWOULDBLOCK.0 {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "蓝牙读取超时"));
        }
        if code == WSAEINTR.0 {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "蓝牙读取被中断",
            ));
        }
        Err(io::Error::new(
            io::ErrorKind::ConnectionReset,
            format!("蓝牙读取失败（WSA {code}）"),
        ))
    }
}

impl Write for BtStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let n = unsafe { send(self.sock, buf, SEND_RECV_FLAGS(0)) };
        if n >= 0 {
            return Ok(n as usize);
        }
        let code = unsafe { error_code() };
        if code == WSAETIMEDOUT.0 || code == WSAEWOULDBLOCK.0 {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "蓝牙写入超时"));
        }
        if code == WSAEINTR.0 {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "蓝牙写入被中断",
            ));
        }
        Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            format!("蓝牙写入失败（WSA {code}）"),
        ))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// 对端蓝牙地址展示文本（失败时回退 `"BT"`）。
fn peer_addr_text(sock: SOCKET) -> String {
    unsafe {
        let mut addr = SOCKADDR_BTH {
            addressFamily: AF_BTH,
            btAddr: 0,
            serviceClassId: GUID::from_u128(0),
            port: 0,
        };
        let mut len = std::mem::size_of::<SOCKADDR_BTH>() as i32;
        let rc = getpeername(
            sock,
            &mut addr as *mut SOCKADDR_BTH as *mut SOCKADDR,
            &mut len,
        );
        if rc == 0 {
            let b = addr.btAddr.to_be_bytes();
            return format!(
                "BT:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
                b[2], b[3], b[4], b[5], b[6], b[7]
            );
        }
        "BT".to_string()
    }
}

fn send_auth_error(writer: &mut BtStream, message: &str) {
    let msg = ServerMsg::AuthError {
        message: message.to_string(),
    };
    let _ = framing::write_frame(writer, FRAME_KIND_TEXT, msg.to_json().as_bytes());
}

/// 请求停止：从 SDP 注销服务、关闭监听套接字、唤醒所有连接。
pub struct BtSppServer {
    inner: Option<Running>,
}

struct Running {
    listen_sock: usize,
    running: Arc<AtomicBool>,
    accept_join: Mutex<Option<JoinHandle<()>>>,
    active: Arc<Mutex<Vec<usize>>>,
    service_name_wide: Mutex<Vec<u16>>,
    service_guid: GUID,
    bound_addr: SOCKADDR_BTH,
}

unsafe fn unregister_sdp(
    service_name_wide: &mut [u16],
    mut service_guid: GUID,
    mut bound_addr: SOCKADDR_BTH,
) -> i32 {
    let mut csaddr = CSADDR_INFO {
        LocalAddr: SOCKET_ADDRESS {
            lpSockaddr: &mut bound_addr as *mut SOCKADDR_BTH as *mut SOCKADDR,
            iSockaddrLength: std::mem::size_of::<SOCKADDR_BTH>() as i32,
        },
        RemoteAddr: SOCKET_ADDRESS::default(),
        iSocketType: SOCK_STREAM.0,
        iProtocol: BTHPROTO_RFCOMM as i32,
    };
    let query = WSAQUERYSETW {
        dwSize: std::mem::size_of::<WSAQUERYSETW>() as u32,
        lpszServiceInstanceName: PWSTR(service_name_wide.as_mut_ptr()),
        lpServiceClassId: &mut service_guid as *mut GUID,
        dwNameSpace: NS_BTH,
        dwNumberOfCsAddrs: 1,
        lpcsaBuffer: &mut csaddr as *mut CSADDR_INFO,
        ..Default::default()
    };
    WSASetServiceW(&query, RNRSERVICE_DELETE, 0)
}

impl BtSppServer {
    /// 启动蓝牙 SPP 服务；任何失败都只写入状态并返回（不 panic、不影响其他传输）。
    pub fn start(shared: Arc<Shared>) -> BtSppServer {
        match Self::start_inner(shared) {
            Ok(running) => {
                set_status(true, "蓝牙 SPP 服务已就绪（VibeMote SPP，等待手机连接）");
                logging::info("蓝牙 SPP 服务端已启动：SDP 服务「VibeMote SPP」已注册");
                BtSppServer {
                    inner: Some(running),
                }
            }
            Err(msg) => {
                set_status(false, msg.clone());
                logging::info(&format!("蓝牙 SPP 服务端未就绪：{msg}"));
                BtSppServer { inner: None }
            }
        }
    }

    /// 当前服务状态 `(ready, message)`。
    pub fn status(&self) -> (bool, String) {
        bt_status()
    }

    fn start_inner(shared: Arc<Shared>) -> Result<Running, String> {
        unsafe {
            let mut wsa = WSADATA::default();
            let rc = WSAStartup(0x0202, &mut wsa);
            if rc != 0 {
                return Err(format!("Winsock 初始化失败（错误码 {rc}）"));
            }
        }
        let result = unsafe { create_bt_server(shared) };
        if result.is_err() {
            unsafe {
                WSACleanup();
            }
        }
        result
    }

    pub fn stop(&self) {
        let Some(r) = &self.inner else {
            return;
        };
        if !r.running.swap(false, Ordering::SeqCst) {
            return;
        }
        logging::info("蓝牙 SPP 服务端正在停止…");
        unsafe {
            // 1) 从 SDP 注销服务（传入与注册一致的 CSADDR_INFO，避免 WSAEINVAL）
            let mut wide = r.service_name_wide.lock().unwrap_or_else(|p| p.into_inner());
            let rc = unregister_sdp(&mut wide, r.service_guid, r.bound_addr);
            if rc != 0 {
                logging::info(&format!(
                    "蓝牙 SPP 服务注销 SDP 失败（错误码 {}）",
                    WSAGetLastError().0
                ));
            }
            drop(wide);
            // 2) 关闭监听套接字并等待 accept 线程退出
            let _ = closesocket(SOCKET(r.listen_sock));
        }
        if let Some(h) = r
            .accept_join
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            let _ = h.join();
        }
        // 3) 中断并等待连接线程清理
        let socks: Vec<usize> = r
            .active
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        for s in socks {
            unsafe {
                let _ = shutdown(SOCKET(s), SD_BOTH);
            }
        }
        for _ in 0..80 {
            if r.active
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .is_empty()
            {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        unsafe {
            WSACleanup();
        }
        set_status(false, "蓝牙 SPP 服务已停止");
        logging::info("蓝牙 SPP 服务端已停止");
    }
}

impl Drop for BtSppServer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 安全创建监听套接字并注册 SDP 服务（失败时清理已创建资源）。
unsafe fn create_bt_server(shared: Arc<Shared>) -> Result<Running, String> {
    // 1) 检查是否存在蓝牙无线电（无适配器直接优雅降级）
    let mut find_params = BLUETOOTH_FIND_RADIO_PARAMS {
        dwSize: std::mem::size_of::<BLUETOOTH_FIND_RADIO_PARAMS>() as u32,
    };
    let mut radio = HANDLE::default();
    match BluetoothFindFirstRadio(&find_params, &mut radio) {
        Ok(find) => {
            let _ = BluetoothFindRadioClose(find);
            if radio != HANDLE::default() {
                let _ = CloseHandle(radio);
            }
        }
        Err(e) => {
            return Err(format!(
                "未检测到蓝牙适配器或蓝牙服务不可用（{}）",
                win32_error_text(&e)
            ));
        }
    }

    let service_guid = service_guid()?;

    // 2) 创建 RFCOMM 套接字
    let sock = match socket(AF_BTH as i32, SOCK_STREAM, BTHPROTO_RFCOMM as i32) {
        Ok(s) => s,
        Err(e) => return Err(format!("蓝牙 RFCOMM 套接字创建失败（{}）", win32_error_text(&e))),
    };

    // 3) 绑定 BT_PORT_ANY（由协议栈分配本地 RFCOMM 通道）
    let mut bind_addr = SOCKADDR_BTH {
        addressFamily: AF_BTH,
        btAddr: 0,
        serviceClassId: service_guid,
        port: BT_PORT_ANY,
    };
    let rc = bind(
        sock,
        &bind_addr as *const SOCKADDR_BTH as *const SOCKADDR,
        std::mem::size_of::<SOCKADDR_BTH>() as i32,
    );
    if rc != 0 {
        let code = error_code();
        let _ = closesocket(sock);
        return Err(format!(
            "蓝牙 RFCOMM 绑定失败（请确认系统蓝牙已开启，WSA {code}）"
        ));
    }

    // 4) 监听
    if listen(sock, 4) != 0 {
        let code = error_code();
        let _ = closesocket(sock);
        return Err(format!("蓝牙 RFCOMM 监听失败（WSA {code}）"));
    }

    // 5) 取回实际分配的 RFCOMM 通道端口号
    let mut bound = SOCKADDR_BTH {
        addressFamily: AF_BTH,
        btAddr: 0,
        serviceClassId: GUID::from_u128(0),
        port: 0,
    };
    let mut bound_len = std::mem::size_of::<SOCKADDR_BTH>() as i32;
    if getsockname_compat(
        sock,
        &mut bound as *mut SOCKADDR_BTH as *mut SOCKADDR,
        &mut bound_len,
    ) != 0
    {
        let code = error_code();
        let _ = closesocket(sock);
        return Err(format!("蓝牙本地地址查询失败（WSA {code}）"));
    }
    bind_addr.btAddr = bound.btAddr;
    bind_addr.port = bound.port;
    let saved_bound_addr = bind_addr;

    // 6) 注册 SDP 服务（专属 UUID + 展示名 + 实际 RFCOMM 端口）
    let mut service_name_wide: Vec<u16> = BT_SPP_SERVICE_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut service_guid_mut = service_guid;
    let mut csaddr = CSADDR_INFO {
        LocalAddr: SOCKET_ADDRESS {
            lpSockaddr: &mut bind_addr as *mut SOCKADDR_BTH as *mut SOCKADDR,
            iSockaddrLength: std::mem::size_of::<SOCKADDR_BTH>() as i32,
        },
        RemoteAddr: SOCKET_ADDRESS::default(),
        iSocketType: SOCK_STREAM.0,
        iProtocol: BTHPROTO_RFCOMM as i32,
    };
    let query = WSAQUERYSETW {
        dwSize: std::mem::size_of::<WSAQUERYSETW>() as u32,
        lpszServiceInstanceName: PWSTR(service_name_wide.as_mut_ptr()),
        lpServiceClassId: &mut service_guid_mut as *mut GUID,
        dwNameSpace: NS_BTH,
        dwNumberOfCsAddrs: 1,
        lpcsaBuffer: &mut csaddr as *mut CSADDR_INFO,
        ..Default::default()
    };
    if WSASetServiceW(&query, RNRSERVICE_REGISTER, 0) != 0 {
        let code = error_code();
        let _ = closesocket(sock);
        return Err(format!("蓝牙 SDP 服务注册失败（WSA {code}）"));
    }

    // 7) 监听套接字设为非阻塞：每 30ms 轮询一次，停止时可即时退出
    let mut non_blocking: u32 = 1;
    let _ = ioctlsocket(sock, FIONBIO, &mut non_blocking);

    let running = Arc::new(AtomicBool::new(true));
    let active: Arc<Mutex<Vec<usize>>> = Arc::new(Mutex::new(Vec::new()));
    let listen_sock = sock.0;

    let run_for_accept = Arc::clone(&running);
    let shared_for_accept = Arc::clone(&shared);
    let active_for_accept = Arc::clone(&active);
    let accept_join = match thread::Builder::new()
        .name("vibemote-bt-accept".into())
        .spawn(move || {
            while run_for_accept.load(Ordering::SeqCst) {
                match accept(sock, None, None) {
                    Ok(client) => {
                        if !run_for_accept.load(Ordering::SeqCst) {
                            let _ = closesocket(client);
                            break;
                        }
                        active_for_accept
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .push(client.0);
                        let sh = Arc::clone(&shared_for_accept);
                        let run = Arc::clone(&run_for_accept);
                        let act = Arc::clone(&active_for_accept);
                        let spawned = thread::Builder::new()
                            .name("vibemote-bt-conn".into())
                            .spawn(move || handle_bt_connection(client, sh, run, act));
                        if spawned.is_err() {
                            active_for_accept
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .retain(|x| *x != client.0);
                            let _ = closesocket(client);
                        }
                    }
                    Err(_) => {
                        let code = error_code();
                        if !run_for_accept.load(Ordering::SeqCst) || code == WSAENOTSOCK.0 {
                            break;
                        }
                        thread::sleep(Duration::from_millis(30));
                    }
                }
            }
        }) {
        Ok(h) => h,
        Err(e) => {
            let _ = unregister_sdp(&mut service_name_wide, service_guid, saved_bound_addr);
            let _ = closesocket(sock);
            return Err(format!("蓝牙 SPP 接收线程启动失败：{e}"));
        }
    };

    Ok(Running {
        listen_sock,
        running,
        accept_join: Mutex::new(Some(accept_join)),
        active,
        service_name_wide: Mutex::new(service_name_wide),
        service_guid,
        bound_addr: saved_bound_addr,
    })
}

/// 显式封装 `getsockname`（WinSock 类型转换）。
unsafe fn getsockname_compat(sock: SOCKET, name: *mut SOCKADDR, namelen: *mut i32) -> i32 {
    windows::Win32::Networking::WinSock::getsockname(sock, name, namelen)
}

fn handle_bt_connection(
    sock: SOCKET,
    shared: Arc<Shared>,
    running: Arc<AtomicBool>,
    active: Arc<Mutex<Vec<usize>>>,
) {
    serve_bt_connection(sock, &shared, &running);
    active
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .retain(|x| *x != sock.0);
    unsafe {
        let _ = closesocket(sock);
    }
}

fn serve_bt_connection(sock: SOCKET, shared: &Arc<Shared>, running: &Arc<AtomicBool>) {
    let addr_s = peer_addr_text(sock);
    unsafe {
        set_timeout(sock, SO_RCVTIMEO, HELLO_TIMEOUT_MS);
        set_timeout(sock, SO_SNDTIMEO, WRITE_TIMEOUT_MS);
    }
    let mut reader = BtStream { sock };
    let mut writer = BtStream { sock };

    // ---- 首帧必须是 Hello（5 秒读超时）----
    let hello = match framing::read_frame(&mut reader) {
        Ok(Some((FRAME_KIND_TEXT, payload))) => std::str::from_utf8(&payload)
            .ok()
            .and_then(|text| ClientMsg::from_json(text).ok()),
        _ => None,
    };
    let (device_name, client_version, token, pin) = match hello {
        Some(ClientMsg::Hello {
            device_name,
            client_version,
            token,
            pin,
        }) => (device_name, client_version, token, pin),
        _ => {
            send_auth_error(&mut writer, "首条消息必须为 Hello（5 秒内完成）");
            logging::info(&format!("蓝牙 SPP：{addr_s} 缺少 Hello，已断开"));
            shared.emit(MobileEvent::Rejected {
                addr: addr_s,
                reason: "缺少 Hello".into(),
            });
            return;
        }
    };

    let (token, issued) = match shared.authenticate(&token, &pin) {
        server::AuthOutcome::Ok { token, issued } => (token, issued),
        server::AuthOutcome::Err(reason) => {
            send_auth_error(&mut writer, &reason);
            logging::info(&format!("蓝牙 SPP：{addr_s} 鉴权失败（{reason}）"));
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
    let client_version: String = client_version.trim().chars().take(32).collect();

    // ---- 与 WebSocket 共用同一客户端槽位：平滑替换旧连接 ----
    // 将 Welcome 排入写队列首条，并把 out_tx 唯一所有权交给 Shared::register_client：
    // 1) 保证 writer_handle 是该 RFCOMM socket 的唯一写线程，杜绝并发写撕裂帧；
    // 2) 新连接抢占替换时旧 out_tx 被立即释放，写线程收到 None 后 shutdown 唤醒阻塞读线程退出。
    let (out_tx, out_rx) = tokio::sync::mpsc::unbounded_channel::<ServerMsg>();
    let welcome = shared.welcome_message(token);
    if out_tx.send(welcome).is_err() {
        return;
    }

    // 独立写线程：从 out_rx 取 ServerMsg 按文本帧串行发回手机；发送端被释放/写失败时 shutdown 唤醒读线程
    let writer_sock = sock;
    let writer_handle = match thread::Builder::new()
        .name("vibemote-bt-tx".into())
        .spawn(move || {
            let mut w = BtStream { sock: writer_sock };
            let mut rx = out_rx;
            loop {
                match rx.blocking_recv() {
                    Some(msg) => {
                        let json = msg.to_json();
                        if framing::write_frame(&mut w, FRAME_KIND_TEXT, json.as_bytes()).is_err() {
                            break;
                        }
                    }
                    None => break,
                }
            }
            unsafe {
                let _ = shutdown(writer_sock, SD_BOTH);
            }
        }) {
        Ok(h) => h,
        Err(e) => {
            logging::info(&format!("蓝牙 SPP：写线程启动失败（{e}）"));
            return;
        }
    };

    shared.register_client(id, device_name.clone(), out_tx);
    shared.emit(MobileEvent::Connected {
        id,
        device_name: device_name.clone(),
        client_version,
        addr: addr_s,
        transport: "bt_spp".into(),
    });

    // ---- 有界音频队列 + 独立转发（与 WS 相同的 32 帧丢旧策略）----
    let queue = Arc::new(AudioQueue::new(AUDIO_QUEUE_CAP));
    let q2 = Arc::clone(&queue);
    let sh_audio = Arc::clone(shared);
    let drain = shared_runtime().spawn(async move {
        loop {
            let pcm = q2.pop().await;
            sh_audio.emit(MobileEvent::Audio { id, pcm });
        }
    });

    // 正常读循环：改为短超时以便检查 running 标志
    unsafe {
        set_timeout(sock, SO_RCVTIMEO, READ_POLL_TIMEOUT_MS);
    }
    loop {
        if !running.load(Ordering::SeqCst) {
            break;
        }
        match framing::read_frame(&mut reader) {
            Ok(Some((FRAME_KIND_TEXT, payload))) => {
                if let Ok(text) = std::str::from_utf8(&payload) {
                    if let Ok(msg) = ClientMsg::from_json(text) {
                        match msg {
                            ClientMsg::Ping { ts } => {
                                if !shared.send_if_current(id, ServerMsg::Pong { ts }) {
                                    break;
                                }
                            }
                            ClientMsg::Hello { .. } => {}
                            other => shared.emit(MobileEvent::Message { id, msg: other }),
                        }
                    }
                }
            }
            Ok(Some((FRAME_KIND_BINARY, payload))) => {
                queue.push_drop_oldest(payload, AUDIO_QUEUE_CAP);
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(_) => break,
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
    let _ = writer_handle.join();
    if was_current {
        shared.emit(MobileEvent::Disconnected { id, device_name });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_uuid_parses_to_stable_guid() {
        let g = service_guid().unwrap();
        assert_eq!(g.to_u128(), 0xb8c5_e310_7d4a_4f2b_9a1e_5c8d_3f2a_0001u128);
    }

    #[test]
    fn framing_constants_usable_by_bt_server() {
        assert_eq!(FRAME_KIND_TEXT, 0x01);
        assert_eq!(FRAME_KIND_BINARY, 0x02);
        assert_eq!(BT_PORT_ANY, u32::MAX);
        assert_eq!(BT_SPP_SERVICE_NAME, "VibeMote SPP");
    }
}
