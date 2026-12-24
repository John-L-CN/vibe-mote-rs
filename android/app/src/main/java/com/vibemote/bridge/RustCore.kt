package com.vibemote.bridge

import android.os.Handler
import android.os.Looper

/** Rust 网络线程回调到 Kotlin 主线程的接口。 */
interface RustCallback {
    fun onConnectionChanged(state: String, host: String, rttMs: Int)
    fun onServerMessage(json: String)
}

/**
 * `libvibemote_android.so` 的 JNI 门面：
 * - 回调统一切回主线程；
 * - 具体 native 方法见 `crates/vibemote-android/src/jni_bridge.rs`（全方法 catch_unwind + 零 unwrap）。
 */
object RustCore {
    init {
        System.loadLibrary("vibemote_android")
    }

    private val mainHandler = Handler(Looper.getMainLooper())

    @Volatile
    private var uiCallback: RustCallback? = null

    private val nativeCallback = object : RustCallback {
        override fun onConnectionChanged(state: String, host: String, rttMs: Int) {
            mainHandler.post { uiCallback?.onConnectionChanged(state, host, rttMs) }
        }

        override fun onServerMessage(json: String) {
            mainHandler.post { uiCallback?.onServerMessage(json) }
        }
    }

    /** 绑定 UI 回调并启动 Rust 网络线程。 */
    fun init(callback: RustCallback) {
        uiCallback = callback
        nativeInit(nativeCallback)
    }

    fun shutdown() {
        uiCallback = null
        nativeShutdown()
    }

    /** 双端共享的蓝牙 SPP 服务 UUID（唯一真相源在 vibemote-core::framing）。 */
    fun getBtSppUuid(): String = try {
        nativeGetBtSppUuid() ?: ""
    } catch (_: Throwable) {
        ""
    }

    /** 重置蓝牙 SPP 语音 PCM16 分帧器。 */
    fun sppPcmReset() {
        try { nativeSppPcmReset() } catch (_: Throwable) {}
    }

    /** 喂入原始 PCM16 LE，返回 0..N 个 640B 完整帧的顺序拼接（可能为空数组）。 */
    fun sppPcmFeed(pcm: ByteArray): ByteArray = try {
        nativeSppPcmFeed(pcm) ?: ByteArray(0)
    } catch (_: Throwable) {
        ByteArray(0)
    }

    /** 收尾补齐不足 640B 的尾巴帧（可能为空数组）。 */
    fun sppPcmFlush(): ByteArray = try {
        nativeSppPcmFlush() ?: ByteArray(0)
    } catch (_: Throwable) {
        ByteArray(0)
    }

    /** 最新 RMS 电平（0.0..=1.0），供声波动画使用。 */
    fun sppPcmLevel(): Float = try {
        nativeSppPcmLevel()
    } catch (_: Throwable) {
        0f
    }

    external fun nativeInit(callback: RustCallback)
    external fun nativeShutdown()
    external fun nativeDiscoverHosts(timeoutMs: Int): String
    external fun nativeConnect(host: String, port: Int, pin: String, token: String, deviceName: String)
    external fun nativeDisconnect()
    external fun nativeVoiceStart()
    external fun nativeFeedPcm16(pcm: ByteArray): Float
    external fun nativeVoiceEnd()
    external fun nativeVoiceCancel()
    external fun nativeTriggerAction(presetId: String, actionId: String)
    external fun nativeSendScroll(delta: Int)
    external fun nativeSelectPreset(presetId: String, locked: Boolean)
    external fun nativeSetAutoFollow(enabled: Boolean)
    external fun nativeUpdateAction(presetId: String, actionJson: String)
    external fun nativeGetBuiltinPresetsJson(): String
    external fun nativeMouseMove(dx: Int, dy: Int)
    external fun nativeMouseButton(button: String, down: Boolean)
    external fun nativeMouseClick(button: String, doubleClick: Boolean)
    external fun nativeTypeText(text: String)
    external fun nativeSendKey(spec: String)
    external fun nativeGetBtSppUuid(): String?
    external fun nativeSppPcmReset()
    external fun nativeSppPcmFeed(pcm: ByteArray): ByteArray?
    external fun nativeSppPcmFlush(): ByteArray?
    external fun nativeSppPcmLevel(): Float
}
