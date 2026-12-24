//! 薄 JNI 桥：`com.vibemote.bridge.RustCore` 的全部 `external fun`。
//!
//! 安全红线：所有 `extern "system" fn` 全程 `catch_unwind` 包裹且零 `unwrap()`，
//! 任何 panic 都不会跨越 FFI 边界导致 App 闪退；出错时返回安全的默认值。

#![allow(non_snake_case)]

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex};

use jni::objects::{GlobalRef, JByteArray, JObject, JString, JValue};
use jni::sys::{jboolean, jbyteArray, jfloat, jint, jstring};
use jni::{JNIEnv, JavaVM};

use vibemote_core::framing::BT_SPP_SERVICE_UUID_STR;
use vibemote_core::pcm::Pcm16Framer;
use vibemote_core::presets::{builtin_presets, ActionButton};

use crate::discovery::discover_hosts;
use crate::net::{NetCallback, NetClient};

/// 蓝牙 SPP 语音链路共用的 PCM16 分帧状态（与 WiFi/USB 相同的 640B / 20ms 帧）。
struct SppPcm {
    framer: Pcm16Framer,
}

impl SppPcm {
    fn new() -> Self {
        Self {
            framer: Pcm16Framer::new(false),
        }
    }

    fn reset(&mut self) {
        self.framer.reset();
    }

    /// 喂入原始 PCM16 LE，切出的完整 640B 帧顺序拼接返回。
    fn feed(&mut self, pcm: &[u8]) -> Vec<u8> {
        let frames = self.framer.feed(pcm);
        let mut out = Vec::with_capacity(frames.len() * vibemote_core::pcm::PCM_FRAME_BYTES);
        for frame in frames {
            out.extend_from_slice(&frame);
        }
        out
    }

    /// 收尾补齐不足 640B 的尾巴帧；无残留时返回空数组。
    fn flush(&mut self) -> Vec<u8> {
        match self.framer.flush_partial() {
            Some(frame) => frame,
            None => Vec::new(),
        }
    }

    fn level(&self) -> f32 {
        self.framer.level()
    }
}

/// 静态单例：Android 端只保留一条蓝牙 SPP 语音分帧链路。
static SPP_PCM: Mutex<Option<SppPcm>> = Mutex::new(None);

fn with_spp_pcm<T>(f: impl FnOnce(&mut SppPcm) -> T) -> T {
    let mut guard = SPP_PCM.lock().unwrap_or_else(|p| p.into_inner());
    let state = guard.get_or_insert_with(SppPcm::new);
    f(state)
}

static ENGINE: Mutex<Option<NetClient>> = Mutex::new(None);

fn lock_engine() -> std::sync::MutexGuard<'static, Option<NetClient>> {
    ENGINE.lock().unwrap_or_else(|p| p.into_inner())
}

fn with_client<T>(f: impl FnOnce(&NetClient) -> T) -> Option<T> {
    let g = lock_engine();
    g.as_ref().map(f)
}

fn jstring_to_string(env: &mut JNIEnv, s: &JString) -> Option<String> {
    if s.is_null() {
        return None;
    }
    env.get_string(s).ok().map(String::from)
}

/// 回调分发器：从 Rust 网络线程安全地 attach 到 JVM 并调用 Kotlin `RustCallback`。
struct JniCallback {
    vm: JavaVM,
    callback: GlobalRef,
}

impl NetCallback for JniCallback {
    fn on_connection_changed(&self, state: &str, host: &str, rtt_ms: u32) {
        let Ok(mut env) = self.vm.attach_current_thread_as_daemon() else {
            return;
        };
        let Ok(state_j) = env.new_string(state) else {
            return;
        };
        let Ok(host_j) = env.new_string(host) else {
            return;
        };
        let state_o = JObject::from(state_j);
        let host_o = JObject::from(host_j);
        let args = [
            JValue::Object(&state_o),
            JValue::Object(&host_o),
            JValue::Int(rtt_ms.min(i32::MAX as u32) as i32),
        ];
        let _ = env.call_method(
            self.callback.as_obj(),
            "onConnectionChanged",
            "(Ljava/lang/String;Ljava/lang/String;I)V",
            &args,
        );
        let _ = env.exception_clear();
    }

    fn on_server_message(&self, json: &str) {
        let Ok(mut env) = self.vm.attach_current_thread_as_daemon() else {
            return;
        };
        let Ok(s) = env.new_string(json) else {
            return;
        };
        let o = JObject::from(s);
        let _ = env.call_method(
            self.callback.as_obj(),
            "onServerMessage",
            "(Ljava/lang/String;)V",
            &[JValue::Object(&o)],
        );
        let _ = env.exception_clear();
    }
}

