//! 悬浮麦克风标志（类似输入法自带的语音悬浮窗）+ 系统托盘。
//!
//! 纯 Win32：一个 `WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE`
//! 的像素级透明弹窗，`UpdateLayeredWindow` 提交 32bpp 预乘 BGRA 位图；图标、波形全部在
//! 一块很小的内存画布上软件绘制，不引 GUI 框架、不抢焦点。
//!
//! 状态：Listening（蓝色，随麦克风电平跳动）/ Polishing（橙色，松手后校验/润色中）/
//! Error（红色）。隐藏时不重绘（定时器会停掉），平时零 CPU。

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, TRUE, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION,
    DIB_RGB_COLORS, HDC, HGDIOBJ,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    GetDpiForSystem, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
    GetSystemMetrics, IsWindowVisible, KillTimer, LoadCursorW, LoadIconW, PostMessageW,
    PostQuitMessage, RegisterClassExW, SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow,
    SystemParametersInfoW, TrackPopupMenu, TranslateMessage, UpdateLayeredWindow, CS_HREDRAW,
    CS_VREDRAW, HICON, HWND_TOPMOST, ICONINFO, IDC_ARROW, IDI_APPLICATION, MF_SEPARATOR,
    MF_STRING, MSG, SM_CXSMICON, SPI_GETWORKAREA, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    TPM_BOTTOMALIGN, TPM_RIGHTBUTTON,
    ULW_ALPHA, WINDOW_EX_STYLE, WM_APP, WM_CLOSE, WM_COMMAND, WM_CONTEXTMENU, WM_DESTROY,
    WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WM_TIMER, WNDCLASSEXW, WNDPROC, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

const WM_APP_SHOW: u32 = WM_APP + 1;
const WM_APP_HIDE: u32 = WM_APP + 2;
const WM_APP_QUIT: u32 = WM_APP + 3;
const WM_APP_STATE: u32 = WM_APP + 4;
const WM_APP_TRAY: u32 = WM_APP + 5;
const TRAY_MSG: u32 = WM_APP + 10;
const TIMER_ANIM: usize = 1;
const TRAY_ID: u32 = 1;

const STATE_HIDDEN: u8 = 0;
const STATE_LISTENING: u8 = 1;
const STATE_POLISHING: u8 = 2;
const STATE_ERROR: u8 = 3;

/// 托盘菜单 / 网页控制台通知给主协调线程的事件。
#[derive(Debug)]
pub enum UiEvent {
    Quit,
    TogglePolish,
    OpenLog,
    OpenConfig,
    OpenConsole,
    /// 强制结束当前聆听 / 润色（托盘的「强制结束」与网页控制台按钮）
    CancelSession,
    /// 网页控制台提交的新配置；由主线程校验、持久化并热应用，通过 reply 返回真实结果。
    UpdateConfig {
        cfg: crate::config::Config,
        reply: Option<tokio::sync::oneshot::Sender<Result<(), String>>>,
    },
    /// 刷新 6 位手机配对码（旧 Token 保留），reply 返回新的配对码。
    MobileRefreshPin {
        reply: Option<tokio::sync::oneshot::Sender<Result<String, String>>>,
    },
    /// 清空所有已授权手机的 Token 并断开当前手机连接。
    MobileRevokeTokens {
        reply: Option<tokio::sync::oneshot::Sender<Result<(), String>>>,
    },
    /// 切换当前 Agent 预设模板（控制台 / 手机端共用）。
    PresetSelect {
        preset_id: String,
        reply: Option<tokio::sync::oneshot::Sender<Result<(), String>>>,
    },
    /// 重置外置 `presets.json` 为内置 12 套模板。
    PresetsReset {
        reply: Option<tokio::sync::oneshot::Sender<Result<(), String>>>,
    },
    /// 本机回环控制台 POST /api/agent/status 推送的 Agent 状态。
    AgentStatusPush(vibemote_core::protocol::AgentStatusPayload),
    /// 本机回环控制台 DELETE /api/agent/status 清空 Agent 状态。
    AgentStatusClear,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayStatus {
    Disconnected,
    Ready,
    Listening,
    Polishing,
    Error,
}

impl TrayStatus {
    fn idx(self) -> usize {
        match self {
            TrayStatus::Disconnected => 0,
            TrayStatus::Ready => 1,
            TrayStatus::Listening => 2,
            TrayStatus::Polishing => 3,
            TrayStatus::Error => 4,
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => TrayStatus::Ready,
            2 => TrayStatus::Listening,
            3 => TrayStatus::Polishing,
            4 => TrayStatus::Error,
            _ => TrayStatus::Disconnected,
        }
    }

