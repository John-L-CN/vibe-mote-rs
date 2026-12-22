package com.vibemote.ui

import android.animation.ValueAnimator
import android.content.Context
import android.graphics.Canvas
import android.graphics.Paint
import android.util.AttributeSet
import android.view.HapticFeedbackConstants
import android.view.MotionEvent
import android.view.View
import android.view.animation.OvershootInterpolator
import kotlin.math.abs

/**
 * 右侧极简纵置惯性滚轮条：手指上下滑动按位移比例触发 `onScroll(delta)`（正数向上），
 * 带细微刻度震动与松手弹簧归位。不依赖手势识别库，低端机零掉帧。
 */
class ScrollStripView @JvmOverloads constructor(
    context: Context,
    attrs: AttributeSet? = null
) : View(context, attrs) {

    var onScroll: ((Int) -> Unit)? = null

    private val palette = Palette.from(context)
    private val trackPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = palette.stroke
        style = Paint.Style.STROKE
        strokeWidth = context.dp(6f)
        strokeCap = Paint.Cap.ROUND
    }
    private val thumbPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = palette.accent
        style = Paint.Style.STROKE
        strokeWidth = context.dp(6f)
        strokeCap = Paint.Cap.ROUND
    }
    private val dotPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = palette.textTertiary
        style = Paint.Style.FILL
    }

    private var thumbOffset = 0f
    private var lastY = 0f
    private var accum = 0f
    private var dragging = false
    private var settleAnimator: ValueAnimator? = null
    private val stepPx = context.dp(13f)

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        val cx = width / 2f
        val top = context.dp(14f)
        val bottom = height - context.dp(14f)
        if (bottom <= top) return
        canvas.drawLine(cx, top, cx, bottom, trackPaint)

        val radius = context.dp(2.2f)
        canvas.drawCircle(cx, top - context.dp(5f), radius, dotPaint)
        canvas.drawCircle(cx, bottom + context.dp(5f), radius, dotPaint)

        val mid = (top + bottom) / 2f + thumbOffset
        val half = context.dp(26f)
        val y1 = (mid - half).coerceAtLeast(top)
        val y2 = (mid + half).coerceAtMost(bottom)
        if (y2 > y1) canvas.drawLine(cx, y1, cx, y2, thumbPaint)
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
                return true
            }
            MotionEvent.ACTION_MOVE -> {
                if (!dragging) return false
                val dy = event.y - lastY
                lastY = event.y
                // 手指上滑（dy<0）→ 向上滚动（delta=+1）
                accum += dy
                thumbOffset = (thumbOffset + dy * 0.35f)
                    .coerceIn(-context.dp(34f), context.dp(34f))
                var changed = false
                while (accum <= -stepPx) {
                    accum += stepPx
                    onScroll?.invoke(1)
                    thumbOffset -= context.dp(3f)
                    performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)
                    changed = true
                }
                while (accum >= stepPx) {
                    accum -= stepPx
                    onScroll?.invoke(-1)
                    thumbOffset += context.dp(3f)
                    performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)
                    changed = true
                }
                if (changed) thumbOffset = thumbOffset.coerceIn(-context.dp(34f), context.dp(34f))
                invalidate()
                return true
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                if (!dragging) return false
                dragging = false
                parent?.requestDisallowInterceptTouchEvent(false)
                animateThumbBack()
                performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY)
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
        super.onDetachedFromWindow()
    }
}
