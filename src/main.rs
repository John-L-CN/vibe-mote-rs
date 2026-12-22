#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! VibeMote RS —— Google TV / Chromecast 蓝牙遥控器 → 豆包输入法 ASR 直连。
//!
//! 长按遥控器语音键：
//!   遥控器麦克风 → ATVV/ADPCM → 16k PCM → 豆包 ASR WebSocket
//!   → 中间结果实时打进当前输入框（最小 diff 替换）
//!   → 屏幕底部固定出现输入法风格的悬浮麦克风标志（随音量跳动的波形）
//! 松开：
//!   FinishSession → 最终识别文本 → 豆包「二次纠错 / 智能文字整理」→ 替换成最终版。
//!
//! 带本地网页控制台（127.0.0.1:18787，风格移植自原 Python 版控制台）。
//! 常驻内存小、无 Python 运行时、无虚拟声卡依赖、无按键注入依赖。

mod audio;
mod config;
mod console;
mod doubao;
mod input;
mod keys;
mod logging;
mod overlay;
mod remote;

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

/// 上一段还在收尾（识别/润色）时新按下的语音键：先把这段的音频缓存下来，
/// 等上一段最终文字上屏后再开新会话，避免把上一段的尾巴直接取消掉。
struct PendingPress {
    audio: VecDeque<Vec<u8>>,
    released: bool,
    release_at: Option<Instant>,
    flushed: bool,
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

fn launch_session(
    client: &Arc<DoubaoClient>,
    cfg: &Config,
    history: &VecDeque<ChatTurn>,
    app_tx: &mpsc::Sender<AppEvent>,
    gen: u64,
    chunks: impl IntoIterator<Item = Vec<u8>>,
) -> Arc<StreamSession> {
    let sess = start_session(client, cfg, history, app_tx, gen);
    for c in chunks {
        sess.feed(&c);
    }
    sess.start();
    sess
}

fn finish_session(
    active: &mut bool,
    pipeline: &mut AudioPipeline,
    current: &Option<Arc<StreamSession>>,
    cfg: &Config,
    overlay: &Overlay,
    flush_pipeline: bool,
) {
    *active = false;
    match current {
        Some(sess) => {
            if flush_pipeline {
                if let Some(chunk) = pipeline.flush_partial() {
                    sess.feed(&chunk);
                }
                // 本段音频已结束：立刻重置 ADPCM/DC/HP/AGC，确保下一段开头干净不失真
                pipeline.reset();
            }
            sess.finish();
            if cfg.overlay {
                overlay.set_state(OverlayState::Polishing);
            }
        }
        None => {
            if flush_pipeline {
                pipeline.reset();
            }
            // 没有会话也要把标志收掉，避免残留的胶囊永远挂在屏幕上
            if cfg.overlay {
                overlay.hide();
            }
        }
    }
}

fn flush_pending_tail(p: &mut PendingPress, pipeline: &mut AudioPipeline) {
    if p.flushed {
        return;
    }
    if let Some(chunk) = pipeline.flush_partial() {
        while p.audio.len() >= MAX_PENDING_AUDIO_CHUNKS {
            p.audio.pop_front();
        }
        p.audio.push_back(chunk);
    }
    pipeline.reset();
    p.flushed = true;
    p.released = true;
    p.release_at = None;
}

fn handle_done(
    gen: u64,
    result: StreamResult,
    typer: &TyperWorker,
    cfg: &Config,
    overlay: &Overlay,
    error_hide_at: &mut Option<Instant>,
    console: Option<&Console>,
) {
    let StreamResult {
        raw: _,
        final_text,
        error,
        organize_error,
        polished,
    } = result;
    if let Some(err) = error {
        logging::info(&format!("语音：识别失败 —— {err}"));
        typer.clear(gen);
        if cfg.overlay {
            overlay.show(OverlayState::Error);
        }
        *error_hide_at = Some(Instant::now() + Duration::from_millis(1500));
        if let Some(c) = console {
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
        if let Some(c) = console {
            c.update(|s| {
                s.phase = "idle".into();
                s.partial.clear();
                s.last_error = Some("没有识别到语音".into());
            });
        }
    } else {
        typer.finalize(gen, final_text.clone());
        if polished {
            logging::info(&format!("语音：最终（已二次纠错）→ {final_text}"));
        } else {
            logging::info(&format!("语音：最终 → {final_text}"));
        }
        if let Some(c) = console {
            c.update(|s| {
                s.phase = "idle".into();
                s.partial.clear();
                s.last_error = None;
                s.last_text = final_text.clone();
            });
        }
    }
    if cfg.overlay {
        overlay.hide();
    }
}

fn sync_tray_status(
    overlay: &Overlay,
    connected: bool,
    active: bool,
    has_current: bool,
    has_error: bool,
) {
    let status = if has_error {
        TrayStatus::Error
    } else if active {
        TrayStatus::Listening
    } else if has_current {
        TrayStatus::Polishing
    } else if connected {
        TrayStatus::Ready
    } else {
        TrayStatus::Disconnected
    };
    overlay.set_tray_status(status);
}

fn min_deadline(cur: Option<Instant>, cand: Instant) -> Option<Instant> {
    Some(match cur {
        Some(t) if t <= cand => t,
        _ => cand,
    })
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
    logging::info(&format!(
        "配置：地址={} 流式上屏={} 二次纠错={} 悬浮标志={} 增益={:.1} AGC={} 按键={} ATT=0x{:04X}",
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
        cfg.att_hid_handle
    ));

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

    let mut remote_handle = {
        let tx = app_tx.clone();
        remote::spawn_remote(cfg.remote_addr.clone(), move |ev| {
            let _ = tx.send(AppEvent::Remote(ev));
        })
    };

    let mut keys_handle: Option<Arc<keys::KeysHandle>> = if cfg.keys_enabled {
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

    let mut pipeline = AudioPipeline::new(cfg.gain, cfg.agc);
    let mut pre_roll: VecDeque<Vec<u8>> = VecDeque::new();
    let mut chat_history: VecDeque<ChatTurn> = VecDeque::new();
    let mut last_partial_sent = String::new();
    let mut active = false;
    let mut current: Option<Arc<StreamSession>> = None;
    let mut current_gen: u64 = 0;
    let mut connected = false;
    let mut last_remote_msg = String::new();
    let mut error_hide_at: Option<Instant> = None;
    let mut listen_started_at: Option<Instant> = None;
    let mut finish_started_at: Option<Instant> = None;
    let mut release_at: Option<Instant> = None;
    let mut last_audio_at: Option<Instant> = None;
    let mut empty_restarts: u32 = 0;
    let mut pending: Option<PendingPress> = None;
    let mut held_scroll: Option<(&'static str, String, Instant)> = None;
    let mut running = true;

    let handle_event = |ev: AppEvent,
                            cfg: &mut Config,
                            remote_handle: &mut Arc<remote::RemoteHandle>,
                            keys_handle: &mut Option<Arc<keys::KeysHandle>>,
                            pipeline: &mut AudioPipeline,
                            pre_roll: &mut VecDeque<Vec<u8>>,
                            chat_history: &mut VecDeque<ChatTurn>,
                            last_partial_sent: &mut String,
                            active: &mut bool,
                            current: &mut Option<Arc<StreamSession>>,
                            current_gen: &mut u64,
                            connected: &mut bool,
                            last_remote_msg: &mut String,
                            error_hide_at: &mut Option<Instant>,
                            listen_started_at: &mut Option<Instant>,
                            finish_started_at: &mut Option<Instant>,
                            release_at: &mut Option<Instant>,
                            last_audio_at: &mut Option<Instant>,
                            empty_restarts: &mut u32,
                            pending: &mut Option<PendingPress>,
                            held_scroll: &mut Option<(&'static str, String, Instant)>,
                            running: &mut bool| {
        match ev {
            AppEvent::TyperLog(msg) => {
                logging::info(&format!("语音：⚠ {msg}"));
            }
            AppEvent::Ui(uev) => match uev {
                UiEvent::Quit => {
                    *running = false;
                }
                UiEvent::TogglePolish => {
                    cfg.organize = !cfg.organize;
                    match cfg.save() {
                        Ok(()) => logging::info(&format!(
                            "二次纠错（润色）已{}",
                            if cfg.organize { "开启" } else { "关闭" }
                        )),
                        Err(e) => logging::info(&format!("保存配置失败：{e}")),
                    }
                    if let Some(c) = &console {
                        c.update(|s| s.config.organize = cfg.organize);
                    }
                }
                UiEvent::OpenLog => open_in_notepad(&logging::log_path()),
                UiEvent::OpenConfig => open_in_notepad(&config::config_path()),
                UiEvent::OpenConsole => {
                    if let Some(c) = &console {
                        open_browser(&c.url());
                    }
                }
                UiEvent::CancelSession => {
                    let had_session = *active || current.is_some();
                    *active = false;
                    if let Some(old) = current.take() {
                        old.cancel();
                    }
                    pipeline.reset();
                    pre_roll.clear();
                    last_partial_sent.clear();
                    *current_gen = current_gen.wrapping_add(1);
                    *pending = None;
                    *release_at = None;
                    *last_audio_at = None;
                    *empty_restarts = 0;
                    *error_hide_at = None;
                    *listen_started_at = None;
                    *finish_started_at = None;
                    if cfg.overlay {
                        overlay.hide();
                    }
                    logging::info(if had_session {
                        "语音：已强制结束当前聆听 / 润色"
                    } else {
                        "语音：当前没有进行中的会话"
                    });
                    if let Some(c) = &console {
                        c.update(|s| {
                            s.phase = "idle".into();
                            s.partial.clear();
                        });
                    }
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

                    let remote_changed = new_cfg.remote_addr != cfg.remote_addr;
                    let keys_toggled = new_cfg.keys_enabled != cfg.keys_enabled;
                    let att_changed = new_cfg.att_hid_handle != cfg.att_hid_handle;
                    *cfg = new_cfg;
                    logging::info(&format!(
                        "配置已更新：流式上屏={} 二次纠错={} 悬浮标志={} 增益={:.1} AGC={} 按键={} ATT=0x{:04X}",
                        cfg.streaming,
                        cfg.organize,
                        cfg.overlay,
                        cfg.gain,
                        cfg.agc,
                        cfg.keys_enabled,
                        cfg.att_hid_handle
                    ));
                    pipeline.set_params(cfg.gain, cfg.agc);
                    if !cfg.overlay {
                        overlay.hide();
                    }
                    if remote_changed {
                        logging::info("遥控器蓝牙地址已更改：正在热重连新遥控器…");
                        remote_handle.stop();
                        *connected = false;
                        last_remote_msg.clear();
                        let tx = app_tx.clone();
                        *remote_handle = remote::spawn_remote(cfg.remote_addr.clone(), move |e| {
                            let _ = tx.send(AppEvent::Remote(e));
                        });
                        if let Some(c) = &console {
                            c.update(|s| {
                                s.connected = false;
                                s.remote_msg = "正在连接新遥控器…".into();
                            });
                        }
                    }
                    if keys_toggled || (cfg.keys_enabled && att_changed) {
                        if let Some(old_kh) = keys_handle.take() {
                            old_kh.stop();
                        }
                        *held_scroll = None;
                        if cfg.keys_enabled {
                            logging::info(&format!(
                                "普通按键通道热启动（ATT Handle 0x{:04X}）…",
                                cfg.att_hid_handle
                            ));
                            let tx = app_tx.clone();
                            *keys_handle = Some(keys::spawn_keys(cfg.att_hid_handle, move |e| {
                                let _ = tx.send(AppEvent::Key(e));
                            }));
                        } else {
                            logging::info("普通按键已禁用：已停止 USBPcap 采集");
                            if let Some(c) = &console {
                                c.update(|s| {
                                    s.keys_ready = false;
                                    s.keys_msg = KEYS_DISABLED_MSG.into();
                                    s.active_key.clear();
                                });
                            }
                        }
                    }
                    if let Some(c) = &console {
                        c.update(|s| s.config = cfg.clone());
                    }
                    if let Some(tx) = reply {
                        let _ = tx.send(Ok(()));
                    }
                }
            },
            AppEvent::Key(kev) => match kev {
                keys::KeyEvent::Ready(info) => {
                    if !cfg.keys_enabled {
                        return;
                    }
                    logging::info(&format!("按键通道已就绪（USBPcap：{info}）"));
                    if let Some(c) = &console {
                        c.update(|s| {
                            s.keys_ready = true;
                            s.keys_msg = info.clone();
                        });
                    }
                }
                keys::KeyEvent::Unavailable(msg) => {
                    if !cfg.keys_enabled {
                        return;
                    }
                    logging::info(&format!("按键通道未就绪：{msg}"));
                    if let Some(c) = &console {
                        c.update(|s| {
                            s.keys_ready = false;
                            s.keys_msg = msg.clone();
                        });
                    }
                }
                keys::KeyEvent::Down(key_id) => {
                    if !cfg.keys_enabled {
                        return;
                    }
                    if let Some(c) = &console {
                        c.update(|s| {
                            s.last_key = key_id.to_string();
                            s.active_key = key_id.to_string();
                        });
                    }
                    let spec = cfg.key_map.get(key_id).map(|s| s.trim()).unwrap_or("");
                    if spec.is_empty() {
                        logging::info(&format!("按键：{key_id}（未映射）"));
                    } else if let Some(rest) =
                        spec.strip_prefix("TEXT:").or_else(|| spec.strip_prefix("text:"))
                    {
                        if !rest.is_empty() {
                            typer_worker.type_text_async(rest.to_string());
                            logging::info(&format!("按键：{key_id} → {spec}"));
                        }
                    } else {
                        let ok = keys::trigger_action(spec);
                        if keys::is_scroll_action(spec) {
                            // 首次延迟 220ms 后进入连续滚屏，轻点只滚一格、按住不放丝滑连滚
                            *held_scroll = Some((
                                key_id,
                                spec.to_string(),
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
                    if let Some(c) = &console {
                        c.update(|s| {
                            if s.active_key == key_id {
                                s.active_key.clear();
                            }
                        });
                    }
                    if held_scroll
                        .as_ref()
                        .map(|(k, _, _)| *k == key_id)
                        .unwrap_or(false)
                    {
                        *held_scroll = None;
                    }
                }
            },
            AppEvent::Asr(aev) => match aev {
                AsrEvent::Partial { gen, text, .. } => {
                    if gen != *current_gen || text.is_empty() {
                        return;
                    }
                    if cfg.streaming && text != *last_partial_sent {
                        *last_partial_sent = text.clone();
                        typer_worker.partial(gen, text.clone());
                        logging::info(&format!("语音：中间 → {text}"));
                    }
                    if let Some(c) = &console {
                        c.update(|s| {
                            if s.phase == "listening" || s.phase == "polishing" {
                                s.partial = text.clone();
                            }
                        });
                    }
                }
                AsrEvent::Done { gen, result } => {
                    if gen != *current_gen {
                        return;
                    }
                    let still_held = *active && release_at.is_none();
                    let had_text = result.error.is_none() && !result.final_text.trim().is_empty();
                    let audio_fresh = last_audio_at
                        .map(|t| t.elapsed() < Duration::from_millis(1500))
                        .unwrap_or(false);
                    let silent_restart = still_held
                        && result.error.is_none()
                        && !had_text
                        && audio_fresh
                        && *empty_restarts < MAX_EMPTY_RESTARTS;

                    *current = None;
                    *active = false;
                    *release_at = None;
                    *listen_started_at = None;
                    *finish_started_at = None;

                    if silent_restart {
                        *empty_restarts += 1;
                        *error_hide_at = None;
                        *current_gen = current_gen.wrapping_add(1);
                        let new_gen = *current_gen;
                        last_partial_sent.clear();
                        typer_worker.reset(new_gen);
                        let chunks: Vec<Vec<u8>> = pre_roll.drain(..).collect();
                        let sess = launch_session(&client, cfg, chat_history, &app_tx, new_gen, chunks);
                        *current = Some(sess);
                        *active = true;
                        *listen_started_at = Some(Instant::now());
                        if cfg.overlay {
                            overlay.show(OverlayState::Listening);
                            overlay.set_level(pipeline.level());
                        }
                        logging::info(&format!(
                            "语音：服务端静默提前结束，仍按住语音键 —— 自动继续聆听（第 {} 次续接）",
                            *empty_restarts
                        ));
                    } else {
                        if had_text {
                            let final_t = result.final_text.trim().to_string();
                            if !final_t.is_empty() {
                                while chat_history.len() >= MAX_CHAT_HISTORY {
                                    chat_history.pop_front();
                                }
                                chat_history.push_back(ChatTurn {
                                    text: final_t,
                                    time_ms: doubao::now_ms(),
                                });
                            }
                        }
                        handle_done(
                            gen,
                            result,
                            &typer_worker,
                            cfg,
                            &overlay,
                            error_hide_at,
                            console.as_ref(),
                        );
                        if still_held && had_text {
                            *empty_restarts = 0;
                            *error_hide_at = None;
                            *current_gen = current_gen.wrapping_add(1);
                            let new_gen = *current_gen;
                            last_partial_sent.clear();
                            typer_worker.reset(new_gen);
                            let chunks: Vec<Vec<u8>> = pre_roll.drain(..).collect();
                            let sess =
                                launch_session(&client, cfg, chat_history, &app_tx, new_gen, chunks);
                            *current = Some(sess);
                            *active = true;
                            *listen_started_at = Some(Instant::now());
                            *last_audio_at = Some(Instant::now());
                            if cfg.overlay {
                                overlay.show(OverlayState::Listening);
                                overlay.set_level(pipeline.level());
                            }
                            if let Some(c) = &console {
                                c.update(|s| {
                                    s.phase = "listening".into();
                                    s.partial.clear();
                                    s.last_error = None;
                                });
                            }
                            logging::info("语音：服务端已结束本段，仍按住语音键 —— 自动继续聆听");
                        } else {
                            *empty_restarts = 0;
                        }
                    }
                }
            },
            AppEvent::Remote(rev) => match rev {
                remote::RemoteEvent::Connected => {
                    *connected = true;
                    last_remote_msg.clear();
                    pipeline.reset();
                    pre_roll.clear();
                    overlay.set_level(0.0);
                    logging::info("遥控器已连接：ATVV 语音服务就绪（按住语音键说话）");
                    if let Some(c) = &console {
                        c.update(|s| {
                            s.connected = true;
                            s.remote_msg.clear();
                        });
                    }
                }
                remote::RemoteEvent::Disconnected(msg) => {
                    if *connected || msg != *last_remote_msg {
                        logging::info(&format!("遥控器未连接：{msg}"));
                        *last_remote_msg = msg.clone();
                    }
                    *connected = false;
                    if let Some(c) = &console {
                        c.update(|s| {
                            s.connected = false;
                            s.remote_msg = msg.clone();
                        });
                    }
                    if *active {
                        logging::info("语音：连接断开 —— 结束本段并等待已收到的内容");
                        finish_session(active, pipeline, current, cfg, &overlay, true);
                        *release_at = None;
                        *listen_started_at = None;
                        *finish_started_at = Some(Instant::now());
                        if let Some(c) = &console {
                            c.update(|s| s.phase = "polishing".into());
                        }
                    } else {
                        pipeline.reset();
                    }
                    *pending = None;
                    pre_roll.clear();
                    *empty_restarts = 0;
                }
                remote::RemoteEvent::Status(bytes) => {
                    let code = bytes.first().copied().unwrap_or(0xff);
                    if code == 0x04 {
                        if current.is_none() && pending.is_none() {
                            // 空闲时的新一次按下：立刻开新会话
                            *error_hide_at = None;
                            *release_at = None;
                            *empty_restarts = 0;
                            *current_gen = current_gen.wrapping_add(1);
                            let gen = *current_gen;
                            last_partial_sent.clear();
                            typer_worker.reset(gen);
                            let chunks: Vec<Vec<u8>> = pre_roll.drain(..).collect();
                            let sess =
                                launch_session(&client, cfg, chat_history, &app_tx, gen, chunks);
                            *current = Some(sess);
                            *active = true;
                            *listen_started_at = Some(Instant::now());
                            *finish_started_at = None;
                            *last_audio_at = Some(Instant::now());
                            if cfg.overlay {
                                overlay.show(OverlayState::Listening);
                                overlay.set_level(pipeline.level());
                            }
                            logging::info("语音：▼ 开始（按住说话）");
                            if let Some(c) = &console {
                                c.update(|s| {
                                    s.phase = "listening".into();
                                    s.partial.clear();
                                    s.last_error = None;
                                });
                            }
                        } else if let Some(p) = pending.as_mut() {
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
                        } else if release_at
                            .map(|t| t.elapsed() < PRESS_BOUNCE_GUARD)
                            .unwrap_or(false)
                        {
                            // 刚松手 80ms 内收到的 0x04 多为微动开关回弹抖动，忽略
                        } else {
                            // 上一段还在聆听/收尾时又按下了：先收尾上一段，再把新段音频排队缓存起来。
                            if *active {
                                logging::info(
                                    "语音：再次收到按下事件（上一段尚未结束）—— 先收尾上一段，再排队新一段",
                                );
                                finish_session(active, pipeline, current, cfg, &overlay, true);
                                *release_at = None;
                                *listen_started_at = None;
                                *finish_started_at = Some(Instant::now());
                                if let Some(c) = &console {
                                    c.update(|s| s.phase = "polishing".into());
                                }
                            }
                            let mut audio = VecDeque::new();
                            while let Some(ch) = pre_roll.pop_front() {
                                audio.push_back(ch);
                            }
                            *pending = Some(PendingPress {
                                audio,
                                released: false,
                                release_at: None,
                                flushed: false,
                            });
                            logging::info("语音：新按下已排队，上一段收尾后立即开始");
                        }
                    } else if code == 0x00 {
                        if *active && release_at.is_none() {
                            // 不立刻 finish：再收 180ms 尾巴音频，防止最后几帧被切掉
                            logging::info("语音：▲ 松开（开始校验 / 二次纠错）");
                            *release_at = Some(Instant::now());
                            if cfg.overlay {
                                overlay.set_state(OverlayState::Polishing);
                            }
                            if let Some(c) = &console {
                                c.update(|s| s.phase = "polishing".into());
                            }
                        } else if let Some(p) = pending.as_mut() {
                            if !p.released && p.release_at.is_none() {
                                p.release_at = Some(Instant::now());
                                logging::info(
                                    "语音：▲ 松开（排队段收尾宽限中，等上一段完成后一起识别）",
                                );
                            }
                        }
                    } else if code == 0x08 || code == 0x0a || code == 0x0b {
                        // 正常同步帧：按下后依次收到的 0x08 / CAPS(0x0a) / 0x0b，不记日志
                    } else if code != 0x00 && code != 0x04 {
                        logging::info(&format!("语音：未识别的状态帧 0x{code:02x}"));
                    }
                }
                remote::RemoteEvent::Audio(bytes) => {
                    *last_audio_at = Some(Instant::now());
                    let chunks = pipeline.feed_adpcm(&bytes);
                    if cfg.overlay && (*active || pending.as_ref().map(|p| !p.flushed).unwrap_or(false))
                    {
                        overlay.set_level(pipeline.level());
                    }
                    for chunk in chunks {
                        if *active {
                            if let Some(sess) = current {
                                sess.feed(&chunk);
                            }
                        } else if let Some(p) = pending.as_mut().filter(|p| !p.flushed) {
                            while p.audio.len() >= MAX_PENDING_AUDIO_CHUNKS {
                                p.audio.pop_front();
                            }
                            p.audio.push_back(chunk);
                        } else {
                            // 按下事件可能比第一帧音频晚到一点：留最近 160ms 音频做 pre-roll
                            while pre_roll.len() >= 8 {
                                pre_roll.pop_front();
                            }
                            pre_roll.push_back(chunk);
                        }
                    }
                }
            },
        }
    };

    sync_tray_status(&overlay, connected, active, current.is_some(), error_hide_at.is_some());

    while running {
        // ---- 按住不放连续滚屏（SCROLL_UP / SCROLL_DOWN）----
        if let Some((_, ref spec, ref mut next_at)) = held_scroll {
            if cfg.keys_enabled && Instant::now() >= *next_at {
                let _ = keys::trigger_action(spec);
                *next_at = Instant::now() + Duration::from_millis(75);
            }
        }

        // ---- 看门狗 1：按住超过上限仍未收到松开事件 → 按松手处理 ----
        if active
            && listen_started_at
                .map(|t| t.elapsed() >= MAX_LISTEN)
                .unwrap_or(false)
        {
            logging::info(&format!(
                "语音：⏱ 聆听超过 {} 秒仍未收到松开事件 —— 自动结束",
                MAX_LISTEN.as_secs()
            ));
            finish_session(&mut active, &mut pipeline, &current, &cfg, &overlay, true);
            release_at = None;
            listen_started_at = None;
            finish_started_at = Some(Instant::now());
            if let Some(c) = &console {
                c.update(|s| s.phase = "polishing".into());
            }
        }

        // ---- 看门狗 2：松手后长时间等不到最终结果 → 取消会话并收起标志 ----
        if !active && current.is_some() {
            if let Some(t) = finish_started_at {
                if t.elapsed() >= MAX_POLISH {
                    logging::info(&format!(
                        "语音：⏱ 等待最终结果超过 {} 秒 —— 取消并收起标志",
                        MAX_POLISH.as_secs()
                    ));
                    if let Some(old) = current.take() {
                        old.cancel();
                    }
                    pipeline.reset();
                    current_gen = current_gen.wrapping_add(1);
                    release_at = None;
                    finish_started_at = None;
                    if cfg.overlay {
                        overlay.hide();
                    }
                    if let Some(c) = &console {
                        c.update(|s| {
                            s.phase = "idle".into();
                            s.partial.clear();
                            s.last_error = Some("等待最终结果超时（已自动结束）".into());
                        });
                    }
                }
            }
        }

        // ---- 看门狗 3：按着但音频流停了（松开帧丢失/蓝牙流停了）→ 自动按松开收尾 ----
        if active
            && release_at.is_none()
            && last_audio_at
                .map(|t| t.elapsed() >= NO_AUDIO_RELEASE)
                .unwrap_or(false)
        {
            logging::info(&format!(
                "语音：超过 {} 秒没有收到音频帧 —— 视为已松开并结束本段",
                NO_AUDIO_RELEASE.as_secs()
            ));
            release_at = Some(Instant::now());
            if cfg.overlay {
                overlay.set_state(OverlayState::Polishing);
            }
            if let Some(c) = &console {
                c.update(|s| s.phase = "polishing".into());
            }
        }

        // ---- 松手后的尾部音频宽限：多收 180ms 再 finish，避免最后几帧被切掉 ----
        if active
            && release_at
                .map(|t| t.elapsed() >= RELEASE_TAIL_GRACE)
                .unwrap_or(false)
        {
            finish_session(&mut active, &mut pipeline, &current, &cfg, &overlay, true);
            release_at = None;
            listen_started_at = None;
            finish_started_at = Some(Instant::now());
            if let Some(c) = &console {
                c.update(|s| s.phase = "polishing".into());
            }
        }

        // ---- 排队段松开后的尾部音频宽限：满 180ms 后 flush_partial 并重置 ADPCM ----
        if let Some(p) = pending.as_mut() {
            if !p.flushed
                && p.release_at
                    .map(|t| t.elapsed() >= RELEASE_TAIL_GRACE)
                    .unwrap_or(false)
            {
                flush_pending_tail(p, &mut pipeline);
            }
        }

        // ---- 上一段已经收尾（或已超时取消）后，启动排队中的下一段 ----
        if current.is_none() {
            if let Some(mut p) = pending.take() {
                if p.release_at.is_some() && !p.flushed {
                    flush_pending_tail(&mut p, &mut pipeline);
                }
                error_hide_at = None;
                release_at = None;
                empty_restarts = 0;
                current_gen = current_gen.wrapping_add(1);
                let gen = current_gen;
                last_partial_sent.clear();
                typer_worker.reset(gen);
                let sess = launch_session(&client, &cfg, &chat_history, &app_tx, gen, p.audio);
                current = Some(sess);
                if p.released {
                    // 排队段在启动前就已松开：只收尾缓存的音频，不要把当前 pipeline 残余串进去
                    active = true;
                    finish_session(&mut active, &mut pipeline, &current, &cfg, &overlay, false);
                    listen_started_at = None;
                    finish_started_at = Some(Instant::now());
                    if let Some(c) = &console {
                        c.update(|s| {
                            s.phase = "polishing".into();
                            s.partial.clear();
                        });
                    }
                    logging::info("语音：排队中的语音开始识别（已松开）");
                } else {
                    active = true;
                    listen_started_at = Some(Instant::now());
                    finish_started_at = None;
                    last_audio_at = Some(Instant::now());
                    if cfg.overlay {
                        overlay.show(OverlayState::Listening);
                        overlay.set_level(pipeline.level());
                    }
                    if let Some(c) = &console {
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
        if let Some(t) = error_hide_at {
            if Instant::now() >= t {
                if cfg.overlay {
                    overlay.hide();
                }
                error_hide_at = None;
                if let Some(c) = &console {
                    c.update(|s| {
                        if s.phase == "error" {
                            s.phase = "idle".into();
                        }
                    });
                }
            }
        }

        // 同步托盘图标与提示状态
        sync_tray_status(
            &overlay,
            connected,
            active,
            current.is_some(),
            error_hide_at.is_some(),
        );

        // ---- 计算所有活跃定时器的最早到期时间；空闲时完全阻塞（0% 待机 CPU）----
        let mut next_deadline: Option<Instant> = None;
        if let Some((_, _, next_at)) = &held_scroll {
            if cfg.keys_enabled {
                next_deadline = min_deadline(next_deadline, *next_at);
            }
        }
        if active {
            if let Some(t) = listen_started_at {
                next_deadline = min_deadline(next_deadline, t + MAX_LISTEN);
            }
            if let Some(t) = release_at {
                next_deadline = min_deadline(next_deadline, t + RELEASE_TAIL_GRACE);
            } else if let Some(t) = last_audio_at {
                next_deadline = min_deadline(next_deadline, t + NO_AUDIO_RELEASE);
            }
        } else if current.is_some() {
            if let Some(t) = finish_started_at {
                next_deadline = min_deadline(next_deadline, t + MAX_POLISH);
            }
        }
        if let Some(p) = &pending {
            if !p.flushed {
                if let Some(t) = p.release_at {
                    next_deadline = min_deadline(next_deadline, t + RELEASE_TAIL_GRACE);
                }
            }
        }
        if let Some(t) = error_hide_at {
            next_deadline = min_deadline(next_deadline, t);
        }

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
            handle_event(
                ev,
                &mut cfg,
                &mut remote_handle,
                &mut keys_handle,
                &mut pipeline,
                &mut pre_roll,
                &mut chat_history,
                &mut last_partial_sent,
                &mut active,
                &mut current,
                &mut current_gen,
                &mut connected,
                &mut last_remote_msg,
                &mut error_hide_at,
                &mut listen_started_at,
                &mut finish_started_at,
                &mut release_at,
                &mut last_audio_at,
                &mut empty_restarts,
                &mut pending,
                &mut held_scroll,
                &mut running,
            );
            if !running {
                break;
            }
            while let Ok(ev) = app_rx.try_recv() {
                handle_event(
                    ev,
                    &mut cfg,
                    &mut remote_handle,
                    &mut keys_handle,
                    &mut pipeline,
                    &mut pre_roll,
                    &mut chat_history,
                    &mut last_partial_sent,
                    &mut active,
                    &mut current,
                    &mut current_gen,
                    &mut connected,
                    &mut last_remote_msg,
                    &mut error_hide_at,
                    &mut listen_started_at,
                    &mut finish_started_at,
                    &mut release_at,
                    &mut last_audio_at,
                    &mut empty_restarts,
                    &mut pending,
                    &mut held_scroll,
                    &mut running,
                );
                if !running {
                    break;
                }
            }
        }
    }

    if let Some(sess) = current.take() {
        sess.cancel();
    }
    if let Some(kh) = keys_handle.take() {
        kh.stop();
    }
    remote_handle.stop();
    typer_worker.stop();
    if let Some(c) = &console {
        c.stop();
    }
    if cfg.overlay {
        overlay.hide();
    }
    overlay.shutdown();
    std::thread::sleep(Duration::from_millis(200));
    logging::info("VibeMote 已退出");
}

fn acquire_single_instance(
) -> Option<Option<windows::Win32::Foundation::HANDLE>> {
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
