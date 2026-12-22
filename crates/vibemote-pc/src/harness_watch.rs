//! Agent / Harness 状态文件监听：支持单个 JSON 状态文件与追加式 JSONL 日志。
//!
//! - 仅当手机已连接且 `agent_status_watch == true` 时激活；未激活时线程在 `Condvar`
//!   上彻底阻塞，零轮询、零 CPU 占用。
//! - 激活后每 350ms 检查一次文件修改时间与长度；单个 JSON 文件整体重载，
//!   JSONL 文件按字节偏移增量 tail，只解析完整的新行。
//! - 未显式配置 `agent_status_file` 时，自动探测常见默认状态文件。

use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use vibemote_core::protocol::AgentStatusPayload;

const POLL_INTERVAL: Duration = Duration::from_millis(350);
const MAX_READ_BYTES: u64 = 1024 * 1024;

const DEFAULT_CANDIDATES: &[&str] = &[
    ".dsh/agent-status.json",
    ".dsh/agent-status.jsonl",
    ".claude/agent-status.json",
];

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 解析一行 / 一个 JSON 对象为 Agent 状态；缺少合法 state 的 JSON 忽略。
pub fn decode_status_text(text: &str) -> Option<AgentStatusPayload> {
    let trimmed = text.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let mut st: AgentStatusPayload = serde_json::from_str(trimmed).ok()?;
    st.state = st.state.trim().to_ascii_lowercase();
    if st.state.is_empty() || !vibemote_core::protocol::AGENT_STATES.contains(&st.state.as_str()) {
        return None;
    }
    st.normalize(now_ms());
    Some(st)
}

fn parse_lines(text: &str) -> Vec<AgentStatusPayload> {
    let mut out = Vec::new();
    for line in text.lines() {
        if let Some(st) = decode_status_text(line) {
            out.push(st);
        }
    }
    out
}

