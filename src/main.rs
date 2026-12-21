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
//! 带本地网页控制台（127.0.0.1:8787，风格移植自原 Python 版控制台）。
//! 常驻内存小、无 Python 运行时、无虚拟声卡依赖、无按键注入依赖。

mod audio;
mod config;
mod console;
mod doubao;
mod input;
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
use doubao::{DoubaoClient, StreamOptions, StreamResult, StreamSession};
use input::StreamingTyper;
use overlay::{Overlay, OverlayState, UiEvent};

/// 最长单次聆听时长：超过后仍没收到遥控器的松开事件，就自动结束（兜底）
const MAX_LISTEN: Duration = Duration::from_secs(120);
/// 松手后等待最终识别/润色的最长时间：超过就取消并收起悬浮标志
const MAX_POLISH: Duration = Duration::from_secs(25);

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

fn stream_opts(cfg: &Config) -> StreamOptions {
    StreamOptions {
        organize: cfg.organize,
        space_cn_en_nb: cfg.space_cn_en_nb,
        space_newline: cfg.space_newline,
        app_name: cfg.app_name.clone(),
        timeout: Duration::from_secs(60),
        connect_timeout: Duration::from_secs(12),
    }
}

fn start_session(
    client: &Arc<DoubaoClient>,
    cfg: &Config,
    asr_tx: &mpsc::Sender<AsrEvent>,
    gen: u64,
) -> Arc<StreamSession> {
    let txp = asr_tx.clone();
    let on_partial: doubao::PartialFn = Arc::new(move |text: &str, is_final: bool| {
        let _ = txp.send(AsrEvent::Partial {
            gen,
            text: text.to_string(),
            is_final,
        });
    });
    let txd = asr_tx.clone();
    let on_done: doubao::DoneFn = Arc::new(move |result: StreamResult| {
        let _ = txd.send(AsrEvent::Done { gen, result });
    });
    client.open_stream(stream_opts(cfg), Some(on_partial), on_done)
}

fn finish_session(
    active: &mut bool,
    pipeline: &mut AudioPipeline,
    current: &Option<Arc<StreamSession>>,
    cfg: &Config,
    overlay: &Overlay,
) {
    *active = false;
    match current {
        Some(sess) => {
            if let Some(chunk) = pipeline.flush_partial() {
                sess.feed(&chunk);
            }
            sess.finish();
            if cfg.overlay {
                overlay.set_state(OverlayState::Polishing);
            }
        }
        None => {
            // 没有会话也要把标志收掉，避免残留的胶囊永远挂在屏幕上
            if cfg.overlay {
                overlay.hide();
            }
        }
    }
}

