//! Windows 前景窗口监测：识别当前前台进程名与标题，按 `vibemote_core::presets::match_preset`
//! 推荐 Agent 预设。
//!
//! 仅当「手机已连接 && auto_follow_preset == true && 手机未手动锁定模板」时由主线程
//! `set_active(true)` 激活，每 800 ms 检测一次；未激活时线程在 Condvar 上阻塞等待，
//! **零轮询、零 CPU 开销**。

use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use vibemote_core::presets::{match_preset, AgentPreset};
use windows::core::PWSTR;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId,
};

const POLL_INTERVAL: Duration = Duration::from_millis(800);
const TITLE_LIMIT: usize = 512;

/// 前景窗口监测线程推给主线程的事件。
#[derive(Debug, Clone)]
pub enum WindowEvent {
    PresetRecommended {
        preset_id: String,
        window_title: String,
    },
    /// 前景窗口切换（无论是否命中模板），供 Agent 状态卡的轻量 window 兜底显示。
    ForegroundChanged {
        preset_id: Option<String>,
        process_name: String,
        window_title: String,
    },
}

struct WatchState {
    stop: bool,
    active: bool,
    presets: Vec<AgentPreset>,
    presets_gen: u64,
}

struct WatchShared {
    state: Mutex<WatchState>,
    cv: Condvar,
}

pub struct WindowWatchHandle {
    shared: Arc<WatchShared>,
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl WindowWatchHandle {
    /// 启动监测线程（初始未激活，不轮询）。
    pub fn spawn<F>(initial_presets: Vec<AgentPreset>, on_event: F) -> WindowWatchHandle
    where
        F: Fn(WindowEvent) + Send + Sync + 'static,
    {
        let shared = Arc::new(WatchShared {
            state: Mutex::new(WatchState {
                stop: false,
                active: false,
                presets: initial_presets,
                presets_gen: 0,
            }),
            cv: Condvar::new(),
        });
        let sh = Arc::clone(&shared);
        let handle = thread::Builder::new()
            .name("window-watch".into())
            .spawn(move || watch_loop(sh, on_event))
            .ok();
        WindowWatchHandle {
            shared,
            handle: Mutex::new(handle),
        }
    }

    /// 激活 / 取消监测（仅在需要自动跟随时激活）。
    pub fn set_active(&self, active: bool) {
        let mut g = self
            .shared
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if g.active != active {
            g.active = active;
            self.shared.cv.notify_all();
        }
    }

    /// 预设列表变化（用户编辑/重置模板）时更新。
    pub fn set_presets(&self, presets: Vec<AgentPreset>) {
        let mut g = self
            .shared
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        g.presets = presets;
        g.presets_gen = g.presets_gen.wrapping_add(1);
        self.shared.cv.notify_all();
    }

    pub fn stop(&self) {
        {
            let mut g = self
                .shared
                .state
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            g.stop = true;
            g.active = false;
            self.shared.cv.notify_all();
        }
        if let Ok(mut slot) = self.handle.lock() {
            if let Some(h) = slot.take() {
                let _ = h.join();
            }
        }
    }
}

impl Drop for WindowWatchHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

fn watch_loop<F>(shared: Arc<WatchShared>, on_event: F)
where
    F: Fn(WindowEvent),
{
    let mut last_recommendation: Option<String> = None;
    let mut last_foreground: Option<String> = None;
    let mut seen_gen: u64 = 0;
    loop {
        // 未激活时彻底阻塞；零轮询。
        let (presets, gen) = {
            let mut g = shared.state.lock().unwrap_or_else(|p| p.into_inner());
            while !g.stop && !g.active {
                // 失活即清空上次推荐，重新激活后能立刻重新推荐当前窗口
                last_recommendation = None;
                last_foreground = None;
                g = shared.cv.wait(g).unwrap_or_else(|p| p.into_inner());
            }
            if g.stop {
                return;
            }
            (g.presets.clone(), g.presets_gen)
        };
        if gen != seen_gen {
            seen_gen = gen;
            last_recommendation = None;
        }

        check_once(
            &presets,
            &mut last_recommendation,
            &mut last_foreground,
            &on_event,
        );

        // 间隔 800ms；期间若被停用/停止/预设更新则立即响应。
        let deadline = Instant::now() + POLL_INTERVAL;
        let mut g = shared.state.lock().unwrap_or_else(|p| p.into_inner());
        loop {
            if g.stop || !g.active || g.presets_gen != seen_gen {
                break;
            }
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let (ng, timeout) = shared
                .cv
                .wait_timeout(g, deadline - now)
                .unwrap_or_else(|p| p.into_inner());
            g = ng;
            if timeout.timed_out() {
                break;
            }
        }
    }
}

fn check_once<F>(
    presets: &[AgentPreset],
    last: &mut Option<String>,
    last_foreground: &mut Option<String>,
    on_event: &F,
) where
    F: Fn(WindowEvent),
{
    let Some((process_name, title)) = foreground_window_info() else {
        return;
    };
    let rec = match_preset(presets, &process_name, &title).map(|s| s.to_string());
    let key = format!("{process_name}\u{1f}{title}\u{1f}{}", rec.clone().unwrap_or_default());
    if last_foreground.as_deref() != Some(key.as_str()) {
        *last_foreground = Some(key);
        on_event(WindowEvent::ForegroundChanged {
            preset_id: rec.clone(),
            process_name,
            window_title: title.clone(),
        });
    }
    if rec != *last {
        *last = rec.clone();
        if let Some(preset_id) = rec {
            on_event(WindowEvent::PresetRecommended {
                preset_id,
                window_title: title,
            });
        }
    }
}

/// 获取当前前景窗口的 `(进程名, 窗口标题)`。
pub fn foreground_window_info() -> Option<(String, String)> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }
        let mut pid: u32 = 0;
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let process_name = process_name_of(pid).unwrap_or_default();
        let title_len = GetWindowTextLengthW(hwnd);
        let title = if title_len > 0 {
            let mut buf = vec![0u16; (title_len as usize + 1).min(TITLE_LIMIT)];
            let n = GetWindowTextW(hwnd, &mut buf);
            let n = (n.max(0) as usize).min(buf.len());
            String::from_utf16_lossy(&buf[..n])
        } else {
            String::new()
        };
        Some((process_name, title))
    }
}

