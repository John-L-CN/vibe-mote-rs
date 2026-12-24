#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! VibeMote RS —— 双形态遥控器：
//! - Google TV / Chromecast 蓝牙遥控器 → 豆包输入法 ASR 直连（ATVV/ADPCM）；
//! - Android 5.0+ 手机作为 Vibe Coding 遥控器（WiFi / USB WebSocket 与蓝牙 SPP 统一接入本机服务端）。
//!
//! 长按语音键：
//!   遥控器/手机麦克风 → 16k PCM → 豆包 ASR WebSocket
//!   → 中间结果实时打进当前输入框（最小 diff 替换）
//!   → 屏幕底部固定出现输入法风格的悬浮麦克风标志（随音量跳动的波形）
//! 松开：
//!   FinishSession → 最终识别文本 → 豆包「二次纠错 / 智能文字整理」→ 替换成最终版。
//!
//! PC 端统一由 [`DaemonState`] 调度：BLE 遥控器、USBPcap 普通按键、手机 WebSocket 服务端、
//! 前景窗口自动跟随、ASR/润色/上屏/悬浮窗状态机全部共用同一套入口（on_voice_* / on_macro / on_scroll）。

mod audio;
mod bt_server;
mod config;
mod console;
mod doubao;
mod harness_watch;
mod input;
mod keys;
mod logging;
mod overlay;
mod remote;
mod server;
mod window_watch;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use audio::AudioPipeline;
use config::Config;
use console::Console;
use doubao::{
    ChatTurn, DoubaoClient, StreamOptions, StreamResult, StreamSession, DEFAULT_BUILTIN_HOTWORDS,
};
use input::{StreamingTyper, TyperWorker};
use overlay::{Overlay, OverlayState, TrayStatus, UiEvent};
use vibemote_core::presets::{self, ActionButton, AgentPreset, MacroStep};
use vibemote_core::protocol::{AgentStatusPayload, ClientMsg, ServerMsg};

/// 最长单次聆听时长：超过后仍没收到遥控器的松开事件，就自动结束（兜底）
const MAX_LISTEN: Duration = Duration::from_secs(120);
/// 松手后等待最终识别/润色的最长时间：超过就取消并收起悬浮标志
const MAX_POLISH: Duration = Duration::from_secs(25);
/// 松手后继续收尾部音频的宽限：状态帧可能比最后几帧音频更早到
const RELEASE_TAIL_GRACE: Duration = Duration::from_millis(180);
/// 按住期间超过这个时间没有收到任何音频帧：认为松开帧丢了，自动按松开收尾
const NO_AUDIO_RELEASE: Duration = Duration::from_millis(3000);
/// 排队等上一段收尾时最多缓存多少帧音频（20ms/帧，约 60 秒）
const MAX_PENDING_AUDIO_CHUNKS: usize = 3000;
/// 按住期间服务端连续返回空白结果时，最多自动续接的次数（防止极端情况无限空转）
const MAX_EMPTY_RESTARTS: u32 = 6;
/// 松开宽限期内忽略极短时间内的回弹 0x04 抖动
const PRESS_BOUNCE_GUARD: Duration = Duration::from_millis(80);
/// 普通按键禁用时的控制台状态提示
const KEYS_DISABLED_MSG: &str = "普通按键已禁用（可在按键页开启）";
/// 手机 State 电平推送最小间隔
const MOBILE_STATE_MIN_INTERVAL: Duration = Duration::from_millis(100);

fn unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 语音输入源：实体遥控器与手机端严格隔离，互不掐断、互不串音。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VoiceSource {
    Remote,
    Mobile,
}

/// 异源语音正在活跃或排队时，新的按下必须被忽略（双端互不掐断）。
fn is_foreign_voice_start(
    voice_source: Option<VoiceSource>,
    pending_source: Option<VoiceSource>,
    source: VoiceSource,
) -> bool {
    voice_source.map(|cur| cur != source).unwrap_or(false)
        || pending_source.map(|p| p != source).unwrap_or(false)
}

/// 异源松手事件必须被忽略：只允许结束同源活跃会话。
fn is_foreign_voice_end(
    active: bool,
    voice_source: Option<VoiceSource>,
    source: VoiceSource,
) -> bool {
    active && voice_source.is_some() && voice_source != Some(source)
}

/// 手机端语音活跃（或手机段排队中）时忽略遥控器音频，绝不串音。
fn remote_audio_ignored(
    voice_source: Option<VoiceSource>,
    pending_source: Option<VoiceSource>,
) -> bool {
    voice_source == Some(VoiceSource::Mobile)
        || (voice_source.is_none() && pending_source == Some(VoiceSource::Mobile))
}

/// 遥控器语音活跃（或遥控器段排队中）时忽略手机 PCM，绝不串音。
fn mobile_pcm_ignored(
    voice_source: Option<VoiceSource>,
    pending_source: Option<VoiceSource>,
) -> bool {
    voice_source == Some(VoiceSource::Remote)
        || (voice_source.is_none() && pending_source == Some(VoiceSource::Remote))
}

/// 当前语音 / 会话是否属于指定输入源（断线收尾判定用）。
fn source_owns_voice(voice_source: Option<VoiceSource>, source: VoiceSource) -> bool {
    voice_source == Some(source)
}

/// 排队段是否属于指定输入源（断线仅清同源 pending）。
fn pending_belongs_to(pending_source: Option<VoiceSource>, source: VoiceSource) -> bool {
    pending_source == Some(source)
}

/// 上一段还在收尾（识别/润色）时新按下的语音键：先把这段的音频缓存下来，
/// 等上一段最终文字上屏后再开新会话，避免把上一段的尾巴直接取消掉。
struct PendingPress {
    audio: VecDeque<Vec<u8>>,
    released: bool,
    release_at: Option<Instant>,
    flushed: bool,
    source: VoiceSource,
}

enum AsrEvent {
    Partial {
        gen: u64,
        text: String,
        #[allow(dead_code)]
        is_final: bool,
    },
    Done {
        gen: u64,
        result: StreamResult,
    },
}

enum AppEvent {
    Ui(UiEvent),
    Remote(remote::RemoteEvent),
    Key(keys::KeyEvent),
    Asr(AsrEvent),
    TyperLog(String),
    Mobile(server::MobileEvent),
    Window(window_watch::WindowEvent),
    AgentStatus(AgentStatusPayload),
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(|s| s.as_str()) {
        Some("--version") => {
            println!("vibe-mote-rs {}", env!("CARGO_PKG_VERSION"));
        }
        Some("--demo-overlay") => {
            let secs = args
                .get(2)
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(4);
            demo_overlay(secs);
        }
        Some("--demo-type") => demo_type(),
        Some("register") => cmd_register(),
        Some("organize") => cmd_organize(args.get(2).map(|s| s.as_str()).unwrap_or("")),
        Some("--transcribe") | Some("transcribe") => {
            let wav = args.get(2).cloned().unwrap_or_default();
            let organize = args.iter().any(|a| a == "--organize");
            cmd_transcribe(&wav, organize);
        }
        _ => {
            let silent = args.iter().any(|a| a == "--silent");
            run_daemon(silent);
        }
    }
}

fn cmd_register() {
    let client = DoubaoClient::new(config::creds_path());
    match client.ensure_creds(true) {
        Ok(c) => println!(
            "device_id={} token={}…",
            c.device_id,
            &c.token[..c.token.len().min(6)]
        ),
        Err(e) => {
            eprintln!("错误：{e}");
            std::process::exit(1);
        }
    }
}

fn cmd_organize(text: &str) {
    let client = DoubaoClient::new(config::creds_path());
    match client.organize(text, false, false, None) {
        Ok(t) => println!("{t}"),
        Err(e) => {
            eprintln!("错误：{e}");
            std::process::exit(1);
        }
    }
}

fn cmd_transcribe(wav: &str, organize: bool) {
    let pcm = match doubao::read_wav_pcm(&PathBuf::from(wav)) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("错误：{e}");
            std::process::exit(1);
        }
    };
    let client = Arc::new(DoubaoClient::new(config::creds_path()));
    let mut opts = StreamOptions::default();
    opts.organize = organize;
    let t0 = Instant::now();
    match client.transcribe_pcm(&pcm, opts) {
        Ok(r) => {
            if let Some(e) = r.error {
                eprintln!("错误：{e}");
                std::process::exit(1);
            }
            if let Some(oe) = &r.organize_error {
                eprintln!("二次纠错失败（已沿用原文）：{oe}");
            }
            println!("[{}ms] {}", t0.elapsed().as_millis(), r.final_text);
        }
        Err(e) => {
            eprintln!("错误：{e}");
            std::process::exit(1);
        }
    }
}

