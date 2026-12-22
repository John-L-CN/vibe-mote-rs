package com.vibemote.transport

/** 手机端传输抽象：WiFi/USB 上位机（委托 Rust .so）与 Android 9+ 蓝牙 HID 免上位机。 */
interface RemoteTransport {
    val modeLabel: String

    fun startVoice()
    fun endVoice()
    fun cancelVoice()

    /**
     * @param presetId 当前模板 id（WiFi 模式发给 PC 定位动作；蓝牙模式仅本地使用）
     * @param stepsJson 动作的跨平台宏步骤 JSON（蓝牙 HID 编码用）
     * @param hidFallback 蓝牙模式下中文文本宏的降级按键
     */
    fun triggerAction(presetId: String, actionId: String, stepsJson: String, hidFallback: String?)
    fun sendScroll(delta: Int)
    fun sendMouseMove(dx: Int, dy: Int)
    fun sendMouseButton(button: String, down: Boolean)
    fun sendMouseClick(button: String, doubleClick: Boolean)
    fun sendTypeText(text: String)
    /** 直接发送一个按键宏（如 ENTER / CTRL+A），不依赖模板动作。 */
    fun sendKey(spec: String) {}
    fun selectPreset(presetId: String, locked: Boolean)
    fun setAutoFollow(enabled: Boolean)
    fun disconnect()
    fun onNetworkAvailable() {}
}
