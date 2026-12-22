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
}
