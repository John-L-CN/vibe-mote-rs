package com.vibemote.ui

import android.content.Context
import android.graphics.Typeface
import android.util.AttributeSet
import android.util.TypedValue
import android.view.Gravity
import android.view.HapticFeedbackConstants
import android.view.ViewGroup
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView

/**
 * 常用工具视图：紧凑 Apple Bento 分组（竖 / 横屏自适应，外层配独立滚动条）：
 * 键入文本、CLI 快捷审批排、常用编辑与系统、方向键与媒体控制。
 */
class UtilityPanelView @JvmOverloads constructor(
    context: Context,
    attrs: AttributeSet? = null
) : ScrollView(context, attrs) {
    var onTypeTextClick: (() -> Unit)? = null
    var onKey: ((String) -> Unit)? = null

    private val palette = Palette.from(context)
    private val content = LinearLayout(context).apply {
        orientation = LinearLayout.VERTICAL
        setPadding(context.dpInt(10f), context.dpInt(8f), context.dpInt(10f), context.dpInt(12f))
    }

    init {
        isVerticalScrollBarEnabled = false
        overScrollMode = OVER_SCROLL_NEVER
        clipToPadding = false
        addView(content, ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT))
        build()
    }

    private fun sectionLabel(text: String) {
        val tv = TextView(context).apply {
            this.text = text
            setTextColor(palette.textTertiary)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 10.5f)
            setTypeface(Typeface.create("sans-serif-medium", Typeface.BOLD))
            setPadding(dp(4f), dp(10f), dp(4f), dp(4f))
            letterSpacing = 0.06f
        }
        content.addView(tv)
    }

    private fun dp(v: Float): Int = context.dpInt(v)

    private fun makePill(label: String, spec: String): TextView = TextView(context).apply {
        text = label
        gravity = Gravity.CENTER
        setTextColor(palette.textPrimary)
        setTextSize(TypedValue.COMPLEX_UNIT_SP, 13f)
        setTypeface(Typeface.create("sans-serif-medium", Typeface.BOLD))
        maxLines = 1
        background = context.rippleBg(palette, palette.surfaceElevated, 12f, palette.stroke)
        isClickable = true
        isFocusable = true
        setOnClickListener { v ->
            v.performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY)
            onKey?.invoke(spec)
        }
    }

    private fun addRow(items: List<Pair<String, String>>, topMarginDp: Float = 5f) {
        val row = LinearLayout(context).apply {
            orientation = LinearLayout.HORIZONTAL
            isBaselineAligned = false
        }
        items.forEachIndexed { index, (label, spec) ->
            val tv = makePill(label, spec)
            val lp = LinearLayout.LayoutParams(0, dp(40f), 1f).apply {
                marginStart = dp(if (index == 0) 0f else 3f)
                marginEnd = dp(if (index == items.lastIndex) 0f else 3f)
            }
            row.addView(tv, lp)
        }
        content.addView(row, LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT,
            ViewGroup.LayoutParams.WRAP_CONTENT
        ).apply { topMargin = dp(topMarginDp) })
    }

    private fun build() {
        val typeBtn = TextView(context).apply {
            text = "⌨  键入文本    中文 / 英文 / 发送并回车"
            gravity = Gravity.CENTER_VERTICAL
            setTextColor(palette.textPrimary)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 14f)
            setTypeface(Typeface.create("sans-serif-medium", Typeface.BOLD))
            setPadding(dp(16f), 0, dp(16f), 0)
            background = context.rippleBg(palette, palette.surfaceElevated, 16f, palette.stroke)
            isClickable = true
            isFocusable = true
            setOnClickListener { v ->
                v.performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY)
                onTypeTextClick?.invoke()
            }
        }
        content.addView(typeBtn, LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT, dp(52f)
        ).apply { topMargin = dp(4f) })

        sectionLabel("CLI 快捷审批")
        addRow(listOf(
            "1" to "1", "2" to "2", "3" to "3",
            "y" to "Y", "n" to "N", "Tab" to "TAB"
        ))

        sectionLabel("常用编辑与系统")
        addRow(listOf("全选" to "CTRL+A", "复制" to "CTRL+C", "粘贴" to "CTRL+V"))
        addRow(listOf("保存" to "CTRL+S", "截图" to "WIN+SHIFT+S", "锁屏" to "WIN+L"))

        sectionLabel("方向与媒体")
        addRow(listOf("↑" to "UP", "↓" to "DOWN", "←" to "LEFT", "→" to "RIGHT"))
        addRow(listOf(
            "音量-" to "VOLUME_DOWN",
            "静音" to "VOLUME_MUTE",
            "音量+" to "VOLUME_UP",
            "播放暂停" to "MEDIA_PLAY_PAUSE"
        ))
    }
}