/// 首次 `nativeInit(callback)`：保存全局回调引用并启动网络线程。
#[no_mangle]
pub extern "system" fn Java_com_vibemote_bridge_RustCore_nativeInit<'local>(
    env: JNIEnv<'local>,
    _this: JObject<'local>,
    callback: JObject<'local>,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if callback.is_null() {
            return;
        }
        let Ok(vm) = env.get_java_vm() else {
            return;
        };
        let Ok(callback) = env.new_global_ref(&callback) else {
            return;
        };
        let bridge: Arc<dyn NetCallback> = Arc::new(JniCallback { vm, callback });
        let net = NetClient::spawn(bridge);
        let old = {
            let mut g = lock_engine();
            g.replace(net)
        };
        if let Some(old) = old {
            old.shutdown();
        }
    }));
}

#[no_mangle]
pub extern "system" fn Java_com_vibemote_bridge_RustCore_nativeShutdown<'local>(
    _env: JNIEnv<'local>,
    _this: JObject<'local>,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let old = {
            let mut g = lock_engine();
            g.take()
        };
        if let Some(old) = old {
            old.shutdown();
        }
    }));
}

/// 同步 UDP 广播发现，返回 `Vec<DiscoveredHost>` 的 JSON 数组字符串。
#[no_mangle]
pub extern "system" fn Java_com_vibemote_bridge_RustCore_nativeDiscoverHosts<'local>(
    env: JNIEnv<'local>,
    _this: JObject<'local>,
    timeout_ms: jint,
) -> jstring {
    catch_unwind(AssertUnwindSafe(|| {
        let timeout = timeout_ms.clamp(100, 10_000) as u64;
        let hosts = discover_hosts(timeout);
        let json = serde_json::to_string(&hosts).unwrap_or_else(|_| "[]".into());
        env.new_string(json)
            .map(|s| s.into_raw())
            .unwrap_or_else(|_| JObject::null().into_raw())
    }))
    .unwrap_or_else(|_| JObject::null().into_raw())
}

#[no_mangle]
pub extern "system" fn Java_com_vibemote_bridge_RustCore_nativeConnect<'local>(
    mut env: JNIEnv<'local>,
    _this: JObject<'local>,
    host: JString<'local>,
    port: jint,
    pin: JString<'local>,
    token: JString<'local>,
    device_name: JString<'local>,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let host = jstring_to_string(&mut env, &host).unwrap_or_default();
        let pin = jstring_to_string(&mut env, &pin).unwrap_or_default();
        let token = jstring_to_string(&mut env, &token).unwrap_or_default();
        let device_name = jstring_to_string(&mut env, &device_name).unwrap_or_default();
        let port = port.clamp(0, u16::MAX as i32) as u16;
        with_client(|c| c.connect(&host, port, &pin, &token, &device_name));
    }));
}

#[no_mangle]
pub extern "system" fn Java_com_vibemote_bridge_RustCore_nativeDisconnect<'local>(
    _env: JNIEnv<'local>,
    _this: JObject<'local>,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        with_client(|c| c.disconnect());
    }));
}

#[no_mangle]
pub extern "system" fn Java_com_vibemote_bridge_RustCore_nativeVoiceStart<'local>(
    _env: JNIEnv<'local>,
    _this: JObject<'local>,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        with_client(|c| c.voice_start());
    }));
}

/// 喂入原始录音 PCM16 LE 字节数组：立即分帧发送并返回当前 RMS 电平（0..=1）。
#[no_mangle]
pub extern "system" fn Java_com_vibemote_bridge_RustCore_nativeFeedPcm16<'local>(
    env: JNIEnv<'local>,
    _this: JObject<'local>,
    pcm: JByteArray<'local>,
) -> jfloat {
    catch_unwind(AssertUnwindSafe(|| {
        if pcm.is_null() {
            return 0.0f32;
        }
        let Ok(bytes) = env.convert_byte_array(&pcm) else {
            return 0.0f32;
        };
        with_client(|c| c.feed_pcm16(&bytes)).unwrap_or(0.0f32)
    }))
    .unwrap_or(0.0f32)
}

#[no_mangle]
pub extern "system" fn Java_com_vibemote_bridge_RustCore_nativeVoiceEnd<'local>(
    _env: JNIEnv<'local>,
    _this: JObject<'local>,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        with_client(|c| c.voice_end());
    }));
}

#[no_mangle]
pub extern "system" fn Java_com_vibemote_bridge_RustCore_nativeVoiceCancel<'local>(
    _env: JNIEnv<'local>,
    _this: JObject<'local>,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        with_client(|c| c.voice_cancel());
    }));
}

