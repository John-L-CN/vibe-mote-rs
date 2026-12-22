package com.vibemote.ui

import android.app.Activity
import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Typeface
import android.os.Handler
import android.os.Looper
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.widget.FrameLayout
import java.util.Calendar
import java.util.Locale

/**
 * 旧手机桌面控制台专项：OLED 防烧屏暗屏。
 * - 「保持屏幕常亮」开启时加 FLAG_KEEP_SCREEN_ON；
 * - 60 秒无操作 → 窗口亮度压到 0.03f，淡入极简微光时钟层（每分钟缓慢位移数像素防烧屏）；
 * - 轻触屏幕或按任意物理键（含音量键）毫秒级瞬醒并直接响应 PTT。
 */
class IdleDimmer(
    private val activity: Activity,
    root: ViewGroup,
    private val palette: Palette
) {
    private val handler = Handler(Looper.getMainLooper())
    private val overlay = IdleClockView(activity)
    private var keepAwake = true
    private var dimEnabled = true
    private var dimmed = false
    private var paused = false
    private var lastBrightness = WindowManager.LayoutParams.BRIGHTNESS_OVERRIDE_NONE

    private val dimRunnable = Runnable { enterDim() }

    val isDimmed: Boolean
        get() = dimmed

    init {
        overlay.visibility = View.GONE
        overlay.isClickable = true
        overlay.setOnClickListener { wake() }
        val lp = FrameLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT,
            ViewGroup.LayoutParams.MATCH_PARENT
        )
        lp.gravity = Gravity.CENTER
        root.addView(overlay, lp)
    }

    fun setEnabled(keepAwake: Boolean, dimEnabled: Boolean) {
        this.keepAwake = keepAwake
        this.dimEnabled = dimEnabled
        val win = activity.window
        if (keepAwake) {
            win.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        } else {
            win.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        }
        if (!dimEnabled && dimmed) wake() else reschedule()
    }

    /**
     * 任意弹出 Sheet / 对话框打开期间暂停暗屏计时（它们位于独立 Window，
     * Activity 收不到触摸事件，若不暂停会在用户配对输入时把界面压暗）。
     */
    fun setPaused(paused: Boolean) {
        this.paused = paused
        if (paused) {
            handler.removeCallbacks(dimRunnable)
            if (dimmed) wake()
        } else {
            reschedule()
        }
    }

    fun setStatus(text: String) {
        overlay.status = text
        if (dimmed) overlay.invalidate()
    }

    /** 任意用户交互：暗屏态瞬醒，否则重新计时 60 秒。 */
    fun onUserInteraction() {
        if (dimmed) wake() else if (!paused) reschedule()
    }

    fun wake() {
        handler.removeCallbacks(dimRunnable)
        if (dimmed) {
            dimmed = false
            val attrs = activity.window.attributes
            attrs.screenBrightness = lastBrightness
            activity.window.attributes = attrs
            overlay.animate().cancel()
            overlay.visibility = View.GONE
            overlay.stopClock()
        }
        reschedule()
    }

    /** Agent 等待确认时短暂微亮：唤醒后仅在指定时长内保持亮屏，随后重新进入暗屏计时。 */
    fun wakeFor(durationMs: Long) {
        wake()
        handler.removeCallbacks(dimRunnable)
        if (!paused && dimEnabled) {
            handler.postDelayed(dimRunnable, durationMs)
        }
    }

    fun release() {
        handler.removeCallbacksAndMessages(null)
        overlay.stopClock()
    }

    private fun reschedule() {
        handler.removeCallbacks(dimRunnable)
        if (!paused && dimEnabled) {
            handler.postDelayed(dimRunnable, DIM_TIMEOUT_MS)
        }
    }

    private fun enterDim() {
        if (paused || !dimEnabled || dimmed) return
        dimmed = true
        val attrs = activity.window.attributes
        lastBrightness = attrs.screenBrightness
        attrs.screenBrightness = 0.03f
        activity.window.attributes = attrs
        overlay.startClock()
        overlay.alpha = 0f
        overlay.visibility = View.VISIBLE
        overlay.animate().alpha(1f).setDuration(320).start()
    }

    companion object {
        private const val DIM_TIMEOUT_MS = 60_000L
    }
}

/** 极简微光时钟层：纯黑底 + 微光时钟 + 连接状态，每分钟缓慢位移 3dp 像素防烧屏。 */
private class IdleClockView(context: Context) : View(context) {
    var status: String = ""

    private val timePaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = 0x99FFFFFF.toInt()
        textAlign = Paint.Align.CENTER
        typeface = Typeface.create("sans-serif-light", Typeface.NORMAL)
    }
    private val statusPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = 0x55FFFFFF.toInt()
        textAlign = Paint.Align.CENTER
        typeface = Typeface.create("sans-serif", Typeface.NORMAL)
    }
    private val minuteTicker = object : Runnable {
        override fun run() {
            invalidate()
            postDelayed(this, 15_000L)
        }
    }

    fun startClock() {
        removeCallbacks(minuteTicker)
        post(minuteTicker)
    }

    fun stopClock() {
        removeCallbacks(minuteTicker)
    }

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        canvas.drawColor(Color.BLACK)
        val cal = Calendar.getInstance()
        val hh = String.format(Locale.US, "%02d", cal.get(Calendar.HOUR_OF_DAY))
        val mm = String.format(Locale.US, "%02d", cal.get(Calendar.MINUTE))
        // 每分钟（按分钟计数）缓慢位移数像素，避免 OLED 像素长时间常亮
        val minuteIndex = cal.get(Calendar.HOUR_OF_DAY) * 60 + cal.get(Calendar.MINUTE)
        val dx = ((minuteIndex % 7) - 3) * context.dp(3f)
        val dy = (((minuteIndex / 7) % 5) - 2) * context.dp(3f)
        val cx = width / 2f + dx
        val cy = height / 2f + dy

        timePaint.textSize = context.sp(56f)
        canvas.drawText("$hh:$mm", cx, cy, timePaint)
        statusPaint.textSize = context.sp(12f)
        val line = status.ifBlank { "VibeMote · 轻触屏幕或按音量键唤醒" }
        canvas.drawText(line, cx, cy + context.dp(36f), statusPaint)
    }
}
