package com.vibemote.transport

/**
 * 手机端传输抽象：WiFi / USB（委托 Rust `.so` 同步 WS）与蓝牙 SPP（Android 5.0+ RFCOMM 串口），
 * 全部连入同一套 PC 服务端协议（鉴权、模板同步、语音与状态回显完全一致）。
 */
interface RemoteTransport {
    val modeLabel: String

    fun startVoice()
    fun endVoice()
    fun cancelVoice()

    /**
     * @param presetId 当前模板 id（发给 PC 定位动作）
     * @param actionId 动作 id
     * @param stepsJson 动作的跨平台宏步骤 JSON
     */
    fun triggerAction(presetId: String, actionId: String, stepsJson: String)
    fun sendScroll(delta: Int)
    fun sendMouseMove(dx: Int, dy: Int)
    fun sendMouseButton(button: String, down: Boolean)
    fun sendMouseClick(button: String, doubleClick: Boolean)
    fun sendTypeText(text: String)
    /** 直接发送一个按键宏（如 ENTER / CTRL+A），不依赖模板动作。 */
    fun sendKey(spec: String) {}
    fun selectPreset(presetId: String, locked: Boolean)
    fun setAutoFollow(enabled: Boolean)
    /** 长按动作卡编辑后通过 `ClientMsg::UpdateAction` 同步写回 PC `presets.json`。 */
    fun updateAction(presetId: String, actionJson: String) {}
    fun disconnect()
    fun onNetworkAvailable() {}
}