fn process_name_of(pid: u32) -> Option<String> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let res = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_FORMAT(0),
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(handle);
        res.ok()?;
        let full = String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())]);
        let name = Path::new(&full)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&full);
        Some(name.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vibemote_core::presets::builtin_presets;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn inactive_watcher_stays_idle_and_stops_cleanly() {
        let calls = Arc::new(AtomicUsize::new(0));
        let c2 = Arc::clone(&calls);
        let h = WindowWatchHandle::spawn(builtin_presets(), move |_ev| {
            c2.fetch_add(1, Ordering::SeqCst);
        });
        // 未激活：不应触发任何事件
        thread::sleep(Duration::from_millis(120));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        h.set_presets(builtin_presets());
        h.set_active(true);
        // 等待在途首次检查产生事件（或无前景窗口时等满 2 秒）
        let deadline = Instant::now() + Duration::from_secs(2);
        while calls.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        h.set_active(false);
        // 给在途检查收尾时间后记录计数；超过一个轮询周期后不应再增长
        thread::sleep(Duration::from_millis(150));
        let quiet = calls.load(Ordering::SeqCst);
        thread::sleep(Duration::from_millis(900));
        assert_eq!(
            calls.load(Ordering::SeqCst),
            quiet,
            "停用后不应继续轮询触发事件"
        );
        h.stop();
    }

    #[test]
    fn foreground_probe_does_not_panic() {
        let _ = foreground_window_info();
    }
}
