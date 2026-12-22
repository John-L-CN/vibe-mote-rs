package com.vibemote.ui

import android.animation.ValueAnimator
import android.content.Context
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Path
import android.os.Handler
import android.os.Looper
import android.util.AttributeSet
import android.view.HapticFeedbackConstants
import android.view.MotionEvent
import android.view.View
import android.view.animation.OvershootInterpolator
import kotlin.math.abs

/**
 * 右侧独立两段式滚动条（28dp 宽）：
 * - 常规拖动：按手指位移 1:1 触发精准滚屏并按轻刻度震动；滑块高亮 Apple Blue；
 * - 推至顶部 / 底部两端区域（距边缘 < 22% 高度）按住：60~140ms 动态连续滚动；
 * - 松手平滑弹性回中。
 */
class ScrollStripView @JvmOverloads constructor(
    context: Context,
    attrs: AttributeSet? = null
) : View(context, attrs) {
    var onScroll: ((Int) -> Unit)? = null
    var sensitivity = 1.0f

    private val palette = Palette.from(context)
    private val density = resources.displayMetrics.density
    private val thumbHalf = 24f * density
    private val edgeZone = 0.22f
    private val handler = Handler(Looper.getMainLooper())

    private val groovePaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = palette.stroke
        style = Paint.Style.STROKE
        strokeWidth = 3f * density
        strokeCap = Paint.Cap.ROUND
    }
    private val thumbPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = palette.textTertiary
        style = Paint.Style.FILL
    }
    private val thumbActivePaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = palette.accent
        style = Paint.Style.FILL
    }
    private val markPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = (palette.textTertiary and 0x00FFFFFF) or (0x88 shl 24)
        textAlign = Paint.Align.CENTER
        textSize = 8f * density
    }
    private val markPath = Path()

    private var thumbOffset = 0f
    private var lastY = 0f
    private var accum = 0f
    private var dragging = false
    private var settleAnimator: ValueAnimator? = null
    private var continuousDir = 0
    private var continuousDepth = 0f
    private var continuousRunning = false

    private val continuousRunnable = object : Runnable {
        override fun run() {
            if (!dragging || continuousDir == 0) return
            onScroll?.invoke(continuousDir)
            val delay = (140f - 80f * continuousDepth.coerceIn(0f, 1f)).toLong()
            handler.postDelayed(this, delay)
        }
    }

    private fun stopContinuous() {
        handler.removeCallbacks(continuousRunnable)
        continuousRunning = false
        continuousDir = 0
    }

    private fun updateContinuous(y: Float) {
        val topZone = height * edgeZone
        val bottomStart = height * (1f - edgeZone)
        when {
            y < topZone -> {
                continuousDir = 1
                continuousDepth = 1f - y / topZone
                if (!continuousRunning) {
                    continuousRunning = true
                    handler.removeCallbacks(continuousRunnable)
                    handler.postDelayed(continuousRunnable, (140f - 80f * continuousDepth).toLong())
                }
            }
            y > bottomStart -> {
                continuousDir = -1
                continuousDepth = (y - bottomStart) / (height * edgeZone)
                if (!continuousRunning) {
                    continuousRunning = true
                    handler.removeCallbacks(continuousRunnable)
                    handler.postDelayed(continuousRunnable, (140f - 80f * continuousDepth).toLong())
                }
            }
            else -> stopContinuous()
        }
    }

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        val cx = width / 2f
        val top = 16f * density
        val bottom = height - 16f * density
        if (bottom <= top) return

        // 极细微凹槽
        canvas.drawLine(cx, top, cx, bottom, groovePaint)

        // 上下两端极淡 ▲ / ▼ 微符号
        markPath.reset()
        markPath.moveTo(cx - 3.5f * density, top + 2f * density)
        markPath.lineTo(cx, top - 2f * density)
        markPath.lineTo(cx + 3.5f * density, top + 2f * density)
        markPath.close()
        canvas.drawPath(markPath, markPaint)
        markPath.reset()
        markPath.moveTo(cx - 3.5f * density, bottom - 2f * density)
        markPath.lineTo(cx, bottom + 2f * density)
        markPath.lineTo(cx + 3.5f * density, bottom - 2f * density)
        markPath.close()
        canvas.drawPath(markPath, markPaint)

        // 居中悬浮胶囊滑块
        val mid = (top + bottom) / 2f + thumbOffset
        val y1 = (mid - thumbHalf).coerceAtLeast(top)
        val y2 = (mid + thumbHalf).coerceAtMost(bottom)
        if (y2 > y1) {
            canvas.drawRoundRect(
                cx - 2.2f * density, y1, cx + 2.2f * density, y2,
                2.2f * density, 2.2f * density,
                if (dragging) thumbActivePaint else thumbPaint
            )
        }
    }

    override fun onTouchEvent(event: MotionEvent): Boolean {
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                settleAnimator?.cancel()
                settleAnimator = null
                dragging = true
                lastY = event.y
                accum = 0f
                parent?.requestDisallowInterceptTouchEvent(true)
                updateContinuous(event.y)
                invalidate()
                return true
            }
            MotionEvent.ACTION_MOVE -> {
                if (!dragging) return false
                val dy = event.y - lastY
                lastY = event.y
                accum += dy
                thumbOffset = (thumbOffset + dy * 0.35f)
                    .coerceIn(-36f * density, 36f * density)
                val stepPx = (13f * density) / sensitivity.coerceIn(0.5f, 2.5f)
                while (accum <= -stepPx) {
                    accum += stepPx
                    onScroll?.invoke(1)
                    thumbOffset -= 2.5f * density
                    performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)
                }
                while (accum >= stepPx) {
                    accum -= stepPx
                    onScroll?.invoke(-1)
                    thumbOffset += 2.5f * density
                    performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)
                }
                thumbOffset = thumbOffset.coerceIn(-36f * density, 36f * density)
                updateContinuous(event.y)
                invalidate()
                return true
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                if (!dragging) return false
                dragging = false
                parent?.requestDisallowInterceptTouchEvent(false)
                stopContinuous()
                animateThumbBack()
                performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY)
                invalidate()
                return true
            }
        }
        return super.onTouchEvent(event)
    }

    private fun animateThumbBack() {
        settleAnimator?.cancel()
        val start = thumbOffset
        if (abs(start) < 0.5f) {
            settleAnimator = null
            return
        }
        val animator = ValueAnimator.ofFloat(start, 0f).apply {
            duration = 160
            interpolator = OvershootInterpolator(1.8f)
            addUpdateListener {
                thumbOffset = it.animatedValue as Float
                invalidate()
            }
        }
        settleAnimator = animator
        animator.start()
    }

    override fun onDetachedFromWindow() {
        settleAnimator?.cancel()
        settleAnimator = null
        stopContinuous()
        super.onDetachedFromWindow()
    }
}
