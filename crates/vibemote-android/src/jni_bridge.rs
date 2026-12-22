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

use vibemote_core::hid::{
    encode_macro_steps, encode_mouse_button, encode_mouse_click, encode_mouse_move,
    encode_scroll, HID_REPORT_DESCRIPTOR,
};
use vibemote_core::presets::{builtin_presets, ActionButton, MacroStep};
use vibemote_core::protocol::ClientMsg;

use crate::discovery::discover_hosts;
use crate::net::{NetCallback, NetClient};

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

#[no_mangle]
pub extern "system" fn Java_com_vibemote_bridge_RustCore_nativeGetHidDescriptor<'local>(
    env: JNIEnv<'local>,
    _this: JObject<'local>,
) -> jbyteArray {
    catch_unwind(AssertUnwindSafe(|| {
        env.byte_array_from_slice(HID_REPORT_DESCRIPTOR)
            .map(|a| a.into_raw())
            .unwrap_or_else(|_| JObject::null().into_raw())
    }))
    .unwrap_or_else(|_| JObject::null().into_raw())
}

/// 把宏步骤 JSON 编码为蓝牙 HID 报告帧：
/// 成功 `{"ok":true,"frames":[{"report_id":1,"data":[...],"delay_ms":12}, ...]}`；
/// 失败 `{"ok":false,"error":"..."}`（例如中文文本无 hid_fallback）。
#[no_mangle]
pub extern "system" fn Java_com_vibemote_bridge_RustCore_nativeEncodeHidMacro<'local>(
    env: JNIEnv<'local>,
    _this: JObject<'local>,
    steps_json: JString<'local>,
    hid_fallback: JString<'local>,
) -> jstring {
    let mut env = env;
    catch_unwind(AssertUnwindSafe(|| {
        let steps_json = jstring_to_string(&mut env, &steps_json).unwrap_or_default();
        let hid_fallback = jstring_to_string(&mut env, &hid_fallback).unwrap_or_default();
        let payload = match serde_json::from_str::<Vec<MacroStep>>(&steps_json) {
            Err(e) => serde_json::json!({
                "ok": false,
                "error": format!("宏步骤 JSON 解析失败：{e}")
            }),
            Ok(steps) => {
                let fb = hid_fallback.trim();
                let fb = if fb.is_empty() { None } else { Some(fb) };
                match encode_macro_steps(&steps, fb) {
                    Ok(frames) => serde_json::json!({ "ok": true, "frames": frames }),
                    Err(e) => serde_json::json!({ "ok": false, "error": e }),
                }
            }
        };
        let text = payload.to_string();
        env.new_string(text)
            .map(|s| s.into_raw())
            .unwrap_or_else(|_| JObject::null().into_raw())
    }))
    .unwrap_or_else(|_| JObject::null().into_raw())
}