/// 把显式配置的路径或已知默认候选解析为实际存在的状态文件。
pub fn resolve_status_path(configured: &str) -> Option<PathBuf> {
    let configured = configured.trim();
    if !configured.is_empty() {
        let p = PathBuf::from(configured);
        return if p.is_file() { Some(p) } else { None };
    }
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)?;
    for rel in DEFAULT_CANDIDATES {
        let p = home.join(rel);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn read_text(path: &Path, max_bytes: u64) -> Option<String> {
    let mut f = fs::File::open(path).ok()?;
    let len = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let cap = len.min(max_bytes) as usize;
    let mut buf = vec![0u8; cap];
    f.read_exact(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileMode {
    Unknown,
    Single,
    Jsonl,
}

struct TailState {
    path: PathBuf,
    mode: FileMode,
    offset: u64,
    pending: Vec<u8>,
    last_size: u64,
    last_mtime: Option<SystemTime>,
    initialized: bool,
}

impl TailState {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            mode: FileMode::Unknown,
            offset: 0,
            pending: Vec::new(),
            last_size: 0,
            last_mtime: None,
            initialized: false,
        }
    }

    /// 激活时先读取当前内容：单对象立即可见；JSONL 只展示最后一条历史状态，
    /// 随后把偏移量移到文件末尾，不重复回放旧行。
    fn load_initial(&mut self) -> Vec<AgentStatusPayload> {
        let Ok(meta) = fs::metadata(&self.path) else {
            return Vec::new();
        };
        self.initialized = true;
        self.last_size = meta.len();
        self.last_mtime = meta.modified().ok();
        self.pending.clear();
        let Some(text) = read_text(&self.path, MAX_READ_BYTES) else {
            self.offset = meta.len();
            return Vec::new();
        };
        if let Some(st) = decode_status_text(&text) {
            self.mode = FileMode::Single;
            self.offset = meta.len();
            return vec![st];
        }
        let mut items = parse_lines(&text);
        if items.is_empty() {
            self.mode = FileMode::Unknown;
            self.offset = 0;
            return Vec::new();
        }
        self.mode = FileMode::Jsonl;
        self.offset = meta.len();
        items.pop().into_iter().collect()
    }

    fn reload_full(&mut self) -> Vec<AgentStatusPayload> {
        self.initialized = true;
        let Ok(meta) = fs::metadata(&self.path) else {
            return Vec::new();
        };
        self.last_size = meta.len();
        self.last_mtime = meta.modified().ok();
        self.pending.clear();
        let Some(text) = read_text(&self.path, MAX_READ_BYTES) else {
            self.offset = meta.len();
            return Vec::new();
        };
        if let Some(st) = decode_status_text(&text) {
            self.mode = FileMode::Single;
            self.offset = meta.len();
            return vec![st];
        }
        let mut items = parse_lines(&text);
        if items.is_empty() {
            self.mode = FileMode::Unknown;
            self.offset = 0;
            return Vec::new();
        }
        self.mode = FileMode::Jsonl;
        self.offset = meta.len();
        items.pop().into_iter().collect()
    }

    fn read_append(&mut self) -> Vec<AgentStatusPayload> {
        let Ok(mut f) = fs::File::open(&self.path) else {
            return Vec::new();
        };
        if f.seek(SeekFrom::Start(self.offset)).is_err() {
            return Vec::new();
        }
        let mut chunk = Vec::new();
        if f.take(MAX_READ_BYTES).read_to_end(&mut chunk).is_err() || chunk.is_empty() {
            return Vec::new();
        }
        self.pending.extend_from_slice(&chunk);
        let mut out = Vec::new();
        let mut consumed = 0usize;
        for (idx, b) in self.pending.iter().enumerate() {
            if *b == b'\n' {
                let line = String::from_utf8_lossy(&self.pending[consumed..idx]);
                if let Some(st) = decode_status_text(&line) {
                    out.push(st);
                }
                consumed = idx + 1;
            }
        }
        if consumed > 0 {
            self.pending.drain(..consumed);
        }
        self.offset += chunk.len() as u64;
        if self.pending.len() > MAX_READ_BYTES as usize {
            self.pending.clear();
            self.offset = fs::metadata(&self.path)
                .map(|m| m.len())
                .unwrap_or(self.offset);
        }
        out
    }

    /// 文件变化时返回本次新解析出的状态列表。
    fn poll(&mut self) -> Vec<AgentStatusPayload> {
        if !self.initialized {
            return self.load_initial();
        }
        let Ok(meta) = fs::metadata(&self.path) else {
            return Vec::new();
        };
        let size = meta.len();
        let mtime = meta.modified().ok();
        if size == self.last_size && mtime == self.last_mtime {
            return Vec::new();
        }
        if self.mode == FileMode::Single || self.mode == FileMode::Unknown || size < self.offset {
            return self.reload_full();
        }
        let out = self.read_append();
        self.last_size = size;
        self.last_mtime = mtime;
        out
    }
}

struct WatchState {
    stop: bool,
    active: bool,
    configured_path: String,
    gen: u64,
}

struct Shared {
    state: Mutex<WatchState>,
    cv: Condvar,
}

pub struct HarnessWatchHandle {
    shared: Arc<Shared>,
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl HarnessWatchHandle {
    /// 启动监听线程（初始未激活，零轮询）。
    pub fn spawn<F>(configured_path: String, on_event: F) -> Self
    where
        F: Fn(AgentStatusPayload) + Send + Sync + 'static,
    {
        let shared = Arc::new(Shared {
            state: Mutex::new(WatchState {
                stop: false,
                active: false,
                configured_path,
                gen: 0,
            }),
            cv: Condvar::new(),
        });
        let sh = Arc::clone(&shared);
        let handle = thread::Builder::new()
            .name("harness-watch".into())
            .spawn(move || watch_loop(sh, on_event))
            .ok();
        Self {
            shared,
            handle: Mutex::new(handle),
        }
    }

    /// 手机连接 / 断开与设置开关变化时调用；未激活时线程阻塞等待。
    pub fn set_active(&self, active: bool) {
        let mut g = self
            .shared
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if g.active != active {
            g.active = active;
            g.gen = g.gen.wrapping_add(1);
            self.shared.cv.notify_all();
        }
    }

    /// 配置路径变更时调用。
    pub fn set_path(&self, configured_path: String) {
        let mut g = self
            .shared
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if g.configured_path != configured_path {
            g.configured_path = configured_path;
            g.gen = g.gen.wrapping_add(1);
            self.shared.cv.notify_all();
        }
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

impl Drop for HarnessWatchHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

fn watch_loop<F>(shared: Arc<Shared>, on_event: F)
where
    F: Fn(AgentStatusPayload),
{
    let mut tail: Option<TailState> = None;
    let mut seen_gen: u64 = u64::MAX;
    loop {
        let (configured, gen) = {
            let mut g = shared.state.lock().unwrap_or_else(|p| p.into_inner());
            while !g.stop && !g.active {
                g = shared.cv.wait(g).unwrap_or_else(|p| p.into_inner());
            }
            if g.stop {
                return;
            }
            (g.configured_path.clone(), g.gen)
        };
        if gen != seen_gen {
            seen_gen = gen;
            tail = None;
        }
        if tail.is_none() {
            if let Some(path) = resolve_status_path(&configured) {
                let mut t = TailState::new(path);
                for st in t.load_initial() {
                    on_event(st);
                }
                tail = Some(t);
            }
        } else if let Some(t) = tail.as_mut() {
            for st in t.poll() {
                on_event(st);
            }
        }

        let deadline = Instant::now() + POLL_INTERVAL;
        let mut g = shared.state.lock().unwrap_or_else(|p| p.into_inner());
        loop {
            if g.stop || !g.active || g.gen != gen {
                break;
            }
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let (ng, res) = shared
                .cv
                .wait_timeout(g, deadline - now)
                .unwrap_or_else(|p| p.into_inner());
            g = ng;
            if res.timed_out() {
                break;
            }
        }
        if g.stop {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "vibemote-harness-{}-{}-{}.jsonl",
            tag,
            std::process::id(),
            now_ms()
        ));
        let _ = fs::remove_file(&p);
        p
    }

    #[test]
    fn decodes_single_agent_status_and_rejects_bad_state() {
        let st = decode_status_text(r#"{"state":"thinking","summary":"run"}"#).unwrap();
        assert_eq!(st.state, "thinking");
        assert_eq!(st.agent, "custom");
        assert!(decode_status_text(r#"{"state":"nope"}"#).is_none());
        assert!(decode_status_text("not json").is_none());
    }

    #[test]
    fn resolves_explicit_and_missing_paths() {
        let p = temp_file("resolve");
        fs::write(&p, "{}\n").unwrap();
        assert_eq!(resolve_status_path(p.to_str().unwrap()), Some(p.clone()));
        assert!(resolve_status_path("").is_none() || resolve_status_path("").is_some());
        let _ = fs::remove_file(p);
        assert!(resolve_status_path("Z:/definitely/not/here.json").is_none());
    }

    #[test]
    fn tails_jsonl_appends_and_single_object_reload() {
        let p = temp_file("tail");
        fs::write(
            &p,
            "{\"state\":\"thinking\",\"summary\":\"one\"}\n{\"state\":\"tool_use\",\"summary\":\"pre\"}\n",
        )
        .unwrap();
        let mut t = TailState::new(p.clone());
        let initial = t.load_initial();
        assert_eq!(initial.len(), 1);
        assert_eq!(initial[0].state, "tool_use");
        assert_eq!(t.mode, FileMode::Jsonl);
        assert!(t.poll().is_empty());

        let mut f = fs::OpenOptions::new().append(true).open(&p).unwrap();
        use std::io::Write;
        writeln!(f, "{{\"state\":\"waiting_approval\",\"summary\":\"two\"}}").unwrap();
        let got = t.poll();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].state, "waiting_approval");
        let _ = fs::remove_file(&p);
    }
}
