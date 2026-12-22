package com.vibemote.ui

import android.content.Context
import android.graphics.Color
import android.util.TypedValue
import com.vibemote.R

/** 从当前主题（Deep Space / Ceramic Light）解析出一套调色板。 */
data class Palette(
    val background: Int,
    val surface: Int,
    val surfaceElevated: Int,
    val stroke: Int,
    val accent: Int,
    val listening: Int,
    val polishing: Int,
    val error: Int,
    val textPrimary: Int,
    val textSecondary: Int,
    val textTertiary: Int,
    val ripple: Int
) {
    companion object {
        fun from(context: Context): Palette {
            fun attr(id: Int, fallback: Int): Int {
                val tv = TypedValue()
                return if (context.theme.resolveAttribute(id, tv, true)) tv.data else fallback
            }
            return Palette(
                background = attr(R.attr.vm_background, Color.BLACK),
                surface = attr(R.attr.vm_surface, 0xFF141416.toInt()),
                surfaceElevated = attr(R.attr.vm_surface_elevated, 0xFF1C1C1E.toInt()),
                stroke = attr(R.attr.vm_stroke, 0x1AFFFFFF),
                accent = attr(R.attr.vm_accent, 0xFF0A84FF.toInt()),
                listening = attr(R.attr.vm_listening, 0xFF30D158.toInt()),
                polishing = attr(R.attr.vm_polishing, 0xFFFF9F0A.toInt()),
                error = attr(R.attr.vm_error, 0xFFFF453A.toInt()),
                textPrimary = attr(R.attr.vm_text_primary, Color.WHITE),
                textSecondary = attr(R.attr.vm_text_secondary, 0xFFB3B3BC.toInt()),
                textTertiary = attr(R.attr.vm_text_tertiary, 0xFF707078.toInt()),
                ripple = attr(R.attr.vm_ripple, 0x33FFFFFF)
            )
        }
    }
}

fun Context.dp(value: Float): Float = value * resources.displayMetrics.density
fun Context.dpInt(value: Float): Int = (dp(value) + 0.5f).toInt()
fun Context.sp(value: Float): Float =
    TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_SP, value, resources.displayMetrics)

/** 把预设动作的 icon 名称（或快捷键 / 标签）映射到内置 VectorDrawable。 */
fun iconFor(name: String?, shortcut: String?, label: String?): Int {
    val s = listOfNotNull(name, shortcut, label).joinToString(" ").lowercase()
    return when {
        s.contains("micro") || s.contains("voice") || s.contains("语音") || s.contains("mic") -> R.drawable.ic_mic
        s.contains("bluetooth") || s.contains("蓝牙") -> R.drawable.ic_bluetooth
        s.contains("wifi") || s.contains("wi-fi") -> R.drawable.ic_wifi
        s.contains("usb") -> R.drawable.ic_usb
        s.contains("undo") || s.contains("撤销") || s.contains("ctrl+z") -> R.drawable.ic_undo
        s.contains("switch") || s.contains("切窗") || s.contains("alt+tab") -> R.drawable.ic_switch
        s.contains("stop") || s.contains("停止") || s.contains("中断") || s.contains("esc") -> R.drawable.ic_stop
        s.contains("send") || s.contains("发送") -> R.drawable.ic_send
        s.contains("terminal") || s.contains("终端") || s.contains("`") -> R.drawable.ic_terminal
        s.contains("accept") || s.contains("接受") || s.contains("确认") || s.contains("check") -> R.drawable.ic_check
        s.contains("reject") || s.contains("拒绝") || s.contains("close") || s.contains("关闭") -> R.drawable.ic_close
        s.contains("clear") || s.contains("清空") -> R.drawable.ic_close
        s.contains("copy") || s.contains("复制") -> R.drawable.ic_copy
        s.contains("paste") || s.contains("粘贴") -> R.drawable.ic_edit
        s.contains("new") || s.contains("新建") || s.contains("新") || s.contains("plus") -> R.drawable.ic_plus
        s.contains("refresh") || s.contains("刷新") || s.contains("reset") || s.contains("重置") -> R.drawable.ic_refresh
        s.contains("play") || s.contains("继续") || s.contains("continue") || s.contains("complete") -> R.drawable.ic_play
        s.contains("prev") || s.contains("next") || s.contains("标签") || s.contains("pageup") || s.contains("pagedown") -> R.drawable.ic_chevron
        s.contains("chat") || s.contains("对话") || s.contains("agent") || s.contains("面板") -> R.drawable.ic_chat
        s.contains("edit") || s.contains("编辑") || s.contains("compose") || s.contains("inlin") || s.contains("行内") -> R.drawable.ic_edit
        s.contains("sidebar") || s.contains("侧边栏") || s.contains("mode") || s.contains("模式") -> R.drawable.ic_chat
        else -> R.drawable.ic_edit
    }
}