#[no_mangle]
pub extern "system" fn Java_com_vibemote_bridge_RustCore_nativeTriggerAction<'local>(
    mut env: JNIEnv<'local>,
    _this: JObject<'local>,
    preset_id: JString<'local>,
    action_id: JString<'local>,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let preset_id = jstring_to_string(&mut env, &preset_id).unwrap_or_default();
        let action_id = jstring_to_string(&mut env, &action_id).unwrap_or_default();
        if action_id.trim().is_empty() {
            return;
        }
        with_client(|c| c.trigger_action(&preset_id, &action_id));
    }));
}

#[no_mangle]
pub extern "system" fn Java_com_vibemote_bridge_RustCore_nativeSendScroll<'local>(
    _env: JNIEnv<'local>,
    _this: JObject<'local>,
    delta: jint,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        with_client(|c| c.send_scroll(delta));
    }));
}

#[no_mangle]
pub extern "system" fn Java_com_vibemote_bridge_RustCore_nativeSelectPreset<'local>(
    mut env: JNIEnv<'local>,
    _this: JObject<'local>,
    preset_id: JString<'local>,
    locked: jboolean,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let preset_id = jstring_to_string(&mut env, &preset_id).unwrap_or_default();
        if preset_id.trim().is_empty() {
            return;
        }
        with_client(|c| c.select_preset(&preset_id, locked != 0));
    }));
}

#[no_mangle]
pub extern "system" fn Java_com_vibemote_bridge_RustCore_nativeSetAutoFollow<'local>(
    _env: JNIEnv<'local>,
    _this: JObject<'local>,
    enabled: jboolean,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        with_client(|c| c.set_auto_follow(enabled != 0));
    }));
}

#[no_mangle]
pub extern "system" fn Java_com_vibemote_bridge_RustCore_nativeUpdateAction<'local>(
    mut env: JNIEnv<'local>,
    _this: JObject<'local>,
    preset_id: JString<'local>,
    action_json: JString<'local>,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let preset_id = jstring_to_string(&mut env, &preset_id).unwrap_or_default();
        let action_json = jstring_to_string(&mut env, &action_json).unwrap_or_default();
        let Ok(action) = serde_json::from_str::<ActionButton>(&action_json) else {
            return;
        };
        with_client(|c| c.update_action(&preset_id, action));
    }));
}

#[no_mangle]
pub extern "system" fn Java_com_vibemote_bridge_RustCore_nativeGetBuiltinPresetsJson<'local>(
    env: JNIEnv<'local>,
    _this: JObject<'local>,
) -> jstring {
    catch_unwind(AssertUnwindSafe(|| {
        let json = serde_json::to_string(&builtin_presets()).unwrap_or_else(|_| "[]".into());
        env.new_string(json)
            .map(|s| s.into_raw())
            .unwrap_or_else(|_| JObject::null().into_raw())
    }))
    .unwrap_or_else(|_| JObject::null().into_raw())
}

/// 返回双端共享的蓝牙 SPP 服务 UUID 字符串。
#[no_mangle]
pub extern "system" fn Java_com_vibemote_bridge_RustCore_nativeGetBtSppUuid<'local>(
    env: JNIEnv<'local>,
    _this: JObject<'local>,
) -> jstring {
    catch_unwind(AssertUnwindSafe(|| {
        env.new_string(BT_SPP_SERVICE_UUID_STR)
            .map(|s| s.into_raw())
            .unwrap_or_else(|_| JObject::null().into_raw())
    }))
    .unwrap_or_else(|_| JObject::null().into_raw())
}

/// 重置蓝牙 SPP 语音 PCM 分帧状态。
#[no_mangle]
pub extern "system" fn Java_com_vibemote_bridge_RustCore_nativeSppPcmReset<'local>(
    _env: JNIEnv<'local>,
    _this: JObject<'local>,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        with_spp_pcm(|s| s.reset());
    }));
}

/// 将输入 PCM16 LE 经 `Pcm16Framer::feed` 切成 0..N 帧 640B 拼接返回。
#[no_mangle]
pub extern "system" fn Java_com_vibemote_bridge_RustCore_nativeSppPcmFeed<'local>(
    env: JNIEnv<'local>,
    _this: JObject<'local>,
    pcm: JByteArray<'local>,
) -> jbyteArray {
    catch_unwind(AssertUnwindSafe(|| {
        if pcm.is_null() {
            return JObject::null().into_raw();
        }
        let Ok(bytes) = env.convert_byte_array(&pcm) else {
            return JObject::null().into_raw();
        };
        let out = with_spp_pcm(|s| s.feed(&bytes));
        env.byte_array_from_slice(&out)
            .map(|a| a.into_raw())
            .unwrap_or_else(|_| JObject::null().into_raw())
    }))
    .unwrap_or_else(|_| JObject::null().into_raw())
}

