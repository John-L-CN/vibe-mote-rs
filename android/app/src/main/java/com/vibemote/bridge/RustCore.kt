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
    external fun nativeGetHidDescriptor(): ByteArray
    external fun nativeEncodeHidMacro(stepsJson: String, hidFallback: String): String
    external fun nativeEncodeHidScroll(delta: Int): ByteArray
    external fun nativeMouseMove(dx: Int, dy: Int)
    external fun nativeMouseButton(button: String, down: Boolean)
    external fun nativeMouseClick(button: String, doubleClick: Boolean)
    external fun nativeTypeText(text: String)
    external fun nativeSendKey(spec: String)
    external fun nativeEncodeHidMouseMove(dx: Int, dy: Int, buttons: Int): ByteArray
    external fun nativeEncodeHidMouseButton(button: String, down: Boolean): ByteArray
    external fun nativeEncodeHidMouseClick(button: String, doubleClick: Boolean): String
}
