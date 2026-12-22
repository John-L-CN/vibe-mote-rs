package com.vibemote.ui

import android.graphics.Typeface
import android.view.Gravity
import android.view.ViewGroup
import android.widget.LinearLayout
import android.widget.TextView
import com.vibemote.R

/** 12 套 Agent 预设模板选择 Sheet（含「PC 前景窗口自动跟随」开关）。 */
class PresetSheet(
    private val activity: MainActivity,
    private val palette: Palette,
    private val presets: List<AgentPreset>,
    private val activeId: String,
    private val autoFollow: Boolean,
    private val btMode: Boolean,
    private val onSelect: (String) -> Unit,
    private val onAutoFollowChanged: (Boolean) -> Unit
) {
    private val host = createBottomSheet(activity, palette, 0.84f)

    fun show() {
        val ctx = activity
        host.container.addView(sheetTitle(ctx, palette, "Agent 预设模板"))
        if (btMode) {
            host.container.addView(
                sheetHint(
                    ctx, palette,
                    "蓝牙免上位机模式：模板在手机本地切换并持久保存（电脑无感知）；WiFi / USB 模式会与电脑端双向同步。"
                )
            )
        } else {
            host.container.addView(
                sheetSwitch(ctx, palette, "PC 前景窗口自动跟随", autoFollow) { checked ->
                    onAutoFollowChanged(checked)
                }
            )
            host.container.addView(
                sheetHint(
                    ctx, palette,
                    "手机已连接且未手动锁定模板时，电脑按前景窗口（进程名 / 标题）自动切换模板；手动点选模板会锁定，重新开启自动跟随可恢复。"
                ),
                LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT
                ).apply { topMargin = ctx.dpInt(4f) }
            )
        }

        val list = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL }
        for (p in presets) {
            val selected = p.id == activeId
            val row = LinearLayout(ctx).apply {
                orientation = LinearLayout.VERTICAL
                setPadding(ctx.dpInt(14f), ctx.dpInt(11f), ctx.dpInt(14f), ctx.dpInt(11f))
                background = if (selected) {
                    ctx.rippleBg(palette, palette.surfaceElevated, 16f, palette.accent)
                } else {
                    ctx.rippleBg(palette, palette.surfaceElevated, 16f, palette.stroke)
                }
                isClickable = true
                isFocusable = true
                setOnClickListener {
                    host.dialog.dismiss()
                    onSelect(p.id)
                }
            }
            val title = TextView(ctx).apply {
                text = if (selected) "● ${p.name}" else p.name
                setTextColor(if (selected) palette.accent else palette.textPrimary)
                setTextSize(android.util.TypedValue.COMPLEX_UNIT_SP, 14f)
                setTypeface(Typeface.create("sans-serif-medium", Typeface.BOLD))
            }
            val desc = TextView(ctx).apply {
                text = listOf(p.description, "${p.contextActions.size} 个动态动作 · ${p.id}")
                    .filter { it.isNotBlank() }
                    .joinToString(" · ")
                setTextColor(palette.textSecondary)
                setTextSize(android.util.TypedValue.COMPLEX_UNIT_SP, 11.5f)
                gravity = Gravity.START
            }
            row.addView(title)
            row.addView(
                desc,
                LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT
                ).apply { topMargin = ctx.dpInt(2f) }
            )
            list.addView(
                row,
                LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT
                ).apply { topMargin = ctx.dpInt(8f) }
            )
        }
        host.container.addView(
            list,
            LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT
            ).apply { topMargin = ctx.dpInt(10f) }
        )
        host.dialog.show()
    }
}