/// 收尾补齐不足 640B 的尾巴帧；没有残留时返回空数组。
#[no_mangle]
pub extern "system" fn Java_com_vibemote_bridge_RustCore_nativeSppPcmFlush<'local>(
    env: JNIEnv<'local>,
    _this: JObject<'local>,
) -> jbyteArray {
    catch_unwind(AssertUnwindSafe(|| {
        let out = with_spp_pcm(|s| s.flush());
        env.byte_array_from_slice(&out)
            .map(|a| a.into_raw())
            .unwrap_or_else(|_| JObject::null().into_raw())
    }))
    .unwrap_or_else(|_| JObject::null().into_raw())
}

/// 最新 RMS 电平（0.0..=1.0），供手机声波动画使用。
#[no_mangle]
pub extern "system" fn Java_com_vibemote_bridge_RustCore_nativeSppPcmLevel<'local>(
    _env: JNIEnv<'local>,
    _this: JObject<'local>,
) -> jfloat {
    catch_unwind(AssertUnwindSafe(|| with_spp_pcm(|s| s.level()))).unwrap_or(0.0f32)
}

// ============================================================ 鼠标 / 文本 / 通用按键

#[no_mangle]
pub extern "system" fn Java_com_vibemote_bridge_RustCore_nativeMouseMove(
    _env: JNIEnv,
    _this: JObject,
    dx: jint,
    dy: jint,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        with_client(|c| c.mouse_move(dx, dy));
    }));
}

#[no_mangle]
pub extern "system" fn Java_com_vibemote_bridge_RustCore_nativeMouseButton(
    mut env: JNIEnv,
    _this: JObject,
    button: JString,
    down: jboolean,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let button = jstring_to_string(&mut env, &button).unwrap_or_default();
        with_client(|c| c.mouse_button(&button, down != 0));
    }));
}

#[no_mangle]
pub extern "system" fn Java_com_vibemote_bridge_RustCore_nativeMouseClick(
    mut env: JNIEnv,
    _this: JObject,
    button: JString,
    double_click: jboolean,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let button = jstring_to_string(&mut env, &button).unwrap_or_default();
        with_client(|c| c.mouse_click(&button, double_click != 0));
    }));
}

#[no_mangle]
pub extern "system" fn Java_com_vibemote_bridge_RustCore_nativeTypeText(
    mut env: JNIEnv,
    _this: JObject,
    text: JString,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let text = jstring_to_string(&mut env, &text).unwrap_or_default();
        with_client(|c| c.type_text(&text));
    }));
}

#[no_mangle]
pub extern "system" fn Java_com_vibemote_bridge_RustCore_nativeSendKey(
    mut env: JNIEnv,
    _this: JObject,
    spec: JString,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let spec = jstring_to_string(&mut env, &spec).unwrap_or_default();
        with_client(|c| c.send_key(&spec));
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spp_pcm_feed_slices_640b_frames_and_accumulates_tail() {
        let mut pcm = SppPcm::new();
        let input = vec![0x11u8; 1500];
        // 640B 成 1 帧，剩 860B 再成 1 帧，余 220B 留在分帧器
        let out = pcm.feed(&input);
        assert_eq!(out.len(), 1280);
        assert!(out.iter().all(|&b| b == 0x11));
        // 无残留时 flush 返回空
        let tail = pcm.flush();
        assert_eq!(tail.len(), 640);
        assert_eq!(&tail[..220], &vec![0x11u8; 220][..]);
        assert!(tail[220..].iter().all(|&b| b == 0));
        assert!(pcm.flush().is_empty());
    }

    #[test]
    fn spp_pcm_feed_returns_empty_when_less_than_one_frame() {
        let mut pcm = SppPcm::new();
        assert!(pcm.feed(&[1u8; 100]).is_empty());
        assert!(pcm.feed(&[]).is_empty());
        assert_eq!(pcm.flush().len(), 640);
        assert!(pcm.flush().is_empty());
    }

    #[test]
    fn spp_pcm_level_tracks_signal_and_resets() {
        let mut pcm = SppPcm::new();
        assert_eq!(pcm.level(), 0.0);
        // 440Hz 正弦波、幅度 0.5，喂 10 帧
        let mut sine = Vec::with_capacity(640 * 10 * 2);
        for i in 0..(320 * 10) {
            let t = i as f32 / 16_000.0f32;
            let v = ((2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.5 * 32767.0) as i16;
            sine.extend_from_slice(&v.to_le_bytes());
        }
        let out = pcm.feed(&sine);
        assert_eq!(out.len(), 640 * 10);
        let lv = pcm.level();
        assert!(lv > 0.1 && lv <= 1.0, "level={lv}");
        pcm.reset();
        assert_eq!(pcm.level(), 0.0);
        assert!(pcm.flush().is_empty());
    }

    #[test]
    fn default_clients_without_init_do_not_panic() {
        assert!(with_client(|_| ()).is_none());
    }
}