    fn color(self) -> [f32; 3] {
        match self {
            TrayStatus::Disconnected => [0.46, 0.50, 0.57],
            TrayStatus::Ready => [0.18, 0.72, 0.44],
            TrayStatus::Listening => [0.25, 0.56, 1.00],
            TrayStatus::Polishing => [0.96, 0.62, 0.16],
            TrayStatus::Error => [0.90, 0.25, 0.25],
        }
    }

    fn tip(self) -> &'static str {
        match self {
            TrayStatus::Disconnected => "VibeMote · 未连接（右键菜单）",
            TrayStatus::Ready => "VibeMote · 已连接（右键菜单）",
            TrayStatus::Listening => "VibeMote · 聆听中",
            TrayStatus::Polishing => "VibeMote · 润色中",
            TrayStatus::Error => "VibeMote · 出错（点击打开控制台）",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayState {
    Listening,
    Polishing,
    Error,
}

impl OverlayState {
    fn code(self) -> u8 {
        match self {
            OverlayState::Listening => STATE_LISTENING,
            OverlayState::Polishing => STATE_POLISHING,
            OverlayState::Error => STATE_ERROR,
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

struct Shared {
    hwnd: AtomicIsize,
    state: AtomicU8,
    tray_status: AtomicU8,
    level_bits: AtomicU32,
    anim_start_ms: AtomicU64,
}

pub type UiEmitter = Arc<dyn Fn(UiEvent) + Send + Sync>;

static SHARED: OnceLock<Arc<Shared>> = OnceLock::new();
static UI_CB: OnceLock<UiEmitter> = OnceLock::new();

struct TrayIcons {
    icons: [isize; 5],
}
static TRAY_ICONS: OnceLock<TrayIcons> = OnceLock::new();

struct CanvasCache {
    /// 静态底图（胶囊外框 + 深色底 + 麦克风图标），仅在 state 切换时重绘
    base_state: u8,
    base: Vec<[f32; 4]>,
    frame: Vec<[f32; 4]>,
    pos: (i32, i32),
}

struct RenderRes {
    screen_dc: HDC,
    mem_dc: HDC,
    bits: *mut c_void,
    w: i32,
    h: i32,
    scale: f32,
    cache: Mutex<CanvasCache>,
}
unsafe impl Send for RenderRes {}
unsafe impl Sync for RenderRes {}
static RENDER: OnceLock<RenderRes> = OnceLock::new();

/// 主线程/工作线程持有的悬浮窗句柄（可以跨线程 clone）。
#[derive(Clone)]
pub struct Overlay {
    shared: Arc<Shared>,
}

impl Overlay {
    pub fn spawn() -> (Overlay, mpsc::Receiver<UiEvent>) {
        let (tx, rx) = mpsc::channel::<UiEvent>();
        let ov = Self::spawn_with(move |ev| {
            let _ = tx.send(ev);
        });
        (ov, rx)
    }

    pub fn spawn_with<F>(on_ui: F) -> Overlay
    where
        F: Fn(UiEvent) + Send + Sync + 'static,
    {
        let shared = Arc::new(Shared {
            hwnd: AtomicIsize::new(0),
            state: AtomicU8::new(STATE_HIDDEN),
            tray_status: AtomicU8::new(TrayStatus::Disconnected.idx() as u8),
            level_bits: AtomicU32::new(0f32.to_bits()),
            anim_start_ms: AtomicU64::new(0),
        });
        let _ = SHARED.set(Arc::clone(&shared));
        let _ = UI_CB.set(Arc::new(on_ui));
        let (ready_tx, ready_rx) = mpsc::channel::<isize>();
        let sh = Arc::clone(&shared);
        let _ = std::thread::Builder::new()
            .name("overlay".into())
            .spawn(move || unsafe { overlay_thread(sh, ready_tx) });
        let _ = ready_rx.recv_timeout(Duration::from_secs(5));
        Overlay { shared }
    }

    fn hwnd(&self) -> isize {
        self.shared.hwnd.load(Ordering::Acquire)
    }

    fn post(&self, msg: u32) {
        let h = self.hwnd();
        if h != 0 {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(h as *mut c_void)),
                    msg,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }

    pub fn show(&self, state: OverlayState) {
        self.shared.state.store(state.code(), Ordering::SeqCst);
        self.shared.anim_start_ms.store(now_ms(), Ordering::SeqCst);
        self.post(WM_APP_SHOW);
    }

    pub fn set_state(&self, state: OverlayState) {
        let code = state.code();
        if self.shared.state.swap(code, Ordering::SeqCst) != code {
            self.shared.anim_start_ms.store(now_ms(), Ordering::SeqCst);
            self.post(WM_APP_STATE);
        }
    }

    pub fn set_tray_status(&self, status: TrayStatus) {
        let code = status.idx() as u8;
        if self.shared.tray_status.swap(code, Ordering::SeqCst) != code {
            self.post(WM_APP_TRAY);
        }
    }

    pub fn set_level(&self, level: f32) {
        self.shared
            .level_bits
            .store(level.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    pub fn hide(&self) {
        self.shared.state.store(STATE_HIDDEN, Ordering::SeqCst);
        self.post(WM_APP_HIDE);
    }

    pub fn shutdown(&self) {
        self.post(WM_APP_QUIT);
    }

    pub fn raw_hwnd(&self) -> isize {
        self.hwnd()
    }

    /// 给网页控制台用的主线程事件发送回调（Overlay::spawn / spawn_with 之后可用）。
    pub fn ui_emitter() -> Option<UiEmitter> {
        UI_CB.get().cloned()
    }
}

fn send_ui(ev: UiEvent) {
    if let Some(cb) = UI_CB.get() {
        cb(ev);
    }
}

// ============================================================ 窗口线程
unsafe fn overlay_thread(shared: Arc<Shared>, ready_tx: mpsc::Sender<isize>) {
    let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let scale = (GetDpiForSystem() as f32 / 96.0).clamp(1.0, 3.0);
    let w = (156.0 * scale).round() as i32;
    let h = (52.0 * scale).round() as i32;

    let hmodule = GetModuleHandleW(None).unwrap_or_default();
    let hinst = HINSTANCE(hmodule.0);
    let hcursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
    let hicon = LoadIconW(None, IDI_APPLICATION).unwrap_or_default();

    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wndproc),
        hInstance: hinst,
        hIcon: hicon,
        hCursor: hcursor,
        lpszClassName: w!("VibeMoteOverlay"),
        ..Default::default()
    };
    let atom = RegisterClassExW(&wc);
    if atom == 0 {
        eprintln!(
            "[overlay] RegisterClassExW 失败：{:?}",
            windows::Win32::Foundation::GetLastError()
        );
        let _ = ready_tx.send(0);
        return;
    }

    let ex = WINDOW_EX_STYLE(
        WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0 | WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0
            | WS_EX_NOACTIVATE.0,
    );
    let hwnd = match CreateWindowExW(
        ex,
        w!("VibeMoteOverlay"),
        w!("VibeMote"),
        WS_POPUP,
        0,
        0,
        w,
        h,
        None,
        None,
        Some(hinst),
        None,
    ) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("[overlay] CreateWindowExW 失败：{e}");
            let _ = ready_tx.send(0);
            return;
        }
    };
    shared.hwnd.store(hwnd.0 as isize, Ordering::Release);

    let screen_dc = GetDC(None);
    let mem_dc = CreateCompatibleDC(Some(screen_dc));
    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w,
        biHeight: -h,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let hbitmap = match CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
        Ok(b) => b,
        Err(_) => {
            let _ = DeleteDC(mem_dc);
            ReleaseDC(None, screen_dc);
            let _ = ready_tx.send(0);
            return;
        }
    };
    SelectObject(mem_dc, HGDIOBJ(hbitmap.0));

    let init_pos = overlay_pos(w, h, scale);
    let _ = RENDER.set(RenderRes {
        screen_dc,
        mem_dc,
        bits,
        w,
        h,
        scale,
        cache: Mutex::new(CanvasCache {
            base_state: u8::MAX,
            base: vec![[0.0; 4]; (w * h) as usize],
            frame: vec![[0.0; 4]; (w * h) as usize],
            pos: init_pos,
        }),
    });

    let icon_sz = GetSystemMetrics(SM_CXSMICON).clamp(16, 64).max(32);
    let tray_statuses = [
        TrayStatus::Disconnected,
        TrayStatus::Ready,
        TrayStatus::Listening,
        TrayStatus::Polishing,
        TrayStatus::Error,
    ];
    let mut created_icons = [0isize; 5];
    for (i, st) in tray_statuses.iter().enumerate() {
        if let Some(ic) = create_tray_icon(screen_dc, icon_sz, st.color()) {
            created_icons[i] = ic.0 as isize;
        }
    }
    let _ = TRAY_ICONS.set(TrayIcons {
        icons: created_icons,
    });

    let init_status = TrayStatus::from_u8(shared.tray_status.load(Ordering::Relaxed));
    let init_icon = tray_hicon(init_status).unwrap_or(hicon);
    add_tray(hwnd, init_icon, init_status.tip());
    let _ = SetWindowPos(
        hwnd,
        Some(HWND_TOPMOST),
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
    );
    let _ = ready_tx.send(hwnd.0 as isize);

    let mut msg: MSG = std::mem::zeroed();
    while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }

    remove_tray(hwnd);
    for raw in created_icons {
        if raw != 0 {
            let _ = DestroyIcon(HICON(raw as *mut c_void));
        }
    }
    let _ = DeleteObject(HGDIOBJ(hbitmap.0));
    let _ = DeleteDC(mem_dc);
    ReleaseDC(None, screen_dc);
}

fn tray_hicon(status: TrayStatus) -> Option<HICON> {
    let raw = TRAY_ICONS.get()?.icons[status.idx()];
    if raw == 0 {
        None
    } else {
        Some(HICON(raw as *mut c_void))
    }
}

/// 软件绘制圆形底 + 简约麦克风轮廓 32bpp BGRA 托盘图标。
unsafe fn create_tray_icon(screen_dc: HDC, size: i32, color: [f32; 3]) -> Option<HICON> {
    let w = size as usize;
    let h = size as usize;
    let mut px = vec![[0.0f32; 4]; w * h];
    let s = size as f32 / 32.0;

    // 圆形状态底盘
    fill_rounded_rect(
        &mut px,
        w,
        h,
        1.5 * s,
        1.5 * s,
        29.0 * s,
        29.0 * s,
        14.5 * s,
        [color[0], color[1], color[2], 1.0],
    );
    // 简约白色麦克风
    let cx = 16.0 * s;
    let cy = 16.0 * s;
    let white = [0.98, 0.99, 1.0, 0.98];
    fill_rounded_rect(&mut px, w, h, cx - 3.6 * s, cy - 9.5 * s, 7.2 * s, 12.2 * s, 3.6 * s, white);
    fill_mic_arc(&mut px, w, h, cx, cy - 1.5 * s, 6.4 * s, 1.7 * s, white);
    fill_rounded_rect(&mut px, w, h, cx - 0.9 * s, cy + 4.8 * s, 1.8 * s, 3.8 * s, 0.9 * s, white);
    fill_rounded_rect(&mut px, w, h, cx - 4.2 * s, cy + 8.0 * s, 8.4 * s, 1.8 * s, 0.9 * s, white);

    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: size,
        biHeight: -size,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let hbm_color = CreateDIBSection(Some(screen_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
    let ptr = bits as *mut u32;
    for (i, p) in px.iter().enumerate() {
        let a = (p[3].clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
        let r = (p[0].clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
        let g = (p[1].clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
        let b = (p[2].clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
        *ptr.add(i) = (a << 24) | (r << 16) | (g << 8) | b;
    }
    let mask_stride = ((size as usize + 15) / 16) * 2;
    let mask_bytes = vec![0u8; mask_stride * size as usize];
    let hbm_mask = CreateBitmap(size, size, 1, 1, Some(mask_bytes.as_ptr() as *const c_void));
    let ii = ICONINFO {
        fIcon: TRUE,
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: hbm_mask,
        hbmColor: hbm_color,
    };
    let icon = CreateIconIndirect(&ii).ok();
    let _ = DeleteObject(HGDIOBJ(hbm_color.0));
    let _ = DeleteObject(HGDIOBJ(hbm_mask.0));
    icon
}

unsafe fn fill_tray_tip(nid: &mut NOTIFYICONDATAW, tip_str: &str) {
    nid.szTip.fill(0);
    let tip: Vec<u16> = tip_str
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let n = tip.len().min(nid.szTip.len());
    nid.szTip[..n].copy_from_slice(&tip[..n]);
}

unsafe fn add_tray(hwnd: HWND, icon: HICON, tip_str: &str) {
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ID;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = TRAY_MSG;
    nid.hIcon = icon;
    fill_tray_tip(&mut nid, tip_str);
    let _ = Shell_NotifyIconW(NIM_ADD, &nid);
}

unsafe fn update_tray(hwnd: HWND) {
    let Some(shared) = SHARED.get() else {
        return;
    };
    let status = TrayStatus::from_u8(shared.tray_status.load(Ordering::Relaxed));
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ID;
    nid.uFlags = NIF_TIP;
    if let Some(ic) = tray_hicon(status) {
        nid.uFlags |= NIF_ICON;
        nid.hIcon = ic;
    }
    fill_tray_tip(&mut nid, status.tip());
    let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
}

unsafe fn remove_tray(hwnd: HWND) {
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ID;
    let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
}

unsafe fn show_menu(hwnd: HWND) {
    let Ok(menu) = CreatePopupMenu() else {
        return;
    };
    let _ = AppendMenuW(menu, MF_STRING, 1, w!("打开控制台"));
    let _ = AppendMenuW(menu, MF_STRING, 2, w!("强制结束当前语音"));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR(std::ptr::null()));
    let _ = AppendMenuW(menu, MF_STRING, 3, w!("切换二次纠错（润色）"));
    let _ = AppendMenuW(menu, MF_STRING, 4, w!("打开运行日志"));
    let _ = AppendMenuW(menu, MF_STRING, 5, w!("打开配置文件"));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR(std::ptr::null()));
    let _ = AppendMenuW(menu, MF_STRING, 6, w!("退出 VibeMote"));
    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    let _ = SetForegroundWindow(hwnd);
    let _ = TrackPopupMenu(
        menu,
        TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
        pt.x,
        pt.y,
        Some(0),
        hwnd,
        None,
    );
    let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
    let _ = DestroyMenu(menu);
}

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_APP_SHOW => {
            if let Some(res) = RENDER.get() {
                if let Ok(mut c) = res.cache.lock() {
                    c.pos = overlay_pos(res.w, res.h, res.scale);
                }
            }
            let _ = SetTimer(Some(hwnd), TIMER_ANIM, 33, None);
            // NOTE (local customization 2026-12-24): 每次显示都重申一次置顶 z-order。
            // 只在启动时 SetWindowPos(HWND_TOPMOST) 不够：后续出现的其他置顶窗口
            // （全屏/画中画/悬浮工具等）会盖在同为 topmost 的胶囊之上，且窗口在
            // 另一个虚拟桌面时也看不到。WM_APP_SHOW 由每次语音开始/续接触发，
            // 这里重新置顶能把"语音正常但胶囊长时间不见、之后又自己出现"的情况救回来。
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            crate::logging::info("悬浮标志：显示");
            render_frame(hwnd);
            LRESULT(0)
        }
        WM_APP_STATE => {
            if IsWindowVisible(hwnd).as_bool() {
                let st = SHARED
                    .get()
                    .map(|s| s.state.load(Ordering::Relaxed))
                    .unwrap_or(STATE_HIDDEN);
                if st == STATE_ERROR || st == STATE_HIDDEN {
                    let _ = KillTimer(Some(hwnd), TIMER_ANIM);
                } else {
                    let _ = SetTimer(Some(hwnd), TIMER_ANIM, 33, None);
                }
                render_frame(hwnd);
            }
            LRESULT(0)
        }
        WM_APP_TRAY => {
            update_tray(hwnd);
            LRESULT(0)
        }
        WM_APP_HIDE => {
            let _ = KillTimer(Some(hwnd), TIMER_ANIM);
            let _ = ShowWindow(hwnd, SW_HIDE);
            crate::logging::info("悬浮标志：隐藏");
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_ANIM {
                render_frame(hwnd);
            }
            LRESULT(0)
        }
        WM_APP_QUIT => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        TRAY_MSG => {
            let ev = (lparam.0 & 0xFFFF) as u32;
            if ev == WM_RBUTTONUP || ev == WM_CONTEXTMENU {
                show_menu(hwnd);
            } else if ev == WM_LBUTTONUP {
                send_ui(UiEvent::OpenConsole);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as u32;
            match id {
                1 => send_ui(UiEvent::OpenConsole),
                2 => send_ui(UiEvent::CancelSession),
                3 => send_ui(UiEvent::TogglePolish),
                4 => send_ui(UiEvent::OpenLog),
                5 => send_ui(UiEvent::OpenConfig),
                6 => send_ui(UiEvent::Quit),
                _ => {}
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            remove_tray(hwnd);
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// 悬浮胶囊固定在**主屏工作区底部居中**（任务栏上方），不再跟随光标或鼠标。
unsafe fn overlay_pos(w: i32, h: i32, scale: f32) -> (i32, i32) {
    let mut work = RECT::default();
    let _ = SystemParametersInfoW(
        SPI_GETWORKAREA,
        0,
        Some(&mut work as *mut RECT as *mut c_void),
        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
    );
    if work.right <= work.left || work.bottom <= work.top {
        work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
    }
    let margin = (12.0 * scale) as i32;
    let x = work.left + ((work.right - work.left - w) / 2).max(0);
    let y = (work.bottom - h - margin).max(work.top + margin);
    (x, y)
}

unsafe fn render_frame(hwnd: HWND) {
    let Some(res) = RENDER.get() else {
        return;
    };
    let Some(shared) = SHARED.get() else {
        return;
    };
    let state = shared.state.load(Ordering::Relaxed);
    let level = f32::from_bits(shared.level_bits.load(Ordering::Relaxed));
    let anim0 = shared.anim_start_ms.load(Ordering::Relaxed);
    let elapsed = now_ms().saturating_sub(anim0) as f32;

    let mut cache = match res.cache.lock() {
        Ok(c) => c,
        Err(_) => return,
    };
    let (w, h, s) = (res.w as usize, res.h as usize, res.scale);
    if cache.base_state != state {
        draw_overlay_base(&mut cache.base, w, h, s, state);
        cache.base_state = state;
    }
    let CanvasCache {
        base, frame, pos, ..
    } = &mut *cache;
    frame.copy_from_slice(base);
    draw_overlay_bars(frame, w, h, s, state, level, elapsed);

    // 预乘 RGBA -> 预乘 BGRA (u32, little endian: B,G,R,A)
    let ptr = res.bits as *mut u32;
    for (i, p) in frame.iter().enumerate() {
        let a = (p[3].clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
        let r = (p[0].clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
        let g = (p[1].clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
        let b = (p[2].clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
        *ptr.add(i) = (a << 24) | (r << 16) | (g << 8) | b;
    }
    let (x, y) = *pos;
    drop(cache);
    let pt_dst = POINT { x, y };
    let size = SIZE {
        cx: res.w,
        cy: res.h,
    };
    let pt_src = POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let ulw_res = UpdateLayeredWindow(
        hwnd,
        Some(res.screen_dc),
        Some(&pt_dst),
        Some(&size),
        Some(res.mem_dc),
        Some(&pt_src),
        COLORREF(0),
        Some(&blend),
        ULW_ALPHA,
    );
    // NOTE (local customization 2026-12-24): 失败时写 client.log（GUI 进程的
    // eprintln 无处可见），且只在「成功→失败」边沿记一次，避免 33ms 定时器刷屏。
    static ULW_FAILED: AtomicBool = AtomicBool::new(false);
    match ulw_res {
        Err(e) => {
            if !ULW_FAILED.swap(true, Ordering::SeqCst) {
                crate::logging::info(&format!("悬浮标志：UpdateLayeredWindow 失败：{e}"));
            }
        }
        Ok(()) => {
            ULW_FAILED.store(false, Ordering::SeqCst);
        }
    }
    if state == STATE_ERROR {
        let _ = KillTimer(Some(hwnd), TIMER_ANIM);
    }
}

// ============================================================ 软件绘制（预乘 RGBA f32）
fn blend_px(px: &mut [[f32; 4]], w: usize, h: usize, x: i32, y: i32, c: [f32; 4], cov: f32) {
    if cov <= 0.0 || x < 0 || y < 0 || x >= w as i32 || y >= h as i32 {
        return;
    }
    let a = (c[3] * cov).clamp(0.0, 1.0);
    if a <= 0.0 {
        return;
    }
    let idx = y as usize * w + x as usize;
    let inv = 1.0 - a;
    let d = &mut px[idx];
    d[0] = c[0] * a + d[0] * inv;
    d[1] = c[1] * a + d[1] * inv;
    d[2] = c[2] * a + d[2] * inv;
    d[3] = a + d[3] * inv;
}

fn fill_rounded_rect(
    px: &mut [[f32; 4]],
    w: usize,
    h: usize,
    x: f32,
    y: f32,
    rw: f32,
    rh: f32,
    radius: f32,
    color: [f32; 4],
) {
    if rw <= 0.0 || rh <= 0.0 {
        return;
    }
    let rad = radius.min(rw / 2.0).min(rh / 2.0).max(0.0);
    let cx = x + rw / 2.0;
    let cy = y + rh / 2.0;
    let hx = rw / 2.0 - rad;
    let hy = rh / 2.0 - rad;
    let x0 = (x.floor() as i32 - 1).max(0);
    let y0 = (y.floor() as i32 - 1).max(0);
    let x1 = ((x + rw).ceil() as i32 + 1).min(w as i32 - 1);
    let y1 = ((y + rh).ceil() as i32 + 1).min(h as i32 - 1);
    for py in y0..=y1 {
        let fy = py as f32 + 0.5 - cy;
        let qy = fy.abs() - hy;
        for pxx in x0..=x1 {
            let fx = pxx as f32 + 0.5 - cx;
            let qx = fx.abs() - hx;
            let dx = qx.max(0.0);
            let dy = qy.max(0.0);
            let d = (dx * dx + dy * dy).sqrt() + qx.max(qy).min(0.0) - rad;
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_px(px, w, h, pxx, py, color, cov);
            }
        }
    }
}

/// 麦克风支架：下半圈圆弧（圆心 c，半径 radius，线宽 thickness）。
fn fill_mic_arc(
    px: &mut [[f32; 4]],
    w: usize,
    h: usize,
    cx: f32,
    cy: f32,
    radius: f32,
    thickness: f32,
    color: [f32; 4],
) {
    let ext = radius + thickness / 2.0 + 1.5;
    let x0 = ((cx - ext).floor() as i32).max(0);
    let y0 = ((cy - ext).floor() as i32).max(0);
    let x1 = ((cx + ext).ceil() as i32).min(w as i32 - 1);
    let y1 = ((cy + ext).ceil() as i32).min(h as i32 - 1);
    for py in y0..=y1 {
        let dy = py as f32 + 0.5 - cy;
        // 只画下方约 240° 的弧：顶部留开口给麦克风头
        let gate = ((dy + radius * 0.30) / 1.6).clamp(0.0, 1.0);
        if gate <= 0.0 {
            continue;
        }
        for pxx in x0..=x1 {
            let dx = pxx as f32 + 0.5 - cx;
            let dist = (dx * dx + dy * dy).sqrt();
            let d = (dist - radius).abs() - thickness / 2.0;
            let cov = (0.5 - d).clamp(0.0, 1.0) * gate;
            if cov > 0.0 {
                blend_px(px, w, h, pxx, py, color, cov);
            }
        }
    }
}

fn accent_color(state: u8) -> [f32; 3] {
    match state {
        STATE_POLISHING => [1.0, 0.68, 0.20],
        STATE_ERROR => [0.94, 0.27, 0.27],
        _ => [0.30, 0.56, 1.0],
    }
}

fn draw_overlay_base(px: &mut [[f32; 4]], w: usize, h: usize, s: f32, state: u8) {
    for p in px.iter_mut() {
        *p = [0.0, 0.0, 0.0, 0.0];
    }
    let accent = accent_color(state);
    let bg = [0.070, 0.078, 0.110];
    let wf = w as f32;
    let hf = h as f32;

    // 胶囊：外圈强调色 1.5px 边 + 深色内底
    let m = 2.0 * s;
    let bw = wf - 2.0 * m;
    let bh = hf - 2.0 * m;
    fill_rounded_rect(
        px,
        w,
        h,
        m,
        m,
        bw,
        bh,
        bh / 2.0,
        [accent[0], accent[1], accent[2], 0.88],
    );
    let b = 1.6 * s;
    fill_rounded_rect(
        px,
        w,
        h,
        m + b,
        m + b,
        bw - 2.0 * b,
        bh - 2.0 * b,
        (bh - 2.0 * b) / 2.0,
        [bg[0], bg[1], bg[2], 0.93],
    );

    // 麦克风图标
    let cx = 30.0 * s;
    let cy = hf / 2.0;
    let white = [0.94, 0.96, 1.0, 0.97];
    fill_rounded_rect(px, w, h, cx - 5.0 * s, cy - 16.0 * s, 10.0 * s, 19.0 * s, 5.0 * s, white);
    fill_mic_arc(px, w, h, cx, cy - 4.0 * s, 9.2 * s, 2.0 * s, white);
    fill_rounded_rect(px, w, h, cx - 1.1 * s, cy + 4.5 * s, 2.2 * s, 6.5 * s, 1.1 * s, white);
    fill_rounded_rect(px, w, h, cx - 6.0 * s, cy + 10.0 * s, 12.0 * s, 2.1 * s, 1.05 * s, white);
}

fn draw_overlay_bars(
    px: &mut [[f32; 4]],
    w: usize,
    h: usize,
    s: f32,
    state: u8,
    level: f32,
    elapsed_ms: f32,
) {
    let accent = accent_color(state);
    let cy = h as f32 / 2.0;

    // 右侧 5 根波形条（Listening 随麦克风电平跳动 / Polishing 呼吸 / Error 静默）
    let t = elapsed_ms / 1000.0;
    for i in 0..5 {
        let fi = i as f32;
        let hn = match state {
            STATE_POLISHING => {
                let phase = 0.5 + 0.5 * (t * 7.0 - fi * 0.85).sin();
                0.22 + 0.58 * phase.powf(1.4)
            }
            STATE_ERROR => 0.16,
            _ => {
                let wob = 0.55 + 0.45 * (t * 8.0 + fi * 1.05).sin().abs();
                let lv = (level * 1.9).clamp(0.0, 1.0);
                0.08 + 0.92 * lv * wob
            }
        };
        let bar_h = (6.0 + 28.0 * hn) * s;
        let bar_w = 5.0 * s;
        let bx = (56.0 + fi * 17.5) * s;
        fill_rounded_rect(
            px,
            w,
            h,
            bx,
            cy - bar_h / 2.0,
            bar_w,
            bar_h,
            bar_w / 2.0,
            [accent[0], accent[1], accent[2], 0.96],
        );
    }
}

// 让外部能读一个合理的默认 WNDPROC 类型引用（避免 unused import 警告）
#[allow(dead_code)]
fn _keep_type(_: Option<WNDPROC>) {}
