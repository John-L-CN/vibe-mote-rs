package com.vibemote.ui

import android.animation.ValueAnimator
import android.content.Context
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.RectF
import android.util.AttributeSet
import android.view.HapticFeedbackConstants
import android.view.MotionEvent
import android.view.View

/** 极简 Apple 风格分段胶囊（指令 · 触控板 · 工具），带圆角滑块指示器与轻脆触觉反馈。 */
class SegmentedPillView @JvmOverloads constructor(
    context: Context,
    attrs: AttributeSet? = null
) : View(context, attrs) {
    var onSelect: ((Int) -> Unit)? = null

    private val palette = Palette.from(context)
    private val density = resources.displayMetrics.density
    private val labels = listOf("指令", "触控板", "工具")
    private var selected = 0
    private var indicator = 0f
    private var animator: ValueAnimator? = null

    private val bgPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = palette.surfaceElevated }
    private val strokePaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = palette.stroke
        style = Paint.Style.STROKE
        strokeWidth = density
    }
    private val indicatorPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = (palette.accent and 0x00FFFFFF) or (0x2A shl 24)
    }
    private val textPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        textAlign = Paint.Align.CENTER
        textSize = 12.5f * density
        typeface = android.graphics.Typeface.create("sans-serif-medium", android.graphics.Typeface.BOLD)
    }
    private val rect = RectF()

    fun setSelected(index: Int, notify: Boolean = false) {
        if (index !in labels.indices || index == selected) return
        selected = index
        indicator = index.toFloat()
        invalidate()
        if (notify) onSelect?.invoke(index)
    }

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        val w = MeasureSpec.getSize(widthMeasureSpec)
        val h = resolveSize((40f * density).toInt(), heightMeasureSpec)
        setMeasuredDimension(w, h)
    }

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        val r = height / 2f
        rect.set(0f, 0f, width.toFloat(), height.toFloat())
        canvas.drawRoundRect(rect, r, r, bgPaint)
        canvas.drawRoundRect(rect, r, r, strokePaint)

        val pad = 3f * density
        val cell = (width - pad * 2f) / labels.size
        val left = pad + cell * indicator + pad / 2f
        val right = left + cell - pad
        rect.set(left, pad, right, height - pad)
        canvas.drawRoundRect(rect, r - pad, r - pad, indicatorPaint)

        val baseline = height / 2f - (textPaint.ascent() + textPaint.descent()) / 2f
        for (i in labels.indices) {
            textPaint.color = if (i == selected) palette.textPrimary else palette.textSecondary
            canvas.drawText(labels[i], pad + cell * (i + 0.5f), baseline, textPaint)
        }
    }

    override fun onTouchEvent(event: MotionEvent): Boolean {
        if (event.actionMasked == MotionEvent.ACTION_UP) {
            val pad = 3f * density
            val cell = (width - pad * 2f) / labels.size
            val idx = ((event.x - pad) / cell).toInt().coerceIn(0, labels.lastIndex)
            if (idx != selected) {
                val from = indicator
                animator?.cancel()
                animator = ValueAnimator.ofFloat(from, idx.toFloat()).apply {
                    duration = 180
                    addUpdateListener {
                        indicator = it.animatedValue as Float
                        invalidate()
                    }
                }
                animator?.start()
                selected = idx
                performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY)
                onSelect?.invoke(idx)
                invalidate()
            }
            return true
        }
        return event.actionMasked == MotionEvent.ACTION_DOWN || super.onTouchEvent(event)
    }

    override fun onDetachedFromWindow() {
        animator?.cancel()
        animator = null
        super.onDetachedFromWindow()
    }
}
