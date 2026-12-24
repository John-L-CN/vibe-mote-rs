package com.vibemote.transport

import android.content.Context

/**
 * 上次连接参数、最近连接模式与持久 Token：
 * - 模式只记 `wifi_usb`（WiFi / USB 共用）或 `bt_spp`（蓝牙 SPP 连入同一 PC 服务端）；
 * - 额外持久化上次蓝牙连接的电脑名称与 MAC 地址，供断线 / 重启后自动重连；
 * - Token 由 PC 服务端在 `Welcome` 中签发，WiFi / USB / 蓝牙 SPP 通用，下次免配对码。
 */
object ConnectionPrefs {
    private const val PREFS = "vibemote_connection"

    const val MODE_WIFI_USB = "wifi_usb"
    const val MODE_BT_SPP = "bt_spp"

    data class Args(
        val host: String,
        val port: Int,
        val pin: String,
        val isUsb: Boolean,
        val mode: String,
        val btName: String = "",
        val btAddress: String = ""
    )

    /** 保存 WiFi / USB 上次连接参数并记住模式为 `wifi_usb`。 */
    fun saveWifiUsb(context: Context, host: String, port: Int, pin: String, isUsb: Boolean) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
            .putString("host", host)
            .putInt("port", port)
            .putString("pin", pin)
            .putBoolean("is_usb", isUsb)
            .putString("mode", MODE_WIFI_USB)
            .apply()
    }

    /** 保存蓝牙 SPP 上次连接的电脑名称 / MAC 地址 / 配对码并记住模式为 `bt_spp`。 */
    fun saveBtSpp(context: Context, btName: String, btAddress: String, pin: String) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
            .putString("bt_name", btName)
            .putString("bt_address", btAddress)
            .putString("pin", pin)
            .putString("mode", MODE_BT_SPP)
            .apply()
    }

    fun markDisconnected(context: Context) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
            .putString("mode", "").apply()
    }

    fun load(context: Context): Args? {
        val sp = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val rawMode = sp.getString("mode", "") ?: ""
        if (rawMode.isEmpty()) return null
        // 兼容旧版 "wifi" / "usb" 记录；旧版其它模式记录无 SPP 地址，不再自动重连
        val mode = when (rawMode) {
            MODE_WIFI_USB, MODE_BT_SPP -> rawMode
            "wifi", "usb" -> MODE_WIFI_USB
            else -> return null
        }
        val isUsb = sp.getBoolean("is_usb", rawMode == "usb")
        val host = sp.getString("host", "") ?: ""
        val port = sp.getInt("port", 18788)
        val pin = sp.getString("pin", "") ?: ""
        val btName = sp.getString("bt_name", "") ?: ""
        val btAddress = sp.getString("bt_address", "") ?: ""
        if (mode == MODE_WIFI_USB && host.isBlank()) return null
        if (mode == MODE_BT_SPP && btAddress.isBlank()) return null
        return Args(
            host = host,
            port = port,
            pin = pin,
            isUsb = isUsb,
            mode = mode,
            btName = btName,
            btAddress = btAddress
        )
    }

    fun saveToken(context: Context, token: String) {
        if (token.isBlank()) return
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
            .putString("token", token).apply()
    }

    fun token(context: Context): String =
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .getString("token", "") ?: ""

    // ---- v0.4.0 触控板 / 滚轮 / Agent 提醒偏好 ----

    fun naturalScroll(context: Context): Boolean =
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .getBoolean("natural_scroll", true)

    fun setNaturalScroll(context: Context, value: Boolean) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
            .putBoolean("natural_scroll", value).apply()
    }

    fun scrollSensitivity(context: Context): Float =
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .getFloat("scroll_sensitivity", 1.0f).coerceIn(0.5f, 2.5f)

    fun setScrollSensitivity(context: Context, value: Float) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
            .putFloat("scroll_sensitivity", value.coerceIn(0.5f, 2.5f)).apply()
    }

    fun cursorSpeed(context: Context): Float =
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .getFloat("cursor_speed", 1.2f).coerceIn(0.5f, 3.0f)

    fun setCursorSpeed(context: Context, value: Float) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
            .putFloat("cursor_speed", value.coerceIn(0.5f, 3.0f)).apply()
    }

    fun showSideScrollStrip(context: Context): Boolean =
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .getBoolean("show_side_scroll_strip", true)

    fun setShowSideScrollStrip(context: Context, value: Boolean) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
            .putBoolean("show_side_scroll_strip", value).apply()
    }

    fun agentAttentionWake(context: Context): Boolean =
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .getBoolean("agent_attention_wake", true)

    fun setAgentAttentionWake(context: Context, value: Boolean) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
            .putBoolean("agent_attention_wake", value).apply()
    }
}
