package com.vibemote.ui

import android.content.Context
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.RectF
import android.graphics.Typeface
import android.util.AttributeSet
import android.view.HapticFeedbackConstants
import android.view.MotionEvent
import android.view.View
import kotlin.math.abs
import kotlin.math.sin

/**
 * 底部悬浮语音主场（自定义轻量 Canvas 绘制）：
 * - 60fps 对称声波柱（由 Rust 返回的 RMS 电平驱动）；
 * - 三种语音交互：按住说话（大容差防漂移 + 上滑取消 + 左滑锁定免提）/ 轻点开始结束 / 音量键 PTT；
 * - 状态色：待命 Apple Blue、聆听 #30D158、润色 #FF9F0A。
 */
class VoiceDeckView @JvmOverloads constructor(
    context: Context,
    attrs: AttributeSet? = null
) : View(context, attrs) {

    enum class State { Idle, Listening, Polishing }

    interface Listener {
        fun onHoldStart()
        fun onHoldEnd(cancelled: Boolean)
        fun onTap()
    }

    var listener: Listener? = null

    var state: State = State.Idle
        set(value) {
            if (field != value) {
                field = value
                ensureTicker()
                invalidate()
            }
        }

    /** hold | tap | volume */
    var mode: String = "hold"
        set(value) {
            if (field != value) {
                field = value
                invalidate()
            }
        }

    private val palette = Palette.from(context)
    private var level = 0f
    private var smoothed = 0f
    private var phase = 0f
    private var locked = false
    private var pressing = false
    private var cancelArmed = false
    private var lockedThisPress = false
    private var downX = 0f
    private var downY = 0f

    private val bgPaint = Paint(Paint.ANTI_ALIAS_FLAG)
    private val strokePaint = Paint(Paint.ANTI_ALIAS_FLAG)
    private val wavePaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        strokeCap = Paint.Cap.ROUND
        style = Paint.Style.STROKE
    }
    private val glyphPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = 0xFFFFFFFF.toInt()
        style = Paint.Style.FILL
    }
    private val micRect = RectF()
    private val holderRect = RectF()
    private val holderPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = 0xFFFFFFFF.toInt()
        style = Paint.Style.STROKE
        strokeWidth = context.dp(1.5f)
        strokeCap = Paint.Cap.ROUND
    }
    private val labelPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        textAlign = Paint.Align.CENTER
        typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
    }
    private val subPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        textAlign = Paint.Align.CENTER
    }

    private val ticker = object : Runnable {
        override fun run() {
            phase += 0.17f
            smoothed += (level - smoothed) * 0.35f
            if (smoothed < 0.002f) smoothed = 0f
            invalidate()
            if (shouldAnimate()) postDelayed(this, 16)
        }
    }

    init {
        isClickable = true
        contentDescription = "语音输入"
    }

    fun setLevel(v: Float) {
        level = v.coerceIn(0f, 1f)
        ensureTicker()
        invalidate()
    }

    /** 结束免提锁定 / 触摸状态（会话结束或取消时调用）。 */
    fun clearLock() {
        locked = false
        lockedThisPress = false
        pressing = false
        cancelArmed = false
        invalidate()
    }

    private fun shouldAnimate(): Boolean = state == State.Listening || smoothed > 0.002f

    private fun ensureTicker() {
        removeCallbacks(ticker)
        if (shouldAnimate()) postDelayed(ticker, 16)
    }

    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        ensureTicker()
    }

    override fun onDetachedFromWindow() {
        super.onDetachedFromWindow()
        removeCallbacks(ticker)
    }

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        val w = width.toFloat()
        val h = height.toFloat()
        if (w <= 0f || h <= 0f) return
        val r = h / 2f
        val accent = when {
            locked -> palette.listening
            state == State.Listening -> palette.listening
            state == State.Polishing -> palette.polishing
            else -> palette.accent
        }

        bgPaint.color = palette.surfaceElevated
        canvas.drawRoundRect(0f, 0f, w, h, r, r, bgPaint)
        strokePaint.color = accent
        strokePaint.style = Paint.Style.STROKE
        strokePaint.strokeWidth = context.dp(1.4f)
        val inset = context.dp(0.7f)
        canvas.drawRoundRect(inset, inset, w - inset, h - inset, r, r, strokePaint)

        // 左侧状态圆 + 麦克风极简图形
        val cx = context.dp(32f)
        val cy = h / 2f
        val cr = context.dp(15f)
        bgPaint.color = accent
        canvas.drawCircle(cx, cy, cr, bgPaint)
        val mw = context.dp(6.5f)
        val mh = context.dp(12f)
        micRect.set(
            cx - mw / 2f,
            cy - mh / 2f - context.dp(1f),
            cx + mw / 2f,
            cy + mh / 2f - context.dp(1f)
        )
        canvas.drawRoundRect(micRect, mw / 2f, mw / 2f, glyphPaint)
        holderRect.set(
            cx - context.dp(5f),
            cy - context.dp(4f),
            cx + context.dp(5f),
            cy + context.dp(4.5f)
        )
        canvas.drawArc(holderRect, 0f, 180f, false, holderPaint)
        canvas.drawLine(cx, cy + context.dp(4.5f), cx, cy + context.dp(8f), holderPaint)

        // 中段 19 根对称声波柱
        val waveLeft = cx + cr + context.dp(12f)
        val waveRight = w - context.dp(116f)
        if (waveRight > waveLeft + context.dp(20f)) {
            wavePaint.color = accent
            wavePaint.strokeWidth = context.dp(2.6f)
            val bars = 17
            val maxAmp = h * 0.26f
            val active = state == State.Listening || smoothed > 0.002f
            for (i in 0 until bars) {
                val t = i / (bars - 1f)
                val envelope = (1f - abs(t - 0.5f) * 1.5f).coerceAtLeast(0.22f)
                val wobble = sin(phase + i * 0.68f) * 0.5f + 0.5f
                val base = context.dp(2.2f)
                val amp = if (active) {
                    base + maxAmp * smoothed * (0.25f + 0.75f * wobble) * envelope
                } else {
                    base
                }
                val x = waveLeft + (waveRight - waveLeft) * t
                canvas.drawLine(x, h / 2f - amp, x, h / 2f + amp, wavePaint)
            }
        }

        // 右侧主标签 + 副提示
        val tx = w - context.dp(58f)
        val label = when {
            state == State.Listening && cancelArmed -> "松手取消"
            state == State.Listening && locked -> "免提中·点按结束"
            state == State.Listening -> "正在聆听"
            state == State.Polishing -> "润色中…"
            mode == "volume" -> "音量键说话"
            mode == "tap" -> "轻点开始"
            else -> "按住说话"
        }
        labelPaint.color = if (state == State.Idle) palette.textPrimary else accent
        labelPaint.textSize = context.sp(11.5f)
        canvas.drawText(label, tx, h / 2f - context.dp(1f), labelPaint)

        subPaint.color = palette.textTertiary
        subPaint.textSize = context.sp(9f)
        val sub = when {
            state == State.Listening && locked -> "再点一下停止"
            state == State.Listening -> "上滑取消·左滑免提"
            state == State.Polishing -> "二次纠错 / 智能整理"
            mode == "volume" -> "按住音量- 说话"
            mode == "tap" -> "再点一下结束"
            else -> "松开发送"
        }
        canvas.drawText(sub, tx, h / 2f + context.dp(14f), subPaint)
    }

    override fun onTouchEvent(event: MotionEvent): Boolean {
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                downX = event.x
                downY = event.y
                pressing = true
                cancelArmed = false
                lockedThisPress = false
                if (mode == "hold" && !locked) {
                    listener?.onHoldStart()
                    performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY)
                } else if (locked) {
                    performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY)
                }
                invalidate()
                return true
            }
            MotionEvent.ACTION_MOVE -> {
                if (!pressing) return true
                if (mode == "hold" && !locked) {
                    val dx = event.x - downX
                    val dy = event.y - downY
                    val nowCancel = dy < -context.dp(52f)
                    if (nowCancel != cancelArmed) {
                        cancelArmed = nowCancel
                        if (cancelArmed) performHapticFeedback(HapticFeedbackConstants.LONG_PRESS)
                        invalidate()
                    }
                    // 左滑锁定免提（左手持机拇指左滑）
                    if (dx < -context.dp(70f) && !cancelArmed && !locked) {
                        locked = true
                        lockedThisPress = true
                        performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)
                        invalidate()
                    }
                }
                return true
            }
            MotionEvent.ACTION_UP -> {
                if (!pressing) return true
                pressing = false
                val finishedLocked = locked
                val lockedOnThisPress = lockedThisPress
                lockedThisPress = false
                when {
                    finishedLocked && lockedOnThisPress -> {
                        // 刚刚左滑进入免提：松手继续聆听
                        performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY)
                    }
                    finishedLocked -> {
                        // 免提中再次轻点 → 停止
                        locked = false
                        listener?.onTap()
                        performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY)
                    }
                    mode == "hold" -> {
                        val cancelled = cancelArmed
                        cancelArmed = false
                        listener?.onHoldEnd(cancelled)
                    }
                    else -> {
                        listener?.onTap()
                        performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY)
                    }
                }
                invalidate()
                return true
            }
            MotionEvent.ACTION_CANCEL -> {
                if (pressing) {
                    pressing = false
                    if (mode == "hold" && !locked) listener?.onHoldEnd(true)
                    cancelArmed = false
                    lockedThisPress = false
                }
                invalidate()
                return true
            }
        }
        return super.onTouchEvent(event)
    }
}
