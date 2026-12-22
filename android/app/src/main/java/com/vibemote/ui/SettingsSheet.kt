package com.vibemote.ui

import android.graphics.Typeface
import android.util.TypedValue
import android.view.ViewGroup
import android.widget.LinearLayout
import android.widget.TextView
import com.vibemote.transport.ConnectionPrefs

/** 设置 Sheet：双主题、常亮 / 防烧屏暗屏、语音操作方式、连接信息与版本。 */
class SettingsSheet(
    private val activity: MainActivity,
    private val palette: Palette,
    private val lightTheme: Boolean,
    private val keepScreenOn: Boolean,
    private val idleDimEnabled: Boolean,
    private val voiceMode: String,
    private val connectedModeText: String,
    private val onThemeChanged: (Boolean) -> Unit,
    private val onKeepScreenOnChanged: (Boolean) -> Unit,
    private val onIdleDimChanged: (Boolean) -> Unit,
    private val onVoiceModeChanged: (String) -> Unit
) {
    private val host = createBottomSheet(activity, palette, 0.82f)

    fun show() {
        val ctx = activity
        val lp = LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT,
            ViewGroup.LayoutParams.WRAP_CONTENT
        )
        host.container.addView(sheetTitle(ctx, palette, "设置"))

        host.container.addView(sheetLabel(ctx, palette, "外观"))
        host.container.addView(
            sheetSwitch(ctx, palette, "陶瓷白主题（Ceramic Light）", lightTheme) { checked ->
                onThemeChanged(checked)
            },
            LinearLayout.LayoutParams(lp).apply { topMargin = ctx.dpInt(6f) }
        )
        host.container.addView(
            sheetHint(ctx, palette, "默认 Deep Space OLED 深空黑（#000000 基底）；关闭则切换为深空黑。"),
            LinearLayout.LayoutParams(lp).apply { topMargin = ctx.dpInt(2f) }
        )

        host.container.addView(
            sheetLabel(ctx, palette, "旧手机桌面控制台"),
            LinearLayout.LayoutParams(lp).apply { topMargin = ctx.dpInt(14f) }
        )
        host.container.addView(
            sheetSwitch(ctx, palette, "保持屏幕常亮", keepScreenOn) { checked ->
                onKeepScreenOnChanged(checked)
            },
            LinearLayout.LayoutParams(lp).apply { topMargin = ctx.dpInt(4f) }
        )
        host.container.addView(
            sheetSwitch(ctx, palette, "60 秒无操作进入防烧屏暗屏", idleDimEnabled) { checked ->
                onIdleDimChanged(checked)
            },
            LinearLayout.LayoutParams(lp).apply { topMargin = ctx.dpInt(4f) }
        )
        host.container.addView(
            sheetHint(ctx, palette, "暗屏会把窗口亮度压到 3% 并只保留微光时钟（每分钟缓慢位移防烧屏）；轻触屏幕或按音量键毫秒级瞬醒。"),
            LinearLayout.LayoutParams(lp).apply { topMargin = ctx.dpInt(2f) }
        )

        host.container.addView(
            sheetLabel(ctx, palette, "语音操作方式"),
            LinearLayout.LayoutParams(lp).apply { topMargin = ctx.dpInt(14f) }
        )
        val modes = listOf(
            Triple("hold", "按住说话", "大容差防漂移 · 上滑取消 · 左滑锁定免提"),
            Triple("tap", "轻点开始 / 再点结束", "适合桌面支架场景，轻点一次开始聆听"),
            Triple("volume", "音量键 PTT", "按住音量- 说话；短按音量+ 发送 Enter")
        )
        for ((mode, title, desc) in modes) {
            val selected = mode == voiceMode
            val row = LinearLayout(ctx).apply {
                orientation = LinearLayout.VERTICAL
                setPadding(ctx.dpInt(13f), ctx.dpInt(9f), ctx.dpInt(13f), ctx.dpInt(9f))
                background = if (selected) ctx.rippleBg(palette, palette.surfaceElevated, 14f, palette.accent)
                else ctx.rippleBg(palette, palette.surfaceElevated, 14f, palette.stroke)
                isClickable = true
                isFocusable = true
                setOnClickListener {
                    host.dialog.dismiss()
                    onVoiceModeChanged(mode)
                }
            }
            val t = TextView(ctx).apply {
                text = if (selected) "● $title" else title
                setTextColor(if (selected) palette.accent else palette.textPrimary)
                setTextSize(TypedValue.COMPLEX_UNIT_SP, 13f)
                setTypeface(Typeface.create("sans-serif-medium", Typeface.BOLD))
            }
            val d = TextView(ctx).apply {
                text = desc
                setTextColor(palette.textSecondary)
                setTextSize(TypedValue.COMPLEX_UNIT_SP, 11f)
            }
            row.addView(t)
            row.addView(d)
            host.container.addView(row, LinearLayout.LayoutParams(lp).apply { topMargin = ctx.dpInt(6f) })
        }

        host.container.addView(
            sheetLabel(ctx, palette, "连接与版本"),
            LinearLayout.LayoutParams(lp).apply { topMargin = ctx.dpInt(14f) }
        )
        host.container.addView(
            sheetHint(
                ctx, palette,
                "当前模式：$connectedModeText\nApp v${com.vibemote.BuildConfig.VERSION_NAME} · Rust 核心 vibemote-core 0.3.0\ntoken：${if (ConnectionPrefs.token(ctx).isNotEmpty()) "已保存（下次免配对码）" else "未保存"}"
            ),
            LinearLayout.LayoutParams(lp).apply { topMargin = ctx.dpInt(4f) }
        )

        val close = sheetButton(ctx, palette, "关闭")
        close.setOnClickListener { host.dialog.dismiss() }
        host.container.addView(close, LinearLayout.LayoutParams(lp).apply { topMargin = ctx.dpInt(14f) })
        host.dialog.show()
    }
}
