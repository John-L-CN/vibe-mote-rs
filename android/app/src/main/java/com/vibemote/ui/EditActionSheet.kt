package com.vibemote.ui

import android.text.InputType
import android.view.ViewGroup
import android.widget.LinearLayout
import com.vibemote.R

/**
 * 长按动态 Bento 卡片后的轻编辑 Sheet：修改显示名称、快捷键、文本宏。
 * - 文本宏非空：先输入该文本再回车；
 * - 文本宏留空：发送上方快捷键（单步 Key）。
 * 保存后 WiFi/USB 模式通过 `ClientMsg::UpdateAction` 写回 PC `presets.json`；
 * 蓝牙模式持久化到本机 SharedPreferences。
 */
class EditActionSheet(
    private val activity: MainActivity,
    private val palette: Palette,
    private val presetId: String,
    private val action: ActionButton,
    private val btMode: Boolean,
    private val onSaveAction: (String, ActionButton) -> Unit
) {
    private val host = createBottomSheet(activity, palette, 0.72f)

    fun show() {
        val ctx = activity
        host.container.addView(sheetTitle(ctx, palette, "编辑动作 · ${action.label}"))

        val labelField = sheetField(ctx, palette, "显示名称", InputType.TYPE_CLASS_TEXT, action.label)
        val shortcutField = sheetField(
            ctx, palette, "快捷键（如 Ctrl+L / Ctrl+Enter）", InputType.TYPE_CLASS_TEXT, action.shortcut
        )
        val existingText = action.steps.filter { it.kind == "text" }.joinToString("") { it.value }
        val textField = sheetField(
            ctx, palette,
            "文本宏（可选，如 /compact 或 继续；留空则使用上方快捷键）",
            InputType.TYPE_CLASS_TEXT, existingText
        )

        val lp = LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT,
            ViewGroup.LayoutParams.WRAP_CONTENT
        )
        host.container.addView(sheetLabel(ctx, palette, "显示名称"))
        host.container.addView(labelField, LinearLayout.LayoutParams(lp).apply { topMargin = ctx.dpInt(6f) })
        host.container.addView(sheetLabel(ctx, palette, "快捷键"), LinearLayout.LayoutParams(lp).apply { topMargin = ctx.dpInt(12f) })
        host.container.addView(shortcutField, LinearLayout.LayoutParams(lp).apply { topMargin = ctx.dpInt(6f) })
        host.container.addView(sheetLabel(ctx, palette, "文本宏"), LinearLayout.LayoutParams(lp).apply { topMargin = ctx.dpInt(12f) })
        host.container.addView(textField, LinearLayout.LayoutParams(lp).apply { topMargin = ctx.dpInt(6f) })
        host.container.addView(
            sheetHint(
                ctx, palette,
                "文本宏非空时：先输入文本再发送 Enter；留空则只发送快捷键。${
                    if (btMode) "蓝牙 HID 模式仅支持 ASCII 文本宏，中文文本宏请使用 WiFi / USB 模式。"
                    else "修改会通过 ClientMsg::UpdateAction 同步写回电脑端 presets.json。"
                }"
            ),
            LinearLayout.LayoutParams(lp).apply { topMargin = ctx.dpInt(8f) }
        )

        val save = sheetButton(ctx, palette, "保存动作", "primary")
        save.setOnClickListener {
            val newLabel = labelField.text.toString().trim().ifEmpty { action.label }
            val newShortcut = shortcutField.text.toString().trim().ifEmpty { action.shortcut }
            val newText = textField.text.toString().trim()
            val newSteps: List<MacroStep> = if (newText.isNotEmpty()) {
                listOf(
                    MacroStep(kind = "text", value = newText),
                    MacroStep(kind = "key", spec = "ENTER")
                )
            } else {
                listOf(MacroStep(kind = "key", spec = normalizeKeySpec(newShortcut)))
            }
            val updated = action.copy(
                label = newLabel,
                shortcut = newShortcut,
                steps = newSteps,
                hidFallback = action.hidFallback
            )
            host.dialog.dismiss()
            onSaveAction(presetId, updated)
        }
        host.container.addView(save, LinearLayout.LayoutParams(lp).apply { topMargin = ctx.dpInt(16f) })
        host.dialog.show()
    }

    private fun normalizeKeySpec(shortcut: String): String {
        return shortcut.trim().uppercase().replace(" ", "")
    }
}
