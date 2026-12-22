package com.vibemote.transport

import android.content.Context

/** 上次连接参数与持久 Token（用于免配对码重连与系统网络恢复后的即时重连）。 */
object ConnectionPrefs {
    private const val PREFS = "vibemote_connection"

    data class Args(
        val host: String,
        val port: Int,
        val pin: String,
        val isUsb: Boolean,
        val mode: String
    )

    fun save(context: Context, host: String, port: Int, pin: String, isUsb: Boolean, mode: String) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
            .putString("host", host)
            .putInt("port", port)
            .putString("pin", pin)
            .putBoolean("is_usb", isUsb)
            .putString("mode", mode)
            .apply()
    }

    fun markBtMode(context: Context) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
            .putString("mode", "bt").apply()
    }

    fun markDisconnected(context: Context) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
            .putString("mode", "").apply()
    }

    fun load(context: Context): Args? {
        val sp = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val host = sp.getString("host", null) ?: return null
        val mode = sp.getString("mode", "") ?: ""
        if (mode.isEmpty()) return null
        return Args(
            host = host,
            port = sp.getInt("port", 18788),
            pin = sp.getString("pin", "") ?: "",
            isUsb = sp.getBoolean("is_usb", false),
            mode = mode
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