/// 无遥控器时预览悬浮麦克风标志：`vibe-mote-rs --demo-overlay 5`
fn demo_overlay(secs: u64) {
    let _ = config::log_path();
    let (ov, rx) = Overlay::spawn();
    ov.show(OverlayState::Listening);
    let t0 = Instant::now();
    let mut polished = false;
    while t0.elapsed() < Duration::from_secs(secs) {
        let t = t0.elapsed().as_secs_f32();
        if !polished && t > secs as f32 * 0.55 {
            ov.set_state(OverlayState::Polishing);
            polished = true;
        }
        ov.set_level(((t * 6.0).sin().abs() * 0.85 + 0.15).min(1.0));
        while let Ok(ev) = rx.try_recv() {
            if matches!(ev, UiEvent::Quit) {
                ov.shutdown();
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    ov.hide();
    std::thread::sleep(Duration::from_millis(300));
    ov.shutdown();
    std::thread::sleep(Duration::from_millis(200));
}

/// 验证流式替换上屏（需要先把光标放进任意可编辑文本框）：
/// 模拟"牙牙宝贝 → … → 最终整句"的最小 diff 替换。
fn demo_type() {
    let mut typer = StreamingTyper::new();
    let steps = [
        "牙牙宝贝",
        "牙牙宝贝，快坐好",
        "雅雅宝贝，快坐好，我们今",
        "雅雅宝贝，快坐好，我们今天要讲一个软乎乎的故事。",
    ];
    std::thread::sleep(Duration::from_millis(350));
    for s in steps {
        let _ = typer.replace_all(s);
        std::thread::sleep(Duration::from_millis(180));
    }
    std::thread::sleep(Duration::from_millis(150));
}

/// 历史上下文最多保留最近 20 条（与豆包输入法 AsrContext 一致）
const MAX_CHAT_HISTORY: usize = 20;

fn effective_hotwords(cfg: &Config) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for w in &cfg.hotwords {
        let t = w.trim();
        if !t.is_empty() && seen.insert(t.to_ascii_lowercase()) {
            out.push(t.to_string());
        }
    }
    if cfg.builtin_hotwords {
        for &w in DEFAULT_BUILTIN_HOTWORDS {
            if seen.insert(w.to_ascii_lowercase()) {
                out.push(w.to_string());
            }
        }
    }
    out
}

fn stream_opts(cfg: &Config, history: &VecDeque<ChatTurn>) -> StreamOptions {
    let chat_history = if cfg.context_history {
        history.iter().cloned().collect()
    } else {
        Vec::new()
    };
    StreamOptions {
        organize: cfg.organize,
        space_cn_en_nb: cfg.space_cn_en_nb,
        space_newline: cfg.space_newline,
        app_name: cfg.app_name.clone(),
        chat_history,
        hotwords: effective_hotwords(cfg),
        timeout: Duration::from_secs(130),
        connect_timeout: Duration::from_secs(12),
    }
}

fn start_session(
    client: &Arc<DoubaoClient>,
    cfg: &Config,
    history: &VecDeque<ChatTurn>,
    app_tx: &mpsc::Sender<AppEvent>,
    gen: u64,
) -> Arc<StreamSession> {
    let txp = app_tx.clone();
    let on_partial: doubao::PartialFn = Arc::new(move |text: &str, is_final: bool| {
        let _ = txp.send(AppEvent::Asr(AsrEvent::Partial {
            gen,
            text: text.to_string(),
            is_final,
        }));
    });
    let txd = app_tx.clone();
    let on_done: doubao::DoneFn = Arc::new(move |result: StreamResult| {
        let _ = txd.send(AppEvent::Asr(AsrEvent::Done { gen, result }));
    });
    client.open_stream(stream_opts(cfg, history), Some(on_partial), on_done)
}

fn open_in_notepad(path: &std::path::Path) {
    let _ = Command::new("notepad.exe").arg(path).spawn();
}

fn open_browser(url: &str) {
    let _ = Command::new("rundll32.exe")
        .arg("url.dll,FileProtocolHandler")
        .arg(url)
        .spawn();
}

// ============================================================ 统一守护状态机

struct DaemonState {
    cfg: Config,
    client: Arc<DoubaoClient>,
    typer_worker: TyperWorker,
    overlay: Overlay,
    console: Option<Console>,
    app_tx: mpsc::Sender<AppEvent>,
    remote_handle: Arc<remote::RemoteHandle>,
    keys_handle: Option<Arc<keys::KeysHandle>>,
    pipeline: AudioPipeline,
    pre_roll: VecDeque<Vec<u8>>,
    chat_history: VecDeque<ChatTurn>,
    last_partial_sent: String,
    active: bool,
    current: Option<Arc<StreamSession>>,
    current_gen: u64,
    connected: bool,
    last_remote_msg: String,
    error_hide_at: Option<Instant>,
    listen_started_at: Option<Instant>,
    finish_started_at: Option<Instant>,
    release_at: Option<Instant>,
    last_audio_at: Option<Instant>,
    empty_restarts: u32,
    pending: Option<PendingPress>,
    held_scroll: Option<(&'static str, String, Instant)>,
    running: bool,
    /// 当前活跃 / 排队语音的输入源（空闲时为 None）。
    voice_source: Option<VoiceSource>,
    // ---- 手机端（WiFi / USB / 蓝牙 SPP）----
    mobile: Option<server::MobileServer>,
    broadcaster: Option<server::MobileBroadcaster>,
    bt: Option<bt_server::BtSppServer>,
    mobile_connected: bool,
    /// 当前手机连接方式：`"ws"`（WiFi / USB）或 `"bt_spp"`（蓝牙串口）。
    mobile_transport: String,
    mobile_client_id: Option<u64>,
    mobile_client_name: String,
    mobile_locked: bool,
    mobile_rtt_ms: Option<u32>,
    mobile_last_state_push: Instant,
    mobile_last_state_key: String,
    mobile_partial: String,
    mobile_final: String,
    mobile_error: Option<String>,
    presets: Vec<AgentPreset>,
    window_watch: window_watch::WindowWatchHandle,
    harness_watch: harness_watch::HarnessWatchHandle,
    /// 显式 Agent 状态 + TTL 过期时刻（None = 直到下次覆盖）。
    agent_status: Option<(AgentStatusPayload, Option<Instant>)>,
    /// 最近一次下发的 window 兜底状态（去重用）。
    last_window_fallback: String,
}

impl DaemonState {
    fn launch_session(
        &self,
        gen: u64,
        chunks: impl IntoIterator<Item = Vec<u8>>,
    ) -> Arc<StreamSession> {
        let sess = start_session(&self.client, &self.cfg, &self.chat_history, &self.app_tx, gen);
        for c in chunks {
            sess.feed(&c);
        }
        sess.start();
        sess
    }

    /// 空状态下开始一段全新的语音会话（遥控器按下 / 手机 VoiceStart 共用）。
    fn begin_fresh_session(&mut self, source: VoiceSource) {
        self.voice_source = Some(source);
        self.error_hide_at = None;
        self.release_at = None;
        self.finish_started_at = None;
        self.empty_restarts = 0;
        self.current_gen = self.current_gen.wrapping_add(1);
        let gen = self.current_gen;
        self.last_partial_sent.clear();
        self.typer_worker.reset(gen);
        let chunks: Vec<Vec<u8>> = self.pre_roll.drain(..).collect();
        let sess = self.launch_session(gen, chunks);
        self.current = Some(sess);
        self.active = true;
        self.listen_started_at = Some(Instant::now());
        self.last_audio_at = Some(Instant::now());
        self.mobile_partial.clear();
        self.mobile_error = None;
        if self.cfg.overlay {
            self.overlay.show(OverlayState::Listening);
            self.overlay.set_level(self.pipeline.level());
        }
        if let Some(c) = &self.console {
            c.update(|s| {
                s.phase = "listening".into();
                s.partial.clear();
                s.last_error = None;
            });
        }
    }

    /// 统一语音开始入口（Google TV 遥控器状态帧 0x04 / 手机 ClientMsg::VoiceStart）。
    pub fn on_voice_start(&mut self, source: VoiceSource) {
        // 异源语音进行中（活跃或排队）：忽略新按下，绝不掐断对方会话
        if is_foreign_voice_start(
            self.voice_source,
            self.pending.as_ref().map(|p| p.source),
            source,
        ) {
            logging::info(match source {
                VoiceSource::Remote => "语音：忽略遥控器按下（手机端语音进行中）",
                VoiceSource::Mobile => "语音：忽略手机按下（实体遥控器语音进行中）",
            });
            return;
        }
        if self.current.is_none() && self.pending.is_none() {
            self.begin_fresh_session(source);
            logging::info("语音：▼ 开始（按住说话）");
            return;
        }
        if let Some(p) = self.pending.as_mut() {
            if p.source != source {
                return;
            }
            // 排队段处于 release_at 宽限期内且在 80ms 回弹防抖内，忽略抖动；否则按重按处理
            if p.release_at
                .map(|t| t.elapsed() < PRESS_BOUNCE_GUARD)
                .unwrap_or(false)
            {
                return;
            }
            p.release_at = None;
            p.released = false;
            p.flushed = false;
            return;
        }
        if self
            .release_at
            .map(|t| t.elapsed() < PRESS_BOUNCE_GUARD)
            .unwrap_or(false)
        {
            // 刚松手 80ms 内收到的 0x04 多为微动开关回弹抖动，忽略
            return;
        }
        // 上一段还在聆听/收尾时又按下了：先收尾上一段，再把新段音频排队缓存起来。
        if self.active {
            logging::info("语音：再次收到按下事件（上一段尚未结束）—— 先收尾上一段，再排队新一段");
            self.finish_session(true);
            self.release_at = None;
            self.listen_started_at = None;
            self.finish_started_at = Some(Instant::now());
            if let Some(c) = &self.console {
                c.update(|s| s.phase = "polishing".into());
            }
        }
        let mut audio = VecDeque::new();
        while let Some(ch) = self.pre_roll.pop_front() {
            audio.push_back(ch);
        }
        self.pending = Some(PendingPress {
            audio,
            released: false,
            release_at: None,
            flushed: false,
            source,
        });
        logging::info("语音：新按下已排队，上一段收尾后立即开始");
    }

    /// 统一语音松开入口（遥控器状态帧 0x00 / 手机 ClientMsg::VoiceEnd）。
    pub fn on_voice_end(&mut self, source: VoiceSource) {
        // 异源松手事件忽略：只处理同源活跃会话，绝不提前结束对方会话
        if is_foreign_voice_end(self.active, self.voice_source, source) {
            return;
        }
        if self.active && source_owns_voice(self.voice_source, source) && self.release_at.is_none() {
            // 不立刻 finish：再收 180ms 尾巴音频，防止最后几帧被切掉
            logging::info("语音：▲ 松开（开始校验 / 二次纠错）");
            self.release_at = Some(Instant::now());
            if self.cfg.overlay {
                self.overlay.set_state(OverlayState::Polishing);
            }
            if let Some(c) = &self.console {
                c.update(|s| s.phase = "polishing".into());
            }
        } else if let Some(p) = self.pending.as_mut() {
            if p.source == source && !p.released && p.release_at.is_none() {
                p.release_at = Some(Instant::now());
                logging::info("语音：▲ 松开（排队段收尾宽限中，等上一段完成后一起识别）");
            }
        }
    }

    /// 统一取消入口（托盘 / 控制台强制结束传 None；手机 ClientMsg::VoiceCancel 传 Some(Mobile)）。
    /// `only_source = Some(src)` 时仅在当前语音属于该源时取消，绝不误伤另一端正在进行的语音。
    pub fn on_voice_cancel(&mut self, only_source: Option<VoiceSource>) {
        if let Some(src) = only_source {
            let active_same = source_owns_voice(self.voice_source, src)
                && (self.active || self.current.is_some() || self.pending.is_some());
            let pending_same = pending_belongs_to(
                self.pending.as_ref().map(|p| p.source),
                src,
            );
            if !active_same && !pending_same {
                logging::info("语音：忽略异源取消事件");
                return;
            }
        }
        let had_session = self.active || self.current.is_some() || self.pending.is_some();
        self.active = false;
        if let Some(old) = self.current.take() {
            old.cancel();
        }
        self.pipeline.reset();
        self.pre_roll.clear();
        self.last_partial_sent.clear();
        self.current_gen = self.current_gen.wrapping_add(1);
        self.pending = None;
        self.voice_source = None;
        self.release_at = None;
        self.last_audio_at = None;
        self.empty_restarts = 0;
        self.error_hide_at = None;
        self.listen_started_at = None;
        self.finish_started_at = None;
        self.mobile_partial.clear();
        self.mobile_error = None;
        if self.cfg.overlay {
            self.overlay.hide();
        }
        logging::info(if had_session {
            "语音：已强制结束当前聆听 / 润色"
        } else {
            "语音：当前没有进行中的会话"
        });
        if let Some(c) = &self.console {
            c.update(|s| {
                s.phase = "idle".into();
                s.partial.clear();
            });
        }
    }

    /// 手机端 16 kHz PCM16 输入入口（WiFi / USB / 蓝牙 SPP 共用）。
    pub fn on_voice_pcm(&mut self, pcm16: &[u8]) {
        if pcm16.is_empty() {
            return;
        }
        // 遥控器语音进行中（或遥控器段排队中）忽略手机 PCM，绝不串音
        if mobile_pcm_ignored(self.voice_source, self.pending.as_ref().map(|p| p.source)) {
            return;
        }
        self.last_audio_at = Some(Instant::now());
        let chunks = self.pipeline.feed_pcm16(pcm16);
        let level = self.pipeline.level();
        self.route_audio_chunks(chunks, level);
    }

    fn on_remote_audio(&mut self, bytes: &[u8]) {
        // 手机语音进行中（或手机段排队中）忽略遥控器 ADPCM 音频，绝不串音
        if remote_audio_ignored(self.voice_source, self.pending.as_ref().map(|p| p.source)) {
            return;
        }
        self.last_audio_at = Some(Instant::now());
        let chunks = self.pipeline.feed_adpcm(bytes);
        let level = self.pipeline.level();
        self.route_audio_chunks(chunks, level);
    }

    fn route_audio_chunks(&mut self, chunks: Vec<Vec<u8>>, level: f32) {
        let show_level = self.cfg.overlay
            && (self.active
                || self
                    .pending
                    .as_ref()
                    .map(|p| !p.flushed)
                    .unwrap_or(false));
        if show_level {
            self.overlay.set_level(level);
        }
        for chunk in chunks {
            if self.active {
                if let Some(sess) = &self.current {
                    sess.feed(&chunk);
                }
            } else if let Some(p) = self.pending.as_mut().filter(|p| !p.flushed) {
                while p.audio.len() >= MAX_PENDING_AUDIO_CHUNKS {
                    p.audio.pop_front();
                }
                p.audio.push_back(chunk);
            } else {
                // 按下事件可能比第一帧音频晚到一点：留最近 160ms 音频做 pre-roll
                while self.pre_roll.len() >= 8 {
                    self.pre_roll.pop_front();
                }
                self.pre_roll.push_back(chunk);
            }
        }
    }

    /// 统一宏入口（手机 Macro / 动作触发最终都走这里）。
    pub fn on_macro(&mut self, steps: Vec<MacroStep>) {
        if steps.is_empty() {
            return;
        }
        logging::info(&format!("宏：执行 {} 步", steps.len()));
        keys::execute_macro_steps(steps, &self.typer_worker);
    }

    /// 统一直达滚轮入口（手机 Scroll 与滚轮对齐）。
    pub fn on_scroll(&mut self, delta: i32) {
        if keys::trigger_scroll_delta(delta) {
            logging::info(&format!("滚轮：{delta:+} 格"));
        } else {
            logging::info(&format!("滚轮：发送失败（delta={delta}）"));
        }
    }

    /// 统一动作触发入口（手机 ClientMsg::ActionTrigger）。
    pub fn on_action_trigger(&mut self, preset_id: &str, action_id: &str) {
        let presets = self.presets.clone();
        let fixed = presets::fixed_actions();
        let pid = if preset_id.trim().is_empty() {
            self.cfg.active_preset.as_str()
        } else {
            preset_id.trim()
        };
        if let Some(action) = presets::find_action(&presets, &fixed, pid, action_id) {
            let steps = action.steps.clone();
            let label = action.label.clone();
            logging::info(&format!("动作触发：{pid}/{action_id}（{label}）"));
            self.on_macro(steps);
        } else {
            logging::info(&format!("动作触发：未知动作 {pid}/{action_id}"));
        }
    }

    fn finish_session(&mut self, flush_pipeline: bool) {
        self.active = false;
        match self.current.clone() {
            Some(sess) => {
                if flush_pipeline {
                    if let Some(chunk) = self.pipeline.flush_tail() {
                        sess.feed(&chunk);
                    }
                    // 本段音频已结束：立刻重置 ADPCM/DC/HP/AGC 与 PCM framer，确保下一段开头干净
                    self.pipeline.reset();
                }
                sess.finish();
                if self.cfg.overlay {
                    self.overlay.set_state(OverlayState::Polishing);
                }
            }
            None => {
                if flush_pipeline {
                    self.pipeline.reset();
                }
                // 没有会话也要把标志收掉，避免残留的胶囊永远挂在屏幕上
                if self.cfg.overlay {
                    self.overlay.hide();
                }
            }
        }
    }

    fn flush_pending_tail(&mut self) {
        let Some(p) = self.pending.as_mut() else {
            return;
        };
        if p.flushed {
            return;
        }
        if let Some(chunk) = self.pipeline.flush_tail() {
            while p.audio.len() >= MAX_PENDING_AUDIO_CHUNKS {
                p.audio.pop_front();
            }
            p.audio.push_back(chunk);
        }
        self.pipeline.reset();
        p.flushed = true;
        p.released = true;
        p.release_at = None;
    }

    /// `keep_overlay`：本段结束后马上还会续接（仍按住自动续听 / 已排队的新按下），
    /// 此时不要把悬浮胶囊先隐藏再显示，避免"标志不见了一下又恢复"的闪烁。
    fn handle_done(&mut self, gen: u64, result: StreamResult, keep_overlay: bool) {
        let StreamResult {
            raw: _,
            final_text,
            error,
            organize_error,
            polished,
        } = result;
        if let Some(err) = error {
            logging::info(&format!("语音：识别失败 —— {err}"));
            self.typer_worker.clear(gen);
            if self.cfg.overlay {
                self.overlay.show(OverlayState::Error);
            }
            self.error_hide_at = Some(Instant::now() + Duration::from_millis(1500));
            self.mobile_partial.clear();
            self.mobile_error = Some(err.clone());
            if let Some(c) = &self.console {
                c.update(|s| {
                    s.phase = "error".into();
                    s.partial.clear();
                    s.last_error = Some(err.clone());
                });
            }
            return;
        }
        if let Some(oe) = &organize_error {
            logging::info(&format!("语音：⚠ 二次纠错失败，沿用原始识别 —— {oe}"));
        }
        let final_text = final_text.trim().to_string();
        if final_text.is_empty() {
            logging::info("语音：本段没有识别到语音（未输入文字）");
            self.mobile_partial.clear();
            self.mobile_final.clear();
            self.mobile_error = Some("没有识别到语音".into());
            if let Some(c) = &self.console {
                c.update(|s| {
                    s.phase = "idle".into();
                    s.partial.clear();
                    s.last_error = Some("没有识别到语音".into());
                });
            }
        } else {
            self.typer_worker.finalize(gen, final_text.clone());
            if polished {
                logging::info(&format!("语音：最终（已二次纠错）→ {final_text}"));
            } else {
                logging::info(&format!("语音：最终 → {final_text}"));
            }
            self.mobile_partial.clear();
            self.mobile_error = None;
            self.mobile_final = final_text.clone();
            if let Some(c) = &self.console {
                c.update(|s| {
                    s.phase = "idle".into();
                    s.partial.clear();
                    s.last_error = None;
                    s.last_text = final_text.clone();
                });
            }
        }
        if self.cfg.overlay && !keep_overlay && self.pending.is_none() {
            self.overlay.hide();
        }
    }

    fn sync_tray_status(&self) {
        let status = if self.error_hide_at.is_some() {
            TrayStatus::Error
        } else if self.active {
            TrayStatus::Listening
        } else if self.current.is_some() {
            TrayStatus::Polishing
        } else if self.connected || self.mobile_connected {
            TrayStatus::Ready
        } else {
            TrayStatus::Disconnected
        };
        self.overlay.set_tray_status(status);
    }

    // ---------------- 手机服务端 / 模板 ----------------

    fn welcome_ctx(&self) -> server::WelcomeContext {
        let mut ctx = server::WelcomeContext::new(
            self.cfg.active_preset.clone(),
            self.cfg.auto_follow_preset,
            self.presets.clone(),
        );
        ctx.agent_status = self.agent_status.as_ref().map(|(s, _)| s.clone());
        ctx
    }

    fn update_mobile_watch_active(&self) {
        self.window_watch.set_active(self.mobile_connected);
        self.harness_watch
            .set_active(self.mobile_connected && self.cfg.agent_status_watch);
    }

    fn sync_console_all(&self) {
        let Some(c) = &self.console else {
            return;
        };
        let actual_port = self
            .mobile
            .as_ref()
            .map(|m| m.port)
            .unwrap_or(self.cfg.mobile_port);
        let cfg = self.cfg.clone();
        let presets = self.presets.clone();
        let mobile_connected = self.mobile_connected;
        let mobile_client_name = self.mobile_client_name.clone();
        let mobile_rtt_ms = self.mobile_rtt_ms;
        let mobile_locked = self.mobile_locked;
        let mobile_transport = self.mobile_transport.clone();
        let (bt_server_ready, bt_server_msg) = bt_server::bt_status();
        c.update(move |s| {
            s.config = cfg;
            s.mobile_enabled = s.config.mobile_enabled;
            s.mobile_port = actual_port;
            s.mobile_pin = s.config.mobile_pin.clone();
            s.mobile_tokens_count = s.config.mobile_tokens.len();
            s.mobile_connected = mobile_connected;
            s.mobile_client_name = mobile_client_name;
            s.mobile_rtt_ms = mobile_rtt_ms;
            s.mobile_locked = mobile_locked;
            s.mobile_auto_follow = s.config.auto_follow_preset;
            s.active_preset = s.config.active_preset.clone();
            s.presets = presets;
            s.mobile_transport = mobile_transport;
            s.bt_server_ready = bt_server_ready;
            s.bt_server_msg = bt_server_msg;
        });
    }

    fn sync_mobile_state(&mut self, force: bool) {
        let Some(broadcaster) = self.broadcaster.as_ref() else {
            return;
        };
        let broadcaster = broadcaster.clone();
        if !broadcaster.is_connected() {
            return;
        }
        // 仅真正的识别错误（error_hide_at 倒计时中）才进入 error 态；
        // “没有识别到语音”等空结果按 idle + 最近错误说明下发，与网页控制台一致。
        let phase = if self.error_hide_at.is_some() {
            "error"
        } else if self.active && self.release_at.is_none() {
            "listening"
        } else if self.current.is_some() || self.pending.is_some() {
            "polishing"
        } else {
            "idle"
        };
        let key = format!(
            "{phase}\u{1f}{}\u{1f}{}\u{1f}{}",
            self.mobile_partial,
            self.mobile_final,
            self.mobile_error.clone().unwrap_or_default()
        );
        let changed = key != self.mobile_last_state_key;
        let elapsed = self.mobile_last_state_push.elapsed();
        let active_voice = self.active || phase == "polishing";
        if !force && !changed && (!active_voice || elapsed < MOBILE_STATE_MIN_INTERVAL) {
            return;
        }
        let level = self.pipeline.level();
        broadcaster.send_state(
            phase,
            &self.mobile_partial,
            &self.mobile_final,
            self.mobile_error.clone(),
            level,
        );
        self.mobile_last_state_push = Instant::now();
        self.mobile_last_state_key = key;
    }

    fn push_preset_changed(&self, preset_id: &str, reason: &str, window_title: &str) {
        if let Some(b) = &self.broadcaster {
            let _ = b.send(ServerMsg::PresetChanged {
                preset_id: preset_id.to_string(),
                reason: reason.to_string(),
                window_title: window_title.to_string(),
            });
        }
    }

    fn push_presets_updated(&self) {
        if let Some(b) = &self.broadcaster {
            let _ = b.send(ServerMsg::PresetsUpdated {
                presets: self.presets.clone(),
            });
        }
    }

    /// 启动 / 重启手机遥控服务端（WiFi/USB WebSocket 与蓝牙 SPP 共用同一份 Shared）。
    fn restart_mobile_server(&mut self) {
        if let Some(old_bt) = self.bt.take() {
            old_bt.stop();
        }
        if let Some(old) = self.mobile.take() {
            old.stop();
        }
        self.broadcaster = None;
        self.mobile_connected = false;
        self.mobile_client_id = None;
        self.mobile_client_name.clear();
        self.mobile_transport.clear();
        self.mobile_locked = false;
        self.mobile_rtt_ms = None;
        if self.cfg.mobile_enabled || self.cfg.bt_server_enabled {
            let tx = self.app_tx.clone();
            let ctx = self.welcome_ctx();
            let shared = server::Shared::new(
                self.cfg.mobile_pin.clone(),
                self.cfg.mobile_tokens.clone(),
                ctx,
                Arc::new(move |ev| {
                    let _ = tx.send(AppEvent::Mobile(ev));
                }),
            );
            self.broadcaster = Some(server::MobileBroadcaster::from_shared(Arc::clone(&shared)));
            if self.cfg.mobile_enabled {
                match server::MobileServer::start_with_shared(Arc::clone(&shared), self.cfg.mobile_port)
                {
                    Some(s) => {
                        logging::info(&format!(
                            "手机遥控 WebSocket 服务已启动：ws://0.0.0.0:{}（UDP 发现 {}）",
                            s.port,
                            vibemote_core::protocol::DISCOVER_PORT
                        ));
                        self.mobile = Some(s);
                    }
                    None => logging::info("手机遥控服务启动失败（端口均被占用）"),
                }
            } else {
                logging::info("手机遥控 WebSocket 服务已禁用（mobile_enabled=false）");
            }
            if self.cfg.bt_server_enabled {
                self.bt = Some(bt_server::BtSppServer::start(shared));
            } else {
                logging::info("蓝牙 SPP 服务端已禁用（bt_server_enabled=false）");
            }
        } else {
            logging::info("手机遥控 WebSocket 与蓝牙 SPP 服务均已禁用");
        }
        self.update_mobile_watch_active();
        self.sync_console_all();
    }

    fn select_preset_internal(
        &mut self,
        preset_id: &str,
        locked: Option<bool>,
        reason: &str,
        window_title: &str,
    ) -> Result<(), String> {
        let pid = preset_id.trim();
        if presets::find_preset(&self.presets, pid).is_none() {
            return Err(format!("未知预设：{pid}"));
        }
        if let Some(l) = locked {
            self.mobile_locked = l;
        }
        let changed = self.cfg.active_preset != pid;
        self.cfg.active_preset = pid.to_string();
        if let Err(e) = self.cfg.save() {
            logging::info(&format!("保存配置失败：{e}"));
        }
        if changed || locked.is_some() {
            logging::info(&format!("当前 Agent 模板：{pid}（{reason}）"));
        }
        self.push_preset_changed(pid, reason, window_title);
        if let Some(b) = &self.broadcaster {
            b.update_welcome(self.welcome_ctx());
        }
        self.update_mobile_watch_active();
        self.sync_console_all();
        self.sync_mobile_state(true);
        Ok(())
    }

    fn set_auto_follow(&mut self, enabled: bool) -> Result<(), String> {
        self.cfg.auto_follow_preset = enabled;
        if enabled {
            // 重新开启自动跟随时解除手动锁定，让 PC 前景窗口推荐立即生效
            self.mobile_locked = false;
        }
        self.cfg.save()?;
        logging::info(&format!(
            "手机模板自动跟随已{}",
            if enabled { "开启" } else { "关闭" }
        ));
        if let Some(b) = &self.broadcaster {
            b.update_welcome(self.welcome_ctx());
        }
        self.update_mobile_watch_active();
        self.sync_console_all();
        Ok(())
    }

    fn update_action(&mut self, preset_id: &str, action: ActionButton) -> Result<(), String> {
        let pid = preset_id.trim();
        let Some(p) = self.presets.iter_mut().find(|p| p.id == pid) else {
            return Err(format!("未知预设：{pid}"));
        };
        let Some(slot) = p.context_actions.iter_mut().find(|a| a.id == action.id) else {
            return Err(format!("未知动作：{pid}/{}", action.id));
        };
        let sid = slot.id.clone();
        let slabel = action.label.clone();
        *slot = action;
        config::save_presets(&self.presets)?;
        logging::info(&format!("模板动作已更新：{pid}/{sid} → {slabel}"));
        self.window_watch.set_presets(self.presets.clone());
        if let Some(b) = &self.broadcaster {
            b.update_welcome(self.welcome_ctx());
        }
        self.push_presets_updated();
        self.sync_console_all();
        Ok(())
    }

    fn reset_presets(&mut self) -> Result<(), String> {
        self.presets = presets::builtin_presets();
        let path = config::presets_path();
        if path.exists() {
            let _ = std::fs::remove_file(&path);
        }
        if presets::find_preset(&self.presets, &self.cfg.active_preset).is_none() {
            self.cfg.active_preset = "cursor".into();
            let _ = self.cfg.save();
        }
        logging::info("已重置全部模板为内置 12 套默认设置");
        self.window_watch.set_presets(self.presets.clone());
        if let Some(b) = &self.broadcaster {
            b.update_welcome(self.welcome_ctx());
        }
        self.push_presets_updated();
        self.sync_console_all();
        self.sync_mobile_state(true);
        Ok(())
    }

    // ---------------- Agent / Harness 状态 ----------------

    fn sync_console_agent_status(&self) {
        let Some(c) = &self.console else {
            return;
        };
        let st = self.agent_status.as_ref().map(|(s, _)| s.clone());
        c.update(move |s| s.agent_status = st);
    }

    fn broadcast_agent_status(&self, st: &AgentStatusPayload) {
        if let Some(b) = &self.broadcaster {
            b.update_welcome(self.welcome_ctx());
            let _ = b.send(ServerMsg::AgentStatus(st.clone()));
        }
    }

    fn set_agent_status(&mut self, mut st: AgentStatusPayload) {
        st.normalize(unix_ms());
        let expires = if st.ttl_secs == 0 {
            None
        } else {
            Some(Instant::now() + Duration::from_secs(st.ttl_secs as u64))
        };
        self.agent_status = Some((st.clone(), expires));
        self.last_window_fallback.clear();
        self.sync_console_agent_status();
        self.broadcast_agent_status(&st);
    }

    fn push_idle_status(&mut self, prev: Option<&AgentStatusPayload>) {
        let mut idle = prev.cloned().unwrap_or_default();
        idle.state = "idle".into();
        idle.summary.clear();
        idle.tool = None;
        idle.needs_attention = false;
        idle.quick_actions.clear();
        idle.ttl_secs = 0;
        idle.updated_at_ms = unix_ms();
        idle.normalize(unix_ms());
        self.agent_status = None;
        self.sync_console_agent_status();
        self.broadcast_agent_status(&idle);
    }

    fn clear_agent_status(&mut self) {
        let prev = self.agent_status.as_ref().map(|(s, _)| s.clone());
        self.last_window_fallback.clear();
        self.push_idle_status(prev.as_ref());
    }

    fn expire_agent_status_if_needed(&mut self) {
        let expired = self
            .agent_status
            .as_ref()
            .and_then(|(_, deadline)| *deadline)
            .map(|deadline| Instant::now() >= deadline)
            .unwrap_or(false);
        if !expired {
            return;
        }
        let prev = self.agent_status.as_ref().map(|(s, _)| s.clone());
        self.push_idle_status(prev.as_ref());
    }

    fn handle_foreground_changed(
        &mut self,
        preset_id: Option<String>,
        process_name: String,
        window_title: String,
    ) {
        if !self.mobile_connected {
            return;
        }
        let explicit_active = self
            .agent_status
            .as_ref()
            .map(|(s, _)| s.is_active())
            .unwrap_or(false);
        if explicit_active {
            return;
        }
        let title = preset_id
            .as_deref()
            .and_then(|id| presets::find_preset(&self.presets, id))
            .map(|p| p.name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or(process_name);
        let key = format!("{title}\u{1f}{window_title}");
        if key == self.last_window_fallback {
            return;
        }
        self.last_window_fallback = key;
        let mut st = AgentStatusPayload {
            agent: "window".into(),
            state: "idle".into(),
            title,
            summary: window_title,
            tool: None,
            needs_attention: false,
            quick_actions: Vec::new(),
            ttl_secs: 0,
            updated_at_ms: unix_ms(),
        };
        st.normalize(unix_ms());
        if let Some(b) = &self.broadcaster {
            let _ = b.send(ServerMsg::AgentStatus(st));
        }
    }

    // ---------------- 事件处理 ----------------

    fn handle_ui(&mut self, uev: UiEvent) {
        match uev {
            UiEvent::Quit => {
                self.running = false;
            }
            UiEvent::TogglePolish => {
                self.cfg.organize = !self.cfg.organize;
                match self.cfg.save() {
                    Ok(()) => logging::info(&format!(
                        "二次纠错（润色）已{}",
                        if self.cfg.organize { "开启" } else { "关闭" }
                    )),
                    Err(e) => logging::info(&format!("保存配置失败：{e}")),
                }
                if let Some(c) = &self.console {
                    c.update(|s| s.config.organize = self.cfg.organize);
                }
            }
            UiEvent::OpenLog => open_in_notepad(&logging::log_path()),
            UiEvent::OpenConfig => open_in_notepad(&config::config_path()),
            UiEvent::OpenConsole => {
                if let Some(c) = &self.console {
                    open_browser(&c.url());
                }
            }
            UiEvent::CancelSession => {
                self.on_voice_cancel(None);
            }
            UiEvent::MobileRefreshPin { reply } => {
                let new_pin = config::generate_pin();
                self.cfg.mobile_pin = new_pin.clone();
                let res = match self.cfg.save() {
                    Ok(()) => {
                        if let Some(b) = &self.broadcaster {
                            b.set_auth(self.cfg.mobile_pin.clone(), self.cfg.mobile_tokens.clone());
                        }
                        logging::info("手机配对码已刷新（已授权 Token 保留）");
                        self.sync_console_all();
                        self.sync_mobile_state(true);
                        Ok(new_pin)
                    }
                    Err(e) => Err(format!("保存配对码失败：{e}")),
                };
                if let Some(tx) = reply {
                    let _ = tx.send(res);
                }
            }
            UiEvent::MobileRevokeTokens { reply } => {
                self.cfg.mobile_tokens.clear();
                let res = match self.cfg.save() {
                    Ok(()) => {
                        if let Some(b) = &self.broadcaster {
                            b.set_auth(
                                self.cfg.mobile_pin.clone(),
                                self.cfg.mobile_tokens.clone(),
                            );
                            b.disconnect_client();
                        }
                        logging::info("已清空全部已授权手机 Token，并断开当前手机连接");
                        self.sync_console_all();
                        Ok(())
                    }
                    Err(e) => Err(format!("保存配置失败：{e}")),
                };
                if let Some(tx) = reply {
                    let _ = tx.send(res);
                }
            }
            UiEvent::PresetSelect { preset_id, reply } => {
                let res = self.select_preset_internal(&preset_id, None, "console", "");
                if let Some(tx) = reply {
                    let _ = tx.send(res);
                }
            }
            UiEvent::PresetsReset { reply } => {
                let res = self.reset_presets();
                if let Some(tx) = reply {
                    let _ = tx.send(res);
                }
            }
            UiEvent::AgentStatusPush(st) => {
                self.set_agent_status(st);
            }
            UiEvent::AgentStatusClear => {
                self.clear_agent_status();
            }
            UiEvent::UpdateConfig {
                cfg: mut new_cfg,
                reply,
            } => {
                if let Err(e) = new_cfg.sanitize() {
                    logging::info(&format!("配置更新被拒绝：{e}"));
                    if let Some(tx) = reply {
                        let _ = tx.send(Err(e));
                    }
                    return;
                }
                if let Err(e) = new_cfg.save() {
                    let msg = format!("保存配置失败：{e}");
                    logging::info(&msg);
                    if let Some(tx) = reply {
                        let _ = tx.send(Err(msg));
                    }
                    return;
                }

                let remote_changed = new_cfg.remote_addr != self.cfg.remote_addr;
                let keys_toggled = new_cfg.keys_enabled != self.cfg.keys_enabled;
                let att_changed = new_cfg.att_hid_handle != self.cfg.att_hid_handle;
                let mobile_restart = new_cfg.mobile_enabled != self.cfg.mobile_enabled
                    || new_cfg.mobile_port != self.cfg.mobile_port;
                let bt_changed = new_cfg.bt_server_enabled != self.cfg.bt_server_enabled;
                let auth_changed = new_cfg.mobile_pin != self.cfg.mobile_pin
                    || new_cfg.mobile_tokens != self.cfg.mobile_tokens;
                let follow_changed = new_cfg.auto_follow_preset != self.cfg.auto_follow_preset;
                let preset_changed = new_cfg.active_preset != self.cfg.active_preset;
                let agent_file_changed = new_cfg.agent_status_file != self.cfg.agent_status_file;
                let agent_watch_changed = new_cfg.agent_status_watch != self.cfg.agent_status_watch;
                if presets::find_preset(&self.presets, &new_cfg.active_preset).is_none() {
                    new_cfg.active_preset = "cursor".into();
                }
                let new_active_preset = new_cfg.active_preset.clone();
                self.cfg = new_cfg;
                logging::info(&format!(
                    "配置已更新：流式上屏={} 二次纠错={} 悬浮标志={} 增益={:.1} AGC={} 按键={} ATT=0x{:04X}",
                    self.cfg.streaming,
                    self.cfg.organize,
                    self.cfg.overlay,
                    self.cfg.gain,
                    self.cfg.agc,
                    self.cfg.keys_enabled,
                    self.cfg.att_hid_handle
                ));
                self.pipeline.set_params(self.cfg.gain, self.cfg.agc);
                if !self.cfg.overlay {
                    self.overlay.hide();
                }
                if remote_changed {
                    logging::info("遥控器蓝牙地址已更改：正在热重连新遥控器…");
                    self.remote_handle.stop();
                    self.connected = false;
                    self.last_remote_msg.clear();
                    let tx = self.app_tx.clone();
                    let addr = self.cfg.remote_addr.clone();
                    self.remote_handle = remote::spawn_remote(addr, move |e| {
                        let _ = tx.send(AppEvent::Remote(e));
                    });
                    if let Some(c) = &self.console {
                        c.update(|s| {
                            s.connected = false;
                            s.remote_msg = "正在连接新遥控器…".into();
                        });
                    }
                }
                if keys_toggled || (self.cfg.keys_enabled && att_changed) {
                    if let Some(old_kh) = self.keys_handle.take() {
                        old_kh.stop();
                    }
                    self.held_scroll = None;
                    if self.cfg.keys_enabled {
                        logging::info(&format!(
                            "普通按键通道热启动（ATT Handle 0x{:04X}）…",
                            self.cfg.att_hid_handle
                        ));
                        let tx = self.app_tx.clone();
                        let att = self.cfg.att_hid_handle;
                        self.keys_handle = Some(keys::spawn_keys(att, move |e| {
                            let _ = tx.send(AppEvent::Key(e));
                        }));
                    } else {
                        logging::info("普通按键已禁用：已停止 USBPcap 采集");
                        if let Some(c) = &self.console {
                            c.update(|s| {
                                s.keys_ready = false;
                                s.keys_msg = KEYS_DISABLED_MSG.into();
                                s.active_key.clear();
                            });
                        }
                    }
                }
                if mobile_restart || bt_changed {
                    self.restart_mobile_server();
                } else if let Some(b) = &self.broadcaster {
                    if auth_changed {
                        b.set_auth(
                            self.cfg.mobile_pin.clone(),
                            self.cfg.mobile_tokens.clone(),
                        );
                    }
                    if follow_changed || preset_changed {
                        b.update_welcome(self.welcome_ctx());
                    }
                    if preset_changed {
                        self.push_preset_changed(&new_active_preset, "console", "");
                    }
                }
                if follow_changed {
                    logging::info(&format!(
                        "手机模板自动跟随已{}",
                        if self.cfg.auto_follow_preset {
                            "开启"
                        } else {
                            "关闭"
                        }
                    ));
                }
                if agent_file_changed {
                    self.harness_watch
                        .set_path(self.cfg.agent_status_file.clone());
                }
                if agent_watch_changed && !self.cfg.agent_status_watch {
                    self.last_window_fallback.clear();
                }
                self.update_mobile_watch_active();
                self.sync_console_all();
                if let Some(tx) = reply {
                    let _ = tx.send(Ok(()));
                }
            }
        }
    }

    fn handle_keys(&mut self, kev: keys::KeyEvent) {
        match kev {
            keys::KeyEvent::Ready(info) => {
                if !self.cfg.keys_enabled {
                    return;
                }
                logging::info(&format!("按键通道已就绪（USBPcap：{info}）"));
                if let Some(c) = &self.console {
                    c.update(|s| {
                        s.keys_ready = true;
                        s.keys_msg = info.clone();
                    });
                }
            }
            keys::KeyEvent::Unavailable(msg) => {
                if !self.cfg.keys_enabled {
                    return;
                }
                logging::info(&format!("按键通道未就绪：{msg}"));
                if let Some(c) = &self.console {
                    c.update(|s| {
                        s.keys_ready = false;
                        s.keys_msg = msg.clone();
                    });
                }
            }
            keys::KeyEvent::Down(key_id) => {
                if !self.cfg.keys_enabled {
                    return;
                }
                if let Some(c) = &self.console {
                    c.update(|s| {
                        s.last_key = key_id.to_string();
                        s.active_key = key_id.to_string();
                    });
                }
                let spec = self
                    .cfg
                    .key_map
                    .get(key_id)
                    .map(|s| s.trim())
                    .unwrap_or("")
                    .to_string();
                if spec.is_empty() {
                    logging::info(&format!("按键：{key_id}（未映射）"));
                } else if let Some(rest) =
                    spec.strip_prefix("TEXT:").or_else(|| spec.strip_prefix("text:"))
                {
                    if !rest.is_empty() {
                        self.typer_worker.type_text_async(rest.to_string());
                        logging::info(&format!("按键：{key_id} → {spec}"));
                    }
                } else {
                    let ok = keys::trigger_action(&spec);
                    if keys::is_scroll_action(&spec) {
                        // 首次延迟 220ms 后进入连续滚屏，轻点只滚一格、按住不放丝滑连滚
                        self.held_scroll = Some((
                            key_id,
                            spec.clone(),
                            Instant::now() + Duration::from_millis(220),
                        ));
                    }
                    logging::info(&format!(
                        "按键：{key_id} → {spec}{}",
                        if ok { "" } else { "（发送失败）" }
                    ));
                }
            }
            keys::KeyEvent::Up(key_id) => {
                if let Some(c) = &self.console {
                    c.update(|s| {
                        if s.active_key == key_id {
                            s.active_key.clear();
                        }
                    });
                }
                if self
                    .held_scroll
                    .as_ref()
                    .map(|(k, _, _)| *k == key_id)
                    .unwrap_or(false)
                {
                    self.held_scroll = None;
                }
            }
        }
    }

    fn handle_asr(&mut self, aev: AsrEvent) {
        match aev {
            AsrEvent::Partial { gen, text, .. } => {
                if gen != self.current_gen || text.is_empty() {
                    return;
                }
                if self.cfg.streaming && text != self.last_partial_sent {
                    self.last_partial_sent = text.clone();
                    self.typer_worker.partial(gen, text.clone());
                    logging::info(&format!("语音：中间 → {text}"));
                }
                self.mobile_partial = text.clone();
                if let Some(c) = &self.console {
                    c.update(|s| {
                        if s.phase == "listening" || s.phase == "polishing" {
                            s.partial = text.clone();
                        }
                    });
                }
            }
            AsrEvent::Done { gen, result } => {
                if gen != self.current_gen {
                    return;
                }
                let still_held = self.active && self.release_at.is_none();
                let had_text = result.error.is_none() && !result.final_text.trim().is_empty();
                let audio_fresh = self
                    .last_audio_at
                    .map(|t| t.elapsed() < Duration::from_millis(1500))
                    .unwrap_or(false);
                let silent_restart = still_held
                    && result.error.is_none()
                    && !had_text
                    && audio_fresh
                    && self.empty_restarts < MAX_EMPTY_RESTARTS;

                let finished_source = self.voice_source;
                self.current = None;
                self.active = false;
                self.voice_source = None;
                self.release_at = None;
                self.listen_started_at = None;
                self.finish_started_at = None;

                if silent_restart {
                    // 同一段按住语音的自动续接：语音源保持不变
                    self.voice_source = finished_source;
                    self.empty_restarts += 1;
                    self.error_hide_at = None;
                    self.current_gen = self.current_gen.wrapping_add(1);
                    let new_gen = self.current_gen;
                    self.last_partial_sent.clear();
                    self.typer_worker.reset(new_gen);
                    let chunks: Vec<Vec<u8>> = self.pre_roll.drain(..).collect();
                    let sess = self.launch_session(new_gen, chunks);
                    self.current = Some(sess);
                    self.active = true;
                    self.listen_started_at = Some(Instant::now());
                    self.mobile_partial.clear();
                    self.mobile_error = None;
                    if self.cfg.overlay {
                        self.overlay.show(OverlayState::Listening);
                        self.overlay.set_level(self.pipeline.level());
                    }
                    logging::info(&format!(
                        "语音：服务端静默提前结束，仍按住语音键 —— 自动继续聆听（第 {} 次续接）",
                        self.empty_restarts
                    ));
                } else {
                    if had_text {
                        let final_t = result.final_text.trim().to_string();
                        if !final_t.is_empty() {
                            while self.chat_history.len() >= MAX_CHAT_HISTORY {
                                self.chat_history.pop_front();
                            }
                            self.chat_history.push_back(ChatTurn {
                                text: final_t,
                                time_ms: doubao::now_ms(),
                            });
                        }
                    }
                    self.handle_done(gen, result, still_held && had_text);
                    if still_held && had_text {
                        // 仍按住且上一段已出字：继续聆听下一段，语音源沿用 finished_source
                        self.voice_source = finished_source;
                        self.empty_restarts = 0;
                        self.error_hide_at = None;
                        self.current_gen = self.current_gen.wrapping_add(1);
                        let new_gen = self.current_gen;
                        self.last_partial_sent.clear();
                        self.typer_worker.reset(new_gen);
                        let chunks: Vec<Vec<u8>> = self.pre_roll.drain(..).collect();
                        let sess = self.launch_session(new_gen, chunks);
                        self.current = Some(sess);
                        self.active = true;
                        self.listen_started_at = Some(Instant::now());
                        self.last_audio_at = Some(Instant::now());
                        self.mobile_partial.clear();
                        self.mobile_error = None;
                        if self.cfg.overlay {
                            self.overlay.show(OverlayState::Listening);
                            self.overlay.set_level(self.pipeline.level());
                        }
                        if let Some(c) = &self.console {
                            c.update(|s| {
                                s.phase = "listening".into();
                                s.partial.clear();
                                s.last_error = None;
                            });
                        }
                        logging::info("语音：服务端已结束本段，仍按住语音键 —— 自动继续聆听");
                    } else {
                        self.empty_restarts = 0;
                    }
                }
            }
        }
    }

    fn handle_remote(&mut self, rev: remote::RemoteEvent) {
        match rev {
            remote::RemoteEvent::Connected => {
                self.connected = true;
                self.last_remote_msg.clear();
                // 手机语音进行中时，遥控器重连（含断线重连循环）绝不重置共享 pipeline / 预录音频
                if self.voice_source != Some(VoiceSource::Mobile) {
                    self.pipeline.reset();
                    self.pre_roll.clear();
                    self.overlay.set_level(0.0);
                }
                logging::info("遥控器已连接：ATVV 语音服务就绪（按住语音键说话）");
                if let Some(c) = &self.console {
                    c.update(|s| {
                        s.connected = true;
                        s.remote_msg.clear();
                    });
                }
            }
            remote::RemoteEvent::Disconnected(msg) => {
                if self.connected || msg != self.last_remote_msg {
                    logging::info(&format!("遥控器未连接：{msg}"));
                    self.last_remote_msg = msg.clone();
                }
                self.connected = false;
                if let Some(c) = &self.console {
                    c.update(|s| {
                        s.connected = false;
                        s.remote_msg = msg.clone();
                    });
                }
                // 仅在当前语音属于实体遥控器时收尾；手机语音进行中时彻底不影响手机录音与上屏
                if source_owns_voice(self.voice_source, VoiceSource::Remote) {
                    if self.active {
                        logging::info("语音：连接断开 —— 结束本段并等待已收到的内容");
                        self.finish_session(true);
                        self.release_at = None;
                        self.listen_started_at = None;
                        self.finish_started_at = Some(Instant::now());
                        if let Some(c) = &self.console {
                            c.update(|s| s.phase = "polishing".into());
                        }
                    } else {
                        self.pipeline.reset();
                    }
                    self.pre_roll.clear();
                    self.empty_restarts = 0;
                }
                // 仅清除来源为遥控器的排队段
                if pending_belongs_to(
                    self.pending.as_ref().map(|p| p.source),
                    VoiceSource::Remote,
                ) {
                    self.pending = None;
                }
            }
            remote::RemoteEvent::Status(bytes) => {
                let code = bytes.first().copied().unwrap_or(0xff);
                if code == 0x04 {
                    self.on_voice_start(VoiceSource::Remote);
                } else if code == 0x00 {
                    self.on_voice_end(VoiceSource::Remote);
                } else if code == 0x08 || code == 0x0a || code == 0x0b {
                    // 正常同步帧：按下后依次收到的 0x08 / CAPS(0x0a) / 0x0b，不记日志
                } else if code != 0x00 && code != 0x04 {
                    logging::info(&format!("语音：未识别的状态帧 0x{code:02x}"));
                }
            }
            remote::RemoteEvent::Audio(bytes) => {
                self.on_remote_audio(&bytes);
            }
        }
    }

    fn handle_mobile(&mut self, mev: server::MobileEvent) {
        match mev {
            server::MobileEvent::TokenIssued { token } => {
                if !self.cfg.mobile_tokens.iter().any(|t| t == &token) {
                    self.cfg.mobile_tokens.push(token);
                    if self.cfg.mobile_tokens.len() > 16 {
                        let n = self.cfg.mobile_tokens.len() - 16;
                        self.cfg.mobile_tokens.drain(..n);
                    }
                    if let Err(e) = self.cfg.save() {
                        logging::info(&format!("保存手机 Token 失败：{e}"));
                    }
                    // 立即刷新控制台快照，避免网页保存其他配置时用旧 Token 列表覆盖
                    self.sync_console_all();
                }
            }
            server::MobileEvent::Rejected { addr, reason } => {
                logging::info(&format!("手机连接被拒（{addr}）：{reason}"));
            }
            server::MobileEvent::Connected {
                id,
                device_name,
                client_version,
                addr,
                transport,
            } => {
                self.mobile_connected = true;
                self.mobile_client_id = Some(id);
                self.mobile_client_name = device_name.clone();
                self.mobile_transport = transport.clone();
                self.mobile_locked = false;
                self.mobile_rtt_ms = None;
                let how = if transport == "bt_spp" {
                    "蓝牙 SPP"
                } else {
                    "WiFi / USB WebSocket"
                };
                logging::info(&format!(
                    "手机已连接：{device_name}（{addr}，版本 {}，方式：{how}）",
                    if client_version.is_empty() {
                        "未知"
                    } else {
                        &client_version
                    }
                ));
                self.update_mobile_watch_active();
                self.sync_console_all();
                self.sync_mobile_state(true);
            }
            server::MobileEvent::Disconnected { id, device_name } => {
                if self.mobile_client_id == Some(id) {
                    let was_bt = self.mobile_transport == "bt_spp";
                    self.mobile_connected = false;
                    self.mobile_client_id = None;
                    self.mobile_client_name.clear();
                    self.mobile_transport.clear();
                    self.mobile_locked = false;
                    self.mobile_rtt_ms = None;
                    logging::info(&format!(
                        "手机已断开：{device_name}（{}）",
                        if was_bt { "蓝牙 SPP" } else { "WiFi / USB" }
                    ));
                    // 仅在当前语音属于手机端时收尾；实体遥控器语音绝不受影响
                    if source_owns_voice(self.voice_source, VoiceSource::Mobile) {
                        if self.active {
                            logging::info("手机断开 —— 结束当前语音并收尾已收到的内容");
                            self.finish_session(true);
                            self.release_at = None;
                            self.listen_started_at = None;
                            self.finish_started_at = Some(Instant::now());
                            if let Some(c) = &self.console {
                                c.update(|s| s.phase = "polishing".into());
                            }
                        } else if self.current.is_none() {
                            self.pipeline.reset();
                        }
                    }
                    // 仅清除来源为手机端的排队段
                    if pending_belongs_to(
                        self.pending.as_ref().map(|p| p.source),
                        VoiceSource::Mobile,
                    ) {
                        self.pending = None;
                    }
                    self.update_mobile_watch_active();
                    self.sync_console_all();
                }
            }
            server::MobileEvent::Message { id, msg } => {
                if self.mobile_client_id != Some(id) {
                    return;
                }
                match msg {
                    ClientMsg::Ping { .. } | ClientMsg::Hello { .. } => {}
                    ClientMsg::VoiceStart {
                        sample_rate,
                        channels,
                        ..
                    } => {
                        if sample_rate != vibemote_core::pcm::PCM_SAMPLE_RATE
                            || channels != vibemote_core::pcm::PCM_CHANNELS
                        {
                            logging::info(&format!(
                                "手机 VoiceStart 参数异常（{sample_rate} Hz / {channels} ch），按 16 kHz 单声道处理"
                            ));
                        }
                        if self.current.is_none() && self.pending.is_none() && self.voice_source.is_none() {
                            self.pipeline.reset();
                            self.pre_roll.clear();
                        }
                        self.on_voice_start(VoiceSource::Mobile);
                        self.sync_mobile_state(true);
                    }
                    ClientMsg::VoiceEnd => {
                        self.on_voice_end(VoiceSource::Mobile);
                        self.sync_mobile_state(true);
                    }
                    ClientMsg::VoiceCancel => {
                        self.on_voice_cancel(Some(VoiceSource::Mobile));
                        self.sync_mobile_state(true);
                    }
                    ClientMsg::ActionTrigger {
                        preset_id,
                        action_id,
                    } => {
                        self.on_action_trigger(&preset_id, &action_id);
                        self.sync_mobile_state(true);
                    }
                    ClientMsg::Macro { steps } => {
                        self.on_macro(steps);
                        self.sync_mobile_state(true);
                    }
                    ClientMsg::Scroll { delta } => {
                        self.on_scroll(delta);
                        self.sync_mobile_state(true);
                    }
                    ClientMsg::PresetSelect { preset_id, locked } => {
                        if let Err(e) =
                            self.select_preset_internal(&preset_id, Some(locked), "manual", "")
                        {
                            logging::info(&format!("手机切换模板失败：{e}"));
                        }
                    }
                    ClientMsg::PresetAutoFollow { enabled } => {
                        if let Err(e) = self.set_auto_follow(enabled) {
                            logging::info(&format!("手机更新自动跟随失败：{e}"));
                        }
                    }
                    ClientMsg::UpdateAction { preset_id, action } => {
                        if let Err(e) = self.update_action(&preset_id, action) {
                            logging::info(&format!("手机更新动作失败：{e}"));
                        }
                    }
                    ClientMsg::MouseMove { dx, dy } => {
                        let _ = keys::trigger_mouse_move(dx, dy);
                    }
                    ClientMsg::MouseButton { button, down } => {
                        let _ = keys::trigger_mouse_button(&button, down);
                    }
                    ClientMsg::MouseClick { button, double } => {
                        let _ = keys::trigger_mouse_click(&button, double);
                    }
                    ClientMsg::TypeText { text } => {
                        if !text.is_empty() {
                            self.typer_worker.type_text_async(text);
                        }
                    }
                    ClientMsg::Key { spec } => {
                        let _ = keys::trigger_action(&spec);
                    }
                }
            }
            server::MobileEvent::Audio { id, pcm } => {
                if self.mobile_client_id == Some(id) {
                    self.on_voice_pcm(&pcm);
                }
            }
        }
    }

    fn handle_window(&mut self, wev: window_watch::WindowEvent) {
        match wev {
            window_watch::WindowEvent::PresetRecommended {
                preset_id,
                window_title,
            } => {
                if !(self.mobile_connected
                    && self.cfg.auto_follow_preset
                    && !self.mobile_locked)
                {
                    return;
                }
                if self.cfg.active_preset == preset_id
                    || presets::find_preset(&self.presets, &preset_id).is_none()
                {
                    return;
                }
                self.cfg.active_preset = preset_id.clone();
                if let Err(e) = self.cfg.save() {
                    logging::info(&format!("保存配置失败：{e}"));
                }
                logging::info(&format!(
                    "手机模板自动跟随：{preset_id}（窗口「{window_title}」）"
                ));
                self.push_preset_changed(&preset_id, "auto_follow", &window_title);
                if let Some(b) = &self.broadcaster {
                    b.update_welcome(self.welcome_ctx());
                }
                self.sync_console_all();
                self.sync_mobile_state(true);
            }
            window_watch::WindowEvent::ForegroundChanged {
                preset_id,
                process_name,
                window_title,
            } => {
                self.handle_foreground_changed(preset_id, process_name, window_title);
            }
        }
    }

    fn handle_event(&mut self, ev: AppEvent) {
        match ev {
            AppEvent::TyperLog(msg) => {
                logging::info(&format!("语音：⚠ {msg}"));
            }
            AppEvent::Ui(uev) => self.handle_ui(uev),
            AppEvent::Key(kev) => self.handle_keys(kev),
            AppEvent::Asr(aev) => self.handle_asr(aev),
            AppEvent::Remote(rev) => self.handle_remote(rev),
            AppEvent::Mobile(mev) => self.handle_mobile(mev),
            AppEvent::Window(wev) => self.handle_window(wev),
            AppEvent::AgentStatus(st) => self.set_agent_status(st),
        }
    }

    // ---------------- 主循环 ----------------

    fn run(&mut self, app_rx: mpsc::Receiver<AppEvent>) {
        self.sync_tray_status();
        while self.running {
            // ---- 按住不放连续滚屏（SCROLL_UP / SCROLL_DOWN）----
            if let Some((_, ref spec, ref mut next_at)) = self.held_scroll {
                if self.cfg.keys_enabled && Instant::now() >= *next_at {
                    let _ = keys::trigger_action(spec);
                    *next_at = Instant::now() + Duration::from_millis(75);
                }
            }

            // ---- 看门狗 1：按住超过上限仍未收到松开事件 → 按松手处理 ----
            if self.active
                && self
                    .listen_started_at
                    .map(|t| t.elapsed() >= MAX_LISTEN)
                    .unwrap_or(false)
            {
                logging::info(&format!(
                    "语音：⏱ 聆听超过 {} 秒仍未收到松开事件 —— 自动结束",
                    MAX_LISTEN.as_secs()
                ));
                self.finish_session(true);
                self.release_at = None;
                self.listen_started_at = None;
                self.finish_started_at = Some(Instant::now());
                if let Some(c) = &self.console {
                    c.update(|s| s.phase = "polishing".into());
                }
            }

            // ---- 看门狗 2：松手后长时间等不到最终结果 → 取消会话并收起标志 ----
            if !self.active && self.current.is_some() {
                if let Some(t) = self.finish_started_at {
                    if t.elapsed() >= MAX_POLISH {
                        logging::info(&format!(
                            "语音：⏱ 等待最终结果超过 {} 秒 —— 取消并收起标志",
                            MAX_POLISH.as_secs()
                        ));
                        if let Some(old) = self.current.take() {
                            old.cancel();
                        }
                        self.voice_source = None;
                        self.pipeline.reset();
                        self.current_gen = self.current_gen.wrapping_add(1);
                        self.release_at = None;
                        self.finish_started_at = None;
                        self.mobile_partial.clear();
                        self.mobile_error = Some("等待最终结果超时（已自动结束）".into());
                        if self.cfg.overlay {
                            self.overlay.hide();
                        }
                        if let Some(c) = &self.console {
                            c.update(|s| {
                                s.phase = "idle".into();
                                s.partial.clear();
                                s.last_error =
                                    Some("等待最终结果超时（已自动结束）".into());
                            });
                        }
                    }
                }
            }

            // ---- 看门狗 3：按着但音频流停了（松开帧丢失/蓝牙流停了）→ 自动按松开收尾 ----
            if self.active
                && self.release_at.is_none()
                && self
                    .last_audio_at
                    .map(|t| t.elapsed() >= NO_AUDIO_RELEASE)
                    .unwrap_or(false)
            {
                logging::info(&format!(
                    "语音：超过 {} 秒没有收到音频帧 —— 视为已松开并结束本段",
                    NO_AUDIO_RELEASE.as_secs()
                ));
                self.release_at = Some(Instant::now());
                if self.cfg.overlay {
                    self.overlay.set_state(OverlayState::Polishing);
                }
                if let Some(c) = &self.console {
                    c.update(|s| s.phase = "polishing".into());
                }
            }

            // ---- 松手后的尾部音频宽限：多收 180ms 再 finish，避免最后几帧被切掉 ----
            if self.active
                && self
                    .release_at
                    .map(|t| t.elapsed() >= RELEASE_TAIL_GRACE)
                    .unwrap_or(false)
            {
                self.finish_session(true);
                self.release_at = None;
                self.listen_started_at = None;
                self.finish_started_at = Some(Instant::now());
                if let Some(c) = &self.console {
                    c.update(|s| s.phase = "polishing".into());
                }
            }

            // ---- 排队段松开后的尾部音频宽限：满 180ms 后 flush 并重置 ----
            if let Some(p) = self.pending.as_ref() {
                if !p.flushed
                    && p.release_at
                        .map(|t| t.elapsed() >= RELEASE_TAIL_GRACE)
                        .unwrap_or(false)
                {
                    self.flush_pending_tail();
                }
            }

            // ---- 上一段已经收尾（或已超时取消）后，启动排队中的下一段 ----
            if self.current.is_none() {
                if let Some(mut p) = self.pending.take() {
                    let source = p.source;
                    if p.release_at.is_some() && !p.flushed {
                        if let Some(chunk) = self.pipeline.flush_tail() {
                            while p.audio.len() >= MAX_PENDING_AUDIO_CHUNKS {
                                p.audio.pop_front();
                            }
                            p.audio.push_back(chunk);
                        }
                        self.pipeline.reset();
                        p.flushed = true;
                        p.released = true;
                        p.release_at = None;
                    }
                    self.error_hide_at = None;
                    self.release_at = None;
                    self.empty_restarts = 0;
                    self.voice_source = Some(source);
                    self.current_gen = self.current_gen.wrapping_add(1);
                    let gen = self.current_gen;
                    self.last_partial_sent.clear();
                    self.typer_worker.reset(gen);
                    let sess = self.launch_session(gen, p.audio);
                    self.current = Some(sess);
                    self.mobile_partial.clear();
                    self.mobile_error = None;
                    if p.released {
                        // 排队段在启动前就已松开：只收尾缓存的音频，不要把当前 pipeline 残余串进去
                        self.active = true;
                        self.finish_session(false);
                        self.listen_started_at = None;
                        self.finish_started_at = Some(Instant::now());
                        if let Some(c) = &self.console {
                            c.update(|s| {
                                s.phase = "polishing".into();
                                s.partial.clear();
                            });
                        }
                        logging::info("语音：排队中的语音开始识别（已松开）");
                    } else {
                        self.active = true;
                        self.listen_started_at = Some(Instant::now());
                        self.finish_started_at = None;
                        self.last_audio_at = Some(Instant::now());
                        if self.cfg.overlay {
                            self.overlay.show(OverlayState::Listening);
                            self.overlay.set_level(self.pipeline.level());
                        }
                        if let Some(c) = &self.console {
                            c.update(|s| {
                                s.phase = "listening".into();
                                s.partial.clear();
                                s.last_error = None;
                            });
                        }
                        logging::info("语音：▼ 开始（排队后的新一段）");
                    }
                }
            }

            // ---- 错误标志显示 1.5 秒后隐藏 ----
            if let Some(t) = self.error_hide_at {
                if Instant::now() >= t {
                    if self.cfg.overlay {
                        self.overlay.hide();
                    }
                    self.error_hide_at = None;
                    if self.mobile_error.is_some()
                        && !self.active
                        && self.current.is_none()
                        && self.pending.is_none()
                    {
                        self.mobile_error = None;
                    }
                    if let Some(c) = &self.console {
                        c.update(|s| {
                            if s.phase == "error" {
                                s.phase = "idle".into();
                            }
                        });
                    }
                }
            }

            self.expire_agent_status_if_needed();
            self.sync_tray_status();
            self.sync_mobile_state(false);

            // ---- 计算所有活跃定时器的最早到期时间；空闲时完全阻塞（0% 待机 CPU）----
            let mut next_deadline: Option<Instant> = None;
            let mut add_deadline = |cand: Instant| {
                next_deadline = Some(match next_deadline {
                    Some(t) if t <= cand => t,
                    _ => cand,
                });
            };
            if let Some((_, _, next_at)) = &self.held_scroll {
                if self.cfg.keys_enabled {
                    add_deadline(*next_at);
                }
            }
            if self.active {
                if let Some(t) = self.listen_started_at {
                    add_deadline(t + MAX_LISTEN);
                }
                if let Some(t) = self.release_at {
                    add_deadline(t + RELEASE_TAIL_GRACE);
                } else if let Some(t) = self.last_audio_at {
                    add_deadline(t + NO_AUDIO_RELEASE);
                }
            } else if self.current.is_some() {
                if let Some(t) = self.finish_started_at {
                    add_deadline(t + MAX_POLISH);
                }
            }
            if let Some(p) = &self.pending {
                if !p.flushed {
                    if let Some(t) = p.release_at {
                        add_deadline(t + RELEASE_TAIL_GRACE);
                    }
                }
            }
            if let Some(t) = self.error_hide_at {
                add_deadline(t);
            }
            if let Some((_, Some(deadline))) = &self.agent_status {
                add_deadline(*deadline);
            }
            if let Some(t) = self.mobile_last_state_push.checked_add(MOBILE_STATE_MIN_INTERVAL) {
                if self.active || self.current.is_some() {
                    add_deadline(t);
                }
            }
            drop(add_deadline);

            let first_ev = match next_deadline {
                None => match app_rx.recv() {
                    Ok(ev) => Some(ev),
                    Err(_) => break,
                },
                Some(dl) => {
                    let wait = dl.saturating_duration_since(Instant::now());
                    if wait.is_zero() {
                        app_rx.try_recv().ok()
                    } else {
                        match app_rx.recv_timeout(wait) {
                            Ok(ev) => Some(ev),
                            Err(RecvTimeoutError::Timeout) => None,
                            Err(RecvTimeoutError::Disconnected) => break,
                        }
                    }
                }
            };

            if let Some(ev) = first_ev {
                self.handle_event(ev);
                if !self.running {
                    break;
                }
                while let Ok(ev) = app_rx.try_recv() {
                    self.handle_event(ev);
                    if !self.running {
                        break;
                    }
                }
            }
        }

        if let Some(sess) = self.current.take() {
            sess.cancel();
        }
        if let Some(kh) = self.keys_handle.take() {
            kh.stop();
        }
        self.remote_handle.stop();
        self.typer_worker.stop();
        if let Some(c) = &self.console {
            c.stop();
        }
        if self.cfg.overlay {
            self.overlay.hide();
        }
        if let Some(bt) = self.bt.take() {
            bt.stop();
        }
        if let Some(ms) = self.mobile.take() {
            ms.stop();
        }
        self.broadcaster = None;
        self.window_watch.stop();
        self.harness_watch.stop();
        self.overlay.shutdown();
        std::thread::sleep(Duration::from_millis(200));
        logging::info("VibeMote 已退出");
    }
}

// ============================================================ 常驻主流程
fn run_daemon(silent: bool) {
    // 单实例：已经有 VibeMote 在跑就直接退出（否则两个进程会抢同一条 BLE 连接）
    if let Some(None) = acquire_single_instance() {
        println!("VibeMote 已在运行");
        return;
    }
    logging::init(config::log_path());
    logging::info(&format!(
        "VibeMote RS v{} 启动（PID {}）",
        env!("CARGO_PKG_VERSION"),
        std::process::id()
    ));

    let mut cfg = Config::load();
    if let Err(e) = cfg.sanitize() {
        logging::info(&format!("配置校验失败，回退默认配置：{e}"));
        cfg = Config::default();
        if let Err(e2) = cfg.sanitize() {
            logging::info(&format!("默认配置校验异常：{e2}"));
        }
        let _ = cfg.save();
    }
    logging::info(&format!(
        "配置：地址={} 流式上屏={} 二次纠错={} 悬浮标志={} 增益={:.1} AGC={} 按键={} ATT=0x{:04X} 手机服务={} 端口={}",
        if cfg.remote_addr.is_empty() {
            "（未设置）"
        } else {
            cfg.remote_addr.as_str()
        },
        cfg.streaming,
        cfg.organize,
        cfg.overlay,
        cfg.gain,
        cfg.agc,
        cfg.keys_enabled,
        cfg.att_hid_handle,
        cfg.mobile_enabled,
        cfg.mobile_port
    ));

    let presets = match config::load_presets() {
        Ok(p) => p,
        Err(e) => {
            logging::info(&format!("预设加载失败（使用内置 12 套模板）：{e}"));
            presets::builtin_presets()
        }
    };
    if presets::find_preset(&presets, &cfg.active_preset).is_none() {
        cfg.active_preset = "cursor".into();
        let _ = cfg.save();
    }

    let (app_tx, app_rx) = mpsc::channel::<AppEvent>();
    let overlay = {
        let tx = app_tx.clone();
        Overlay::spawn_with(move |ev| {
            let _ = tx.send(AppEvent::Ui(ev));
        })
    };
    let ui_emitter = match Overlay::ui_emitter() {
        Some(e) => e,
        None => return,
    };
    let console = Console::start(&cfg, ui_emitter);
    if let Some(c) = &console {
        logging::info(&format!(
            "网页控制台已启动：{}（托盘右键「打开控制台」可再次打开）",
            c.url()
        ));
        if !silent {
            open_browser(&c.url());
        }
    }

    let client = Arc::new(DoubaoClient::new(config::creds_path()));
    {
        let c = Arc::clone(&client);
        let _ = std::thread::Builder::new()
            .name("doubao-prewarm".into())
            .spawn(move || match c.ensure_creds(false) {
                Ok(cr) => logging::info(&format!(
                    "豆包凭据就绪（device_id={}），首次说话无需等待注册",
                    cr.device_id
                )),
                Err(e) => logging::info(&format!(
                    "豆包凭据预热失败（首次说话时会再试）：{e}"
                )),
            });
    }

    let typer_worker = {
        let tx = app_tx.clone();
        TyperWorker::spawn(move |msg| {
            let _ = tx.send(AppEvent::TyperLog(msg));
        })
    };

    let remote_handle = {
        let tx = app_tx.clone();
        remote::spawn_remote(cfg.remote_addr.clone(), move |ev| {
            let _ = tx.send(AppEvent::Remote(ev));
        })
    };

    let keys_handle: Option<Arc<keys::KeysHandle>> = if cfg.keys_enabled {
        let tx = app_tx.clone();
        Some(keys::spawn_keys(cfg.att_hid_handle, move |ev| {
            let _ = tx.send(AppEvent::Key(ev));
        }))
    } else {
        if let Some(c) = &console {
            c.update(|s| {
                s.keys_ready = false;
                s.keys_msg = KEYS_DISABLED_MSG.into();
            });
        }
        None
    };

    let window_watch = {
        let tx = app_tx.clone();
        window_watch::WindowWatchHandle::spawn(presets.clone(), move |ev| {
            let _ = tx.send(AppEvent::Window(ev));
        })
    };

    let harness_watch = {
        let tx = app_tx.clone();
        harness_watch::HarnessWatchHandle::spawn(cfg.agent_status_file.clone(), move |st| {
            let _ = tx.send(AppEvent::AgentStatus(st));
        })
    };

    let pipeline = AudioPipeline::new(cfg.gain, cfg.agc);
    let mut state = DaemonState {
        cfg,
        client,
        typer_worker,
        overlay,
        console,
        app_tx,
        remote_handle,
        keys_handle,
        pipeline,
        pre_roll: VecDeque::new(),
        chat_history: VecDeque::new(),
        last_partial_sent: String::new(),
        active: false,
        current: None,
        current_gen: 0,
        connected: false,
        last_remote_msg: String::new(),
        error_hide_at: None,
        listen_started_at: None,
        finish_started_at: None,
        release_at: None,
        last_audio_at: None,
        empty_restarts: 0,
        pending: None,
        held_scroll: None,
        running: true,
        voice_source: None,
        mobile: None,
        broadcaster: None,
        bt: None,
        mobile_connected: false,
        mobile_transport: String::new(),
        mobile_client_id: None,
        mobile_client_name: String::new(),
        mobile_locked: false,
        mobile_rtt_ms: None,
        mobile_last_state_push: Instant::now() - Duration::from_secs(1),
        mobile_last_state_key: String::new(),
        mobile_partial: String::new(),
        mobile_final: String::new(),
        mobile_error: None,
        presets,
        window_watch,
        harness_watch,
        agent_status: None,
        last_window_fallback: String::new(),
    };

    state.restart_mobile_server();
    state.run(app_rx);
}

fn acquire_single_instance() -> Option<Option<windows::Win32::Foundation::HANDLE>> {
    use windows::core::w;
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;
    unsafe {
        match CreateMutexW(None, false, w!("Local\\VibeMoteRS.SingleInstance")) {
            Ok(h) => {
                if GetLastError() == ERROR_ALREADY_EXISTS {
                    Some(None)
                } else {
                    Some(Some(h))
                }
            }
            Err(_) => Some(Some(windows::Win32::Foundation::HANDLE::default())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foreign_start_is_ignored_while_other_source_active_or_pending() {
        // 手机语音进行中：遥控器按下被忽略
        assert!(is_foreign_voice_start(
            Some(VoiceSource::Mobile),
            None,
            VoiceSource::Remote
        ));
        // 遥控器排队段存在：手机按下被忽略
        assert!(is_foreign_voice_start(
            None,
            Some(VoiceSource::Remote),
            VoiceSource::Mobile
        ));
        // 同源重按 / 空闲时允许
        assert!(!is_foreign_voice_start(
            Some(VoiceSource::Mobile),
            Some(VoiceSource::Mobile),
            VoiceSource::Mobile
        ));
        assert!(!is_foreign_voice_start(None, None, VoiceSource::Remote));
    }

    #[test]
    fn foreign_release_never_ends_other_source_session() {
        // 遥控器松手事件不会提前结束手机活跃会话
        assert!(is_foreign_voice_end(
            true,
            Some(VoiceSource::Mobile),
            VoiceSource::Remote
        ));
        // 手机松手事件不会提前结束遥控器活跃会话
        assert!(is_foreign_voice_end(
            true,
            Some(VoiceSource::Remote),
            VoiceSource::Mobile
        ));
        // 同源松手正常处理
        assert!(!is_foreign_voice_end(
            true,
            Some(VoiceSource::Mobile),
            VoiceSource::Mobile
        ));
        // 无活跃会话时松手走 pending / 忽略逻辑，不算异源活跃结束
        assert!(!is_foreign_voice_end(
            false,
            Some(VoiceSource::Remote),
            VoiceSource::Mobile
        ));
    }

    #[test]
    fn audio_sources_are_strictly_isolated() {
        // 手机活跃：忽略遥控器音频
        assert!(remote_audio_ignored(Some(VoiceSource::Mobile), None));
        // 手机排队段（会话已结束、voice_source 已清空）：仍忽略遥控器音频
        assert!(remote_audio_ignored(None, Some(VoiceSource::Mobile)));
        // 手机活跃：手机 PCM 正常接收
        assert!(!mobile_pcm_ignored(Some(VoiceSource::Mobile), None));

        // 遥控器活跃：忽略手机 PCM
        assert!(mobile_pcm_ignored(Some(VoiceSource::Remote), None));
        // 遥控器排队段：仍忽略手机 PCM
        assert!(mobile_pcm_ignored(None, Some(VoiceSource::Remote)));
        // 遥控器活跃：遥控器音频正常接收
        assert!(!remote_audio_ignored(Some(VoiceSource::Remote), None));

        // 空闲：两端都不因“异源活跃”被丢弃（仅用于 pre-roll 缓冲）
        assert!(!remote_audio_ignored(None, None));
        assert!(!mobile_pcm_ignored(None, None));
    }

    #[test]
    fn disconnect_finalizes_and_clears_only_same_source() {
        // 手机正在语音时，遥控器断线绝不影响手机会话与手机 pending
        let voice_source = Some(VoiceSource::Mobile);
        let pending_source = Some(VoiceSource::Mobile);
        assert!(!source_owns_voice(voice_source, VoiceSource::Remote));
        assert!(!pending_belongs_to(pending_source, VoiceSource::Remote));
        // 手机断线才收尾手机语音并清手机 pending
        assert!(source_owns_voice(voice_source, VoiceSource::Mobile));
        assert!(pending_belongs_to(pending_source, VoiceSource::Mobile));

        // 遥控器正在语音时，手机断线绝不影响遥控器会话
        let voice_source = Some(VoiceSource::Remote);
        assert!(!source_owns_voice(voice_source, VoiceSource::Mobile));
        assert!(source_owns_voice(voice_source, VoiceSource::Remote));
    }
}
