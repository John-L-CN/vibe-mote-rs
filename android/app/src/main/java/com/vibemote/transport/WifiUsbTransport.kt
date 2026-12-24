package com.vibemote.transport

import com.vibemote.audio.MicStreamer
import com.vibemote.bridge.RustCore

/**
 * 模式 A（主力满血 · Android 5.0+）：局域网 WiFi `ws://<pc-ip>:18788`，
 * 或 USB 有线兜底 `adb reverse tcp:18788 tcp:18788` → `ws://127.0.0.1:18788`。
 * 网络协议、重连、心跳、PCM 分帧全部在 Rust `.so` 中完成。
 */
class WifiUsbTransport(
    initialMode: String,
    private val onLevel: (Float) -> Unit,
    private val onMicError: (String) -> Unit = {}
) : RemoteTransport {
    @Volatile
    var currentMode: String = initialMode
        private set

    override val modeLabel: String
        get() = currentMode

    private val mic = MicStreamer(onLevel, onMicError)
    @Volatile
    private var lastArgs: ConnectionPrefs.Args? = null

    fun connect(host: String, port: Int, pin: String, token: String, deviceName: String, isUsb: Boolean) {
        currentMode = if (isUsb) "USB" else "WiFi"
        lastArgs = ConnectionPrefs.Args(host, port, pin, isUsb, if (isUsb) "usb" else "wifi")
        RustCore.nativeConnect(host, port, pin, token, deviceName)
    }

    override fun onNetworkAvailable() {
        val a = lastArgs ?: return
        // 网络恢复：立即重连（Rust 会优先复用会话内 Token）
        RustCore.nativeConnect(
            a.host, a.port, a.pin, "", android.os.Build.MODEL ?: "Android"
        )
    }

    override fun startVoice() {
        RustCore.nativeVoiceStart()
        mic.start()
    }

    override fun endVoice() {
        mic.stop()
        RustCore.nativeVoiceEnd()
    }

    override fun cancelVoice() {
        mic.stop()
        RustCore.nativeVoiceCancel()
    }

    override fun triggerAction(
        presetId: String,
        actionId: String,
        stepsJson: String
    ) {
        RustCore.nativeTriggerAction(presetId, actionId)
    }

    override fun sendScroll(delta: Int) {
        RustCore.nativeSendScroll(delta)
    }

    override fun sendMouseMove(dx: Int, dy: Int) {
        RustCore.nativeMouseMove(dx, dy)
    }

    override fun sendMouseButton(button: String, down: Boolean) {
        RustCore.nativeMouseButton(button, down)
    }

    override fun sendMouseClick(button: String, doubleClick: Boolean) {
        RustCore.nativeMouseClick(button, doubleClick)
    }

    override fun sendTypeText(text: String) {
        if (text.isNotEmpty()) RustCore.nativeTypeText(text)
    }

    override fun sendKey(spec: String) {
        if (spec.isNotBlank()) RustCore.nativeSendKey(spec)
    }

    override fun selectPreset(presetId: String, locked: Boolean) {
        RustCore.nativeSelectPreset(presetId, locked)
    }

    override fun setAutoFollow(enabled: Boolean) {
        RustCore.nativeSetAutoFollow(enabled)
    }

    override fun updateAction(presetId: String, actionJson: String) {
        try {
            RustCore.nativeUpdateAction(presetId, actionJson)
        } catch (_: Throwable) {
        }
    }

    override fun disconnect() {
        mic.stop()
        RustCore.nativeDisconnect()
    }
}