fn handle_done(
    result: StreamResult,
    typer: &mut StreamingTyper,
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
        logging::info("语音：没有识别到语音");
        if let Some(c) = console {
            c.update(|s| {
                s.phase = "idle".into();
                s.partial.clear();
                s.last_error = Some("没有识别到语音".into());
            });
        }
    } else {
        if final_text != typer.typed() {
            let ok = typer.replace_all(&final_text);
            if !ok {
                logging::info("语音：⚠ 文本注入时 SendInput 未全部成功（目标窗口可能有输入限制）");
            }
        }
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
        "配置：地址={} 流式上屏={} 二次纠错={} 悬浮标志={} 增益={:.1} AGC={}",
        if cfg.remote_addr.is_empty() {
            "（未设置）"
        } else {
            cfg.remote_addr.as_str()
        },
        cfg.streaming,
        cfg.organize,
        cfg.overlay,
        cfg.gain,
        cfg.agc
    ));

    let (overlay, ui_rx) = Overlay::spawn();
    let ui_tx = match Overlay::ui_sender() {
        Some(tx) => tx,
        None => return,
    };
    let console = Console::start(&cfg, ui_tx);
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

    let (remote_tx, remote_rx) = mpsc::channel();
    let remote_handle = remote::spawn_remote(cfg.remote_addr.clone(), remote_tx);
    let (asr_tx, asr_rx) = mpsc::channel::<AsrEvent>();

    let mut pipeline = AudioPipeline::new(cfg.gain, cfg.agc);
    let mut pre_roll: VecDeque<Vec<u8>> = VecDeque::new();
    let mut typer = StreamingTyper::new();
    let mut active = false;
    let mut current: Option<Arc<StreamSession>> = None;
    let mut current_gen: u64 = 0;
    let mut connected = false;
    let mut last_remote_msg = String::new();
    let mut error_hide_at: Option<Instant> = None;
    let mut listen_started_at: Option<Instant> = None;
    let mut finish_started_at: Option<Instant> = None;
    let mut remote_dead = false;
    let mut running = true;

    while running {
        // ---- 托盘菜单 / 网页控制台事件 ----
        while let Ok(ev) = ui_rx.try_recv() {
            match ev {
                UiEvent::Quit => {
                    running = false;
                    break;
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
                    let had_session = active || current.is_some();
                    active = false;
                    if let Some(old) = current.take() {
                        old.cancel();
                    }
                    current_gen = current_gen.wrapping_add(1);
                    error_hide_at = None;
                    listen_started_at = None;
                    finish_started_at = None;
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
                UiEvent::UpdateConfig(mut new_cfg) => {
                    new_cfg.remote_addr = new_cfg.remote_addr.trim().to_string();
                    if !new_cfg.remote_addr.is_empty()
                        && remote::parse_addr(&new_cfg.remote_addr).is_none()
                    {
                        logging::info("配置更新被拒绝：遥控器蓝牙地址格式无效");
                    } else {
                        new_cfg.app_name = new_cfg.app_name.trim().to_string();
                        if new_cfg.app_name.is_empty() {
                            new_cfg.app_name = "com.android.chrome".into();
                        }
                        if !new_cfg.gain.is_finite() {
                            new_cfg.gain = 4.0;
                        }
                        new_cfg.gain = new_cfg.gain.clamp(0.5, 12.0);
                        let remote_changed = new_cfg.remote_addr != cfg.remote_addr;
                        cfg = new_cfg;
                        match cfg.save() {
                            Ok(()) => logging::info(&format!(
                                "配置已更新：流式上屏={} 二次纠错={} 悬浮标志={} 增益={:.1} AGC={}",
                                cfg.streaming, cfg.organize, cfg.overlay, cfg.gain, cfg.agc
                            )),
                            Err(e) => logging::info(&format!("保存配置失败：{e}")),
                        }
                        pipeline.set_params(cfg.gain, cfg.agc);
                        if !cfg.overlay {
                            overlay.hide();
                        }
                        if remote_changed {
                            logging::info("遥控器蓝牙地址已更改：重启 VibeMote 后生效");
                        }
                        if let Some(c) = &console {
                            c.update(|s| s.config = cfg.clone());
                        }
                    }
                }
            }
        }
        if !running {
            break;
        }

        // ---- 识别事件 ----
        while let Ok(ev) = asr_rx.try_recv() {
            match ev {
                AsrEvent::Partial { gen, text, .. } => {
                    if gen != current_gen || text.is_empty() {
                        continue;
                    }
                    if cfg.streaming {
                        let changed = text != typer.typed();
                        if changed {
                            let ok = typer.replace_all(&text);
                            logging::info(&format!("语音：中间 → {text}"));
                            if !ok {
                                logging::info(
                                    "语音：⚠ 中间结果注入时 SendInput 未全部成功",
                                );
                            }
                        }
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
                    if gen != current_gen {
                        continue;
                    }
                    current = None;
                    active = false;
                    listen_started_at = None;
                    finish_started_at = None;
                    handle_done(
                        result,
                        &mut typer,
                        &cfg,
                        &overlay,
                        &mut error_hide_at,
                        console.as_ref(),
                    );
                }
            }
        }

        // ---- 看门狗 1：按住超过上限仍未收到松开事件 → 按松手处理，避免永远停在「聆听中」 ----
        if active
            && listen_started_at
                .map(|t| t.elapsed() >= MAX_LISTEN)
                .unwrap_or(false)
        {
            logging::info(&format!(
                "语音：⏱ 聆听超过 {} 秒仍未收到松开事件 —— 自动结束",
                MAX_LISTEN.as_secs()
            ));
            finish_session(&mut active, &mut pipeline, &current, &cfg, &overlay);
            listen_started_at = None;
            finish_started_at = Some(Instant::now());
            if let Some(c) = &console {
                c.update(|s| s.phase = "polishing".into());
            }
        }

        // ---- 看门狗 2：松手后长时间等不到最终结果 → 取消会话并收起标志，避免永远停在「润色中」 ----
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
                    current_gen = current_gen.wrapping_add(1);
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

        // 错误标志显示 1.5 秒后隐藏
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

        // ---- 遥控器 / 音频事件 ----
        if remote_dead {
            // 蓝牙线程已经退出（例如地址未设置/无效）：保持常驻与控制台可用，不要拖垮整个进程
            std::thread::sleep(Duration::from_millis(15));
        } else {
        match remote_rx.recv_timeout(Duration::from_millis(15)) {
            Ok(remote::RemoteEvent::Connected) => {
                connected = true;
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
            Ok(remote::RemoteEvent::Disconnected(msg)) => {
                if connected || msg != last_remote_msg {
                    logging::info(&format!("遥控器未连接：{msg}"));
                    last_remote_msg = msg.clone();
                }
                connected = false;
                if let Some(c) = &console {
                    c.update(|s| {
                        s.connected = false;
                        s.remote_msg = msg.clone();
                    });
                }
                if active {
                    logging::info("语音：连接断开 —— 结束本段并等待已收到的内容");
                    finish_session(&mut active, &mut pipeline, &current, &cfg, &overlay);
                    listen_started_at = None;
                    finish_started_at = Some(Instant::now());
                    if let Some(c) = &console {
                        c.update(|s| s.phase = "polishing".into());
                    }
                }
            }
            Ok(remote::RemoteEvent::Status(bytes)) => {
                let code = bytes.first().copied().unwrap_or(0xff);
                if code == 0x04 {
                    // 新的一次按下。如果上一段还在聆听/润色：把旧的取消掉再重新开始
                    // （遥控器松开事件丢失时，旧实现直接忽略这次按下 → 永远结束不了）
                    if active || current.is_some() {
                        logging::info(
                            "语音：再次收到按下事件（上一段尚未结束）—— 取消旧会话并重新开始",
                        );
                        if let Some(old) = current.take() {
                            old.cancel();
                        }
                    }
                    active = true;
                    listen_started_at = Some(Instant::now());
                    finish_started_at = None;
                    error_hide_at = None;
                    current_gen = current_gen.wrapping_add(1);
                    let gen = current_gen;
                    typer = StreamingTyper::new();
                    let sess = start_session(&client, &cfg, &asr_tx, gen);
                    for c in pre_roll.drain(..) {
                        sess.feed(&c);
                    }
                    sess.start();
                    current = Some(sess);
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
                } else if code == 0x00 && active {
                    logging::info("语音：▲ 松开（开始校验 / 二次纠错）");
                    finish_session(&mut active, &mut pipeline, &current, &cfg, &overlay);
                    listen_started_at = None;
                    finish_started_at = Some(Instant::now());
                    if let Some(c) = &console {
                        c.update(|s| s.phase = "polishing".into());
                    }
                } else if code == 0x08 || code == 0x0a || code == 0x0b {
                    // 正常同步帧：按下后依次收到的 0x08 / CAPS(0x0a) / 0x0b，不记日志
                } else if code != 0x00 && code != 0x04 {
                    logging::info(&format!("语音：未识别的状态帧 0x{code:02x}"));
                }
            }
            Ok(remote::RemoteEvent::Audio(bytes)) => {
                let chunks = pipeline.feed_adpcm(&bytes);
                if cfg.overlay {
                    overlay.set_level(pipeline.level());
                }
                for chunk in chunks {
                    if active {
                        if let Some(sess) = &current {
                            sess.feed(&chunk);
                        }
                    } else {
                        // 按下事件可能比第一帧音频晚到一点：留最近 160ms 音频做 pre-roll
                        while pre_roll.len() >= 8 {
                            pre_roll.pop_front();
                        }
                        pre_roll.push_back(chunk);
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                remote_dead = true;
                logging::info("遥控器线程已停止：请检查蓝牙地址；修改配置后重启 VibeMote");
                if let Some(c) = &console {
                    c.update(|s| {
                        s.connected = false;
                        s.remote_msg = "遥控器线程已停止".into();
                    });
                }
            }
        }
        }
    }

    if let Some(sess) = current.take() {
        sess.cancel();
    }
    remote_handle.stop();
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