/// 返回鼠标滚轮 Report ID 2 的 4 字节报告数据 `[buttons, dx, dy, wheel]`。
#[no_mangle]
pub extern "system" fn Java_com_vibemote_bridge_RustCore_nativeEncodeHidScroll<'local>(
    env: JNIEnv<'local>,
    _this: JObject<'local>,
    delta: jint,
) -> jbyteArray {
    catch_unwind(AssertUnwindSafe(|| {
        let frame = encode_scroll(delta);
        env.byte_array_from_slice(&frame.data)
            .map(|a| a.into_raw())
            .unwrap_or_else(|_| JObject::null().into_raw())
    }))
    .unwrap_or_else(|_| JObject::null().into_raw())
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

/// 4 字节 Report ID 2：`[buttons, dx, dy, 0]`。
#[no_mangle]
pub extern "system" fn Java_com_vibemote_bridge_RustCore_nativeEncodeHidMouseMove(
    env: JNIEnv,
    _this: JObject,
    dx: jint,
    dy: jint,
    buttons: jint,
) -> jbyteArray {
    catch_unwind(AssertUnwindSafe(|| {
        let frame = encode_mouse_move(dx, dy, buttons.clamp(0, 7) as u8);
        env.byte_array_from_slice(&frame.data)
            .map(|a| a.into_raw())
            .unwrap_or_else(|_| JObject::null().into_raw())
    }))
    .unwrap_or_else(|_| JObject::null().into_raw())
}

#[no_mangle]
pub extern "system" fn Java_com_vibemote_bridge_RustCore_nativeEncodeHidMouseButton(
    mut env: JNIEnv,
    _this: JObject,
    button: JString,
    down: jboolean,
) -> jbyteArray {
    catch_unwind(AssertUnwindSafe(|| {
        let button = jstring_to_string(&mut env, &button).unwrap_or_default();
        match encode_mouse_button(&button, down != 0) {
            Some(frame) => env
                .byte_array_from_slice(&frame.data)
                .map(|a| a.into_raw())
                .unwrap_or_else(|_| JObject::null().into_raw()),
            None => JObject::null().into_raw(),
        }
    }))
    .unwrap_or_else(|_| JObject::null().into_raw())
}

/// 返回 JSON 帧序列：`{"ok":true,"frames":[...]}` / `{"ok":false,"error":"..."}`。
#[no_mangle]
pub extern "system" fn Java_com_vibemote_bridge_RustCore_nativeEncodeHidMouseClick(
    mut env: JNIEnv,
    _this: JObject,
    button: JString,
    double_click: jboolean,
) -> jstring {
    catch_unwind(AssertUnwindSafe(|| {
        let button = jstring_to_string(&mut env, &button).unwrap_or_default();
        let payload = match encode_mouse_click(&button, double_click != 0) {
            Some(frames) => serde_json::json!({ "ok": true, "frames": frames }),
            None => serde_json::json!({ "ok": false, "error": "invalid mouse button" }),
        };
        env.new_string(payload.to_string())
            .map(|s| s.into_raw())
            .unwrap_or_else(|_| JObject::null().into_raw())
    }))
    .unwrap_or_else(|_| JObject::null().into_raw())
}

// 让 ClientMsg 在本模块被引用（native 侧后续扩展宏消息时无需再导包）
#[allow(dead_code)]
fn _protocol_marker(msg: ClientMsg) -> String {
    msg.to_json()
}

#[cfg(test)]
mod tests {
    use super::*;
    use vibemote_core::hid::encode_macro_steps;

    #[test]
    fn macro_json_roundtrip_matches_hid_encoder() {
        let steps = vec![
            MacroStep::Text {
                value: "/clear".into(),
            },
            MacroStep::Key {
                spec: "ENTER".into(),
            },
        ];
        let steps_json = serde_json::to_string(&steps).unwrap();
        let parsed: Vec<MacroStep> = serde_json::from_str(&steps_json).unwrap();
        let frames = encode_macro_steps(&parsed, None).unwrap();
        assert_eq!(frames.len(), 14);
        // 中文无 fallback 报友好错误
        let chinese = serde_json::to_string(&vec![MacroStep::Text {
            value: "继续".into(),
        }])
        .unwrap();
        let parsed: Vec<MacroStep> = serde_json::from_str(&chinese).unwrap();
        assert!(encode_macro_steps(&parsed, None).is_err());
    }

    #[test]
    fn default_clients_without_init_do_not_panic() {
        assert!(with_client(|_| ()).is_none());
    }

    #[test]
    fn mouse_hid_encoding_matches_core_contract() {
        let mv = encode_mouse_move(300, -300, 1);
        assert_eq!(mv.data, vec![1, 127, (-127i8) as u8, 0]);
        assert_eq!(encode_mouse_button("middle", true).unwrap().data[0], 4);
        assert!(encode_mouse_button("bogus", true).is_none());
        let click = encode_mouse_click("left", true).unwrap();
        assert_eq!(click.len(), 4);
        let click_json = serde_json::json!({ "ok": true, "frames": click }).to_string();
        assert!(click_json.contains("\"ok\":true"));
    }
}
