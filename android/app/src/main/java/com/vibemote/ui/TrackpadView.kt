package com.vibemote.ui

import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RectF
import android.os.Handler
import android.os.Looper
import android.util.AttributeSet
import android.view.HapticFeedbackConstants
import android.view.MotionEvent
import android.view.View
import kotlin.math.abs
import kotlin.math.hypot
import kotlin.math.roundToInt

/**
 * Apple 风格深色磨砂触控板（零 GPU 模糊，纯 Canvas 绘制）：
 * - 主区单指移动光标（非线性加速 + cursorSpeed）、轻点左键、双击第二下按住拖拽；
 * - 主区双指滚动（冻结光标）与双指轻点右键；
 * - 最右 32dp 边缘单指滚动带，与双指滚动双轨共存；
 * - 底部左右键区域按住即按下，支持拖拽；
 * - 滚动推至上下极值区域按住进入 60~140ms 动态连续滚动。
 */
class TrackpadView @JvmOverloads constructor(
    context: Context,
    attrs: AttributeSet? = null
) : View(context, attrs) {
    var scrollSensitivity = 1.0f
    var cursorSpeed = 1.2f
    var onMouseMove: ((Int, Int) -> Unit)? = null
    var onMouseButton: ((String, Boolean) -> Unit)? = null
    var onMouseClick: ((String, Boolean) -> Unit)? = null
    var onScroll: ((Int) -> Unit)? = null

    private val palette = Palette.from(context)
    private val density = resources.displayMetrics.density
    private val edgeWidth = 32f * density
    private val bottomBand = 46f * density
    private val edgeZoneFraction = 0.22f
    private val touchSlop = 8f * density
    private val baseScrollStep = 16f * density
    private val baseScrollStepTwoFinger = 18f * density

    private enum class Mode { NONE, MOVE, EDGE_SCROLL, TWO_SCROLL, DRAG_PENDING, DRAG_LEFT, BOTTOM_LEFT, BOTTOM_RIGHT }

    private var mode = Mode.NONE
    private var lastX = 0f
    private var lastY = 0f
    private var downX = 0f
    private var downY = 0f
    private var downTime = 0L
    private var lastMoveTime = 0L
    private var movedPx = 0f
    private var accumMoveX = 0f
    private var accumMoveY = 0f
    private var accumScroll = 0f
    private var scrollEmittedInTwoFinger = false
    private var twoTapEligible = false
    private var firstTapUpTime = 0L
    private var firstTapX = 0f
    private var firstTapY = 0f
    private var lastTwoAvgY = 0f
    private var continuousDir = 0
    private var continuousDepth = 0f
    private var continuousRunning = false
    private val handler = Handler(Looper.getMainLooper())

    private val continuousRunnable = object : Runnable {
        override fun run() {
            if (mode != Mode.EDGE_SCROLL && mode != Mode.TWO_SCROLL) {
                stopContinuous()
                return
            }
            onScroll?.invoke(continuousDir)
            val delay = (140f - 80f * continuousDepth.coerceIn(0f, 1f)).toLong()
            handler.postDelayed(this, delay)
        }
    }

    private fun startContinuous(dir: Int, depth: Float) {
        if (dir == 0) {
            stopContinuous()
            return
        }
        continuousDir = dir
        continuousDepth = depth.coerceIn(0f, 1f)
        if (!continuousRunning) {
            continuousRunning = true
            handler.removeCallbacks(continuousRunnable)
            handler.postDelayed(continuousRunnable, (140f - 80f * continuousDepth).toLong())
        }
    }

    private fun stopContinuous() {
        handler.removeCallbacks(continuousRunnable)
        continuousRunning = false
        continuousDir = 0
    }

    private val bgPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = palette.surfaceElevated }
    private val highlightPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = (palette.accent and 0x00FFFFFF) or (0x1E shl 24)
    }
    private val linePaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = palette.stroke
        style = Paint.Style.STROKE
        strokeWidth = density
    }
    private val dotPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = (palette.textTertiary and 0x00FFFFFF) or (0x24 shl 24)
    }
    private val markPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = (palette.textTertiary and 0x00FFFFFF) or (0x99 shl 24)
        textAlign = Paint.Align.CENTER
        textSize = 9f * density
    }
    private val highlightLinePaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = (Color.WHITE and 0x00FFFFFF) or (0x18 shl 24)
        strokeWidth = density
    }
    private val cornerRadius = 20f * density
    private val boardPath = Path()
    private val boardRect = RectF()

    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
        super.onSizeChanged(w, h, oldw, oldh)
        boardRect.set(0f, 0f, w.toFloat(), h.toFloat())
        boardPath.reset()
        boardPath.addRoundRect(boardRect, cornerRadius, cornerRadius, Path.Direction.CW)
    }

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        if (width <= 0 || height <= 0) return

        canvas.save()
        canvas.clipPath(boardPath)
        canvas.drawRect(boardRect, bgPaint)

        // 极淡规律点阵纹理（零 GPU 模糊）
        val gap = 24f * density
        val dotR = 1.15f * density
        var y = gap / 2f
        while (y < height) {
            var x = gap / 2f
            while (x < width - edgeWidth) {
                canvas.drawCircle(x, y, dotR, dotPaint)
                x += gap
            }
            y += gap
        }

        // 右边缘 32dp 单指滚动带
        if (mode == Mode.EDGE_SCROLL) {
            canvas.drawRect(width - edgeWidth, 0f, width.toFloat(), height.toFloat(), highlightPaint)
        }
        canvas.drawLine(width - edgeWidth, 0f, width - edgeWidth, height.toFloat(), linePaint)
        val ecx = width - edgeWidth / 2f
        val eTop = 26f * density
        val eBottom = height - 26f * density
        canvas.drawText("▲", ecx, eTop, markPaint)
        canvas.drawText("▼", ecx, eBottom, markPaint)
        val tickMid = (eTop + eBottom) / 2f
        for (i in -2..2) {
            canvas.drawCircle(ecx, tickMid + i * 9f * density, 1.1f * density, dotPaint)
        }

        // 底部左右键隐形点击区
        val by = height - bottomBand
        if (mode == Mode.BOTTOM_LEFT) {
            canvas.drawRect(0f, by, width / 2f, height.toFloat(), highlightPaint)
        } else if (mode == Mode.BOTTOM_RIGHT) {
            canvas.drawRect(width / 2f, by, width.toFloat(), height.toFloat(), highlightPaint)
        }
        canvas.drawLine(0f, by, (width - edgeWidth), by, linePaint)
        canvas.drawLine(width / 2f, by + 12f * density, width / 2f, height - 12f * density, linePaint)

        // 顶部 1dp 微高光
        canvas.drawLine(16f * density, 0.6f * density, width - 16f * density, 0.6f * density, highlightLinePaint)
        canvas.restore()
    }

    private fun updateContinuous(y: Float) {
        val topZone = height * edgeZoneFraction
        val bottomStart = height * (1f - edgeZoneFraction)
        val dir: Int
        val depth: Float
        when {
            y < topZone -> {
                dir = 1
                depth = 1f - y / topZone
            }
            y > bottomStart -> {
                dir = -1
                depth = (y - bottomStart) / (height * edgeZoneFraction)
            }
            else -> {
                stopContinuous()
                return
            }
        }
        startContinuous(dir, depth)
    }

    private fun consumeScroll(dy: Float, step: Float, twoFinger: Boolean) {
        if (dy == 0f) return
        accumScroll += -dy
        while (accumScroll >= step) {
            accumScroll -= step
            onScroll?.invoke(1)
            if (twoFinger) scrollEmittedInTwoFinger = true
        }
        while (accumScroll <= -step) {
            accumScroll += step
            onScroll?.invoke(-1)
            if (twoFinger) scrollEmittedInTwoFinger = true
        }
    }

    private fun moveCursor(dx: Float, dy: Float, dtMs: Float) {
        val dist = hypot(dx.toDouble(), dy.toDouble()).toFloat()
        if (dist <= 0f) return
        val velocity = dist / dtMs.coerceAtLeast(1f)
        val gain = when {
            velocity < 0.08f -> 0.38f
            velocity < 0.35f -> 0.9f
            velocity < 1.0f -> 1.6f
            else -> 2.4f
        }
        val scale = cursorSpeed.coerceIn(0.5f, 3.0f) * gain
        accumMoveX += dx * scale
        accumMoveY += dy * scale
        val outX = accumMoveX.roundToInt().coerceIn(-80, 80)
        val outY = accumMoveY.roundToInt().coerceIn(-80, 80)
        accumMoveX -= outX.toFloat() / scale * scale
        accumMoveY -= outY.toFloat()
        if (outX != 0 || outY != 0) onMouseMove?.invoke(outX, outY)
    }

    private fun avgYOfFirstTwo(event: MotionEvent): Float =
        (event.getY(0) + event.getY(1)) / 2f

    override fun onTouchEvent(event: MotionEvent): Boolean {
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> handleDown(event)
            MotionEvent.ACTION_POINTER_DOWN -> handlePointerDown(event)
            MotionEvent.ACTION_MOVE -> handleMove(event)
            MotionEvent.ACTION_POINTER_UP -> handlePointerUp(event)
            MotionEvent.ACTION_UP -> handleUp(event)
            MotionEvent.ACTION_CANCEL -> handleCancel()
        }
        invalidate()
        return true
    }

    private fun handleDown(event: MotionEvent) {
        stopContinuous()
        downX = event.x
        downY = event.y
        lastX = event.x
        lastY = event.y
        downTime = System.currentTimeMillis()
        lastMoveTime = event.eventTime
        movedPx = 0f
        accumMoveX = 0f
        accumMoveY = 0f
        accumScroll = 0f

        if (event.x >= width - edgeWidth) {
            firstTapUpTime = 0L
            mode = Mode.EDGE_SCROLL
            accumScroll = 0f
            updateContinuous(event.y)
            return
        }
        if (event.y >= height - bottomBand) {
            firstTapUpTime = 0L
            if (event.x < width / 2f) {
                mode = Mode.BOTTOM_LEFT
                onMouseButton?.invoke("left", true)
            } else {
                mode = Mode.BOTTOM_RIGHT
                onMouseButton?.invoke("right", true)
            }
            performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY)
            return
        }
        val now = downTime
        val recentTap = firstTapUpTime != 0L &&
            now - firstTapUpTime < 300 &&
            hypot((downX - firstTapX).toDouble(), (downY - firstTapY).toDouble()) < 24.0 * density
        if (recentTap) {
            firstTapUpTime = 0L
            mode = Mode.DRAG_PENDING
            onMouseButton?.invoke("left", true)
            performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY)
            return
        }
        mode = Mode.MOVE
    }

    private fun handlePointerDown(event: MotionEvent) {
        if (event.pointerCount >= 2 && mode == Mode.MOVE) {
            twoTapEligible = movedPx <= touchSlop
            mode = Mode.TWO_SCROLL
            accumScroll = 0f
            movedPx = 0f
            scrollEmittedInTwoFinger = false
            lastTwoAvgY = avgYOfFirstTwo(event)
            downTime = System.currentTimeMillis()
            stopContinuous()
            performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)
        }
    }

    private fun handleMove(event: MotionEvent) {
        when (mode) {
            Mode.MOVE, Mode.DRAG_LEFT -> {
                val dx = event.x - lastX
                val dy = event.y - lastY
                val dt = (event.eventTime - lastMoveTime).coerceAtLeast(1).toFloat()
                lastMoveTime = event.eventTime
                lastX = event.x
                lastY = event.y
                movedPx += hypot(dx.toDouble(), dy.toDouble()).toFloat()
                moveCursor(dx, dy, dt)
            }
            Mode.DRAG_PENDING -> {
                if (hypot((event.x - downX).toDouble(), (event.y - downY).toDouble()) > touchSlop) {
                    mode = Mode.DRAG_LEFT
                    lastX = event.x
                    lastY = event.y
                }
            }
            Mode.EDGE_SCROLL -> {
                val dy = event.y - lastY
                lastY = event.y
                val step = baseScrollStep / scrollSensitivity.coerceIn(0.5f, 2.5f)
                consumeScroll(dy, step, false)
                updateContinuous(event.y)
            }
            Mode.TWO_SCROLL -> {
                if (event.pointerCount >= 2) {
                    val avgY = avgYOfFirstTwo(event)
                    val dy = avgY - lastTwoAvgY
                    lastTwoAvgY = avgY
                    movedPx += abs(dy)
                    val step = baseScrollStepTwoFinger / scrollSensitivity.coerceIn(0.5f, 2.5f)
                    consumeScroll(dy, step, true)
                    updateContinuous(avgY)
                }
            }
            Mode.BOTTOM_LEFT, Mode.BOTTOM_RIGHT, Mode.NONE -> {}
        }
    }

    private fun handlePointerUp(event: MotionEvent) {
        if (mode == Mode.TWO_SCROLL) {
            val now = System.currentTimeMillis()
            if (twoTapEligible && !scrollEmittedInTwoFinger &&
                movedPx <= touchSlop && now - downTime < 260
            ) {
                onMouseClick?.invoke("right", false)
                performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY)
            }
            mode = Mode.NONE
            stopContinuous()
            accumScroll = 0f
        }
    }

    private fun handleUp(event: MotionEvent) {
        val now = System.currentTimeMillis()
        when (mode) {
            Mode.MOVE -> {
                if (now - downTime < 180 && movedPx < touchSlop) {
                    onMouseClick?.invoke("left", false)
                    firstTapUpTime = now
                    firstTapX = downX
                    firstTapY = downY
                    performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY)
                } else {
                    firstTapUpTime = 0L
                }
            }
            Mode.DRAG_PENDING -> {
                onMouseButton?.invoke("left", false)
                if (now - downTime < 180 &&
                    hypot((event.x - downX).toDouble(), (event.y - downY).toDouble()) < touchSlop
                ) {
                    performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY)
                }
                firstTapUpTime = 0L
            }
            Mode.DRAG_LEFT -> {
                onMouseButton?.invoke("left", false)
                firstTapUpTime = 0L
            }
            Mode.BOTTOM_LEFT -> {
                onMouseButton?.invoke("left", false)
                performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY)
            }
            Mode.BOTTOM_RIGHT -> {
                onMouseButton?.invoke("right", false)
                performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY)
            }
            Mode.EDGE_SCROLL -> {
                if (movedPx < touchSlop) performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)
            }
            Mode.TWO_SCROLL -> {
                // 双指同时抬起部分设备直接走 ACTION_UP
                if (twoTapEligible && !scrollEmittedInTwoFinger &&
                    movedPx <= touchSlop && now - downTime < 260
                ) {
                    onMouseClick?.invoke("right", false)
                }
            }
            Mode.NONE -> {}
        }
        mode = Mode.NONE
        stopContinuous()
        accumScroll = 0f
    }

    private fun handleCancel() {
        when (mode) {
            Mode.DRAG_PENDING, Mode.DRAG_LEFT -> onMouseButton?.invoke("left", false)
            Mode.BOTTOM_LEFT -> onMouseButton?.invoke("left", false)
            Mode.BOTTOM_RIGHT -> onMouseButton?.invoke("right", false)
            else -> {}
        }
        mode = Mode.NONE
        stopContinuous()
        accumScroll = 0f
    }

    override fun onDetachedFromWindow() {
        stopContinuous()
        super.onDetachedFromWindow()
    }
}
