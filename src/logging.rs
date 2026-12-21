//! 极简日志：写程序目录的 `client.log` 并打印到控制台（若存在）。

use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::System::SystemInformation::GetLocalTime;

static LOG: OnceLock<Mutex<LogState>> = OnceLock::new();
static RECENT: OnceLock<Mutex<VecDeque<String>>> = OnceLock::new();
const RECENT_CAP: usize = 300;

struct LogState {
    path: PathBuf,
    file: Option<fs::File>,
}

fn stamp() -> String {
    let st: SYSTEMTIME = unsafe { GetLocalTime() };
    format!(
        "{:02}:{:02}:{:02}",
        st.wHour.min(23),
        st.wMinute.min(59),
        st.wSecond.min(59)
    )
}

pub fn init(path: PathBuf) {
    let _ = fs::create_dir_all(path.parent().unwrap_or(std::path::Path::new(".")));
    // 超过 1MB 就重开一个，别无限增长
    if let Ok(m) = fs::metadata(&path) {
        if m.len() > 1024 * 1024 {
            let _ = fs::remove_file(&path);
        }
    }
    LOG.get_or_init(|| {
        Mutex::new(LogState {
            path: path.clone(),
            file: None,
        })
    });
    // 进程内日志环形缓冲：给网页控制台「日志」页做实时 tail
    // （init 在单进程里只调用一次，若重复调用则保留已有缓冲不清空）
    RECENT.get_or_init(|| Mutex::new(VecDeque::with_capacity(RECENT_CAP)));
}

/// 最近 N 条日志（已带 `[HH:MM:SS]` 时间戳），供网页控制台轮询。
pub fn recent_logs() -> Vec<String> {
    RECENT
        .get()
        .and_then(|m| m.lock().ok().map(|g| g.iter().cloned().collect()))
        .unwrap_or_default()
}

pub fn info(msg: &str) {
    let line = format!("[{}] {}", stamp(), msg);
    println!("{line}");
    if let Some(r) = RECENT.get() {
        if let Ok(mut g) = r.lock() {
            if g.len() >= RECENT_CAP {
                g.pop_front();
            }
            g.push_back(line.clone());
        }
    }
    if let Some(m) = LOG.get() {
        if let Ok(mut g) = m.lock() {
            if g.file.is_none() {
                g.file = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&g.path)
                    .ok();
            }
            if let Some(f) = g.file.as_mut() {
                let _ = writeln!(f, "{line}");
                let _ = f.flush();
            }
        }
    }
}

pub fn log_path() -> PathBuf {
    LOG.get()
        .and_then(|m| m.lock().ok().map(|g| g.path.clone()))
        .unwrap_or_else(|| PathBuf::from("client.log"))
}
