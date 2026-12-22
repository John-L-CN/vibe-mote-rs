package com.vibemote.ui

import android.app.Dialog
import android.content.Context
import android.content.res.ColorStateList
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.ColorDrawable
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.RippleDrawable
import android.text.InputType
import android.util.TypedValue
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.Window
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import androidx.appcompat.app.AppCompatActivity
import androidx.appcompat.widget.SwitchCompat
import androidx.core.content.ContextCompat
import com.vibemote.R

internal fun Context.roundedBg(
    color: Int,
    radiusDp: Float,
    strokeColor: Int? = null,
    strokeDp: Float = 1f
): GradientDrawable = GradientDrawable().apply {
    shape = GradientDrawable.RECTANGLE
    cornerRadius = dp(radiusDp)
    setColor(color)
    if (strokeColor != null) setStroke(dpInt(strokeDp).coerceAtLeast(1), strokeColor)
}

internal fun Context.rippleBg(palette: Palette, color: Int, radiusDp: Float, strokeColor: Int? = null): RippleDrawable {
    val content = roundedBg(color, radiusDp, strokeColor)
    return RippleDrawable(ColorStateList.valueOf(palette.ripple), content, null)
}

internal data class SheetHost(
    val dialog: Dialog,
    val container: LinearLayout,
    val scroll: ScrollView
)

/** 底部圆角 Sheet 基础容器（不依赖 Material 库，保持极简依赖）。 */
internal fun createBottomSheet(
    activity: AppCompatActivity,
    palette: Palette,
    heightFraction: Float = 0.78f
): SheetHost {
    val dialog = Dialog(activity)
    dialog.requestWindowFeature(Window.FEATURE_NO_TITLE)
    val container = LinearLayout(activity).apply {
        orientation = LinearLayout.VERTICAL
        background = ContextCompat.getDrawable(activity, R.drawable.bg_sheet)
        setPadding(activity.dpInt(20f), activity.dpInt(12f), activity.dpInt(20f), activity.dpInt(24f))
    }
    val scroll = ScrollView(activity).apply {
        isFillViewport = false
        addView(
            container,
            ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT)
        )
    }
    dialog.setContentView(scroll)
    dialog.window?.apply {
        setBackgroundDrawable(ColorDrawable(Color.TRANSPARENT))
        setGravity(Gravity.BOTTOM)
        val dm = activity.resources.displayMetrics
        setLayout(ViewGroup.LayoutParams.MATCH_PARENT, (dm.heightPixels * heightFraction).toInt())
    }
    // Sheet 在独立 Window 中，期间暂停 Activity 防烧屏暗屏计时
    dialog.setOnShowListener {
        (activity as? MainActivity)?.onSheetVisibilityChanged(true)
    }
    dialog.setOnDismissListener {
        (activity as? MainActivity)?.onSheetVisibilityChanged(false)
    }
    // 顶部拖动条
    val handle = View(activity).apply {
        background = activity.roundedBg(palette.stroke, 3f)
    }
    container.addView(
        handle,
        LinearLayout.LayoutParams(activity.dpInt(38f), activity.dpInt(4f)).apply {
            gravity = Gravity.CENTER_HORIZONTAL
            bottomMargin = activity.dpInt(14f)
        }
    )
    return SheetHost(dialog, container, scroll)
}

internal fun sheetTitle(ctx: Context, palette: Palette, text: String): TextView =
    TextView(ctx).apply {
        this.text = text
        setTextColor(palette.textPrimary)
        setTextSize(TypedValue.COMPLEX_UNIT_SP, 17f)
        setTypeface(Typeface.create("sans-serif-medium", Typeface.BOLD))
        setPadding(0, ctx.dpInt(2f), 0, ctx.dpInt(8f))
    }

internal fun sheetHint(ctx: Context, palette: Palette, text: String): TextView =
    TextView(ctx).apply {
        this.text = text
        setTextColor(palette.textTertiary)
        setTextSize(TypedValue.COMPLEX_UNIT_SP, 11.5f)
        setLineSpacing(ctx.dp(2f), 1f)
    }

internal fun sheetLabel(ctx: Context, palette: Palette, text: String): TextView =
    TextView(ctx).apply {
        this.text = text
        setTextColor(palette.textSecondary)
        setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
    }

/** kind: normal | primary | danger */
internal fun sheetButton(ctx: Context, palette: Palette, text: String, kind: String = "normal"): TextView =
    TextView(ctx).apply {
        this.text = text
        gravity = Gravity.CENTER
        setTextSize(TypedValue.COMPLEX_UNIT_SP, 13.5f)
        setTypeface(Typeface.create("sans-serif-medium", Typeface.BOLD))
        minHeight = ctx.dpInt(46f)
        setPadding(ctx.dpInt(14f), ctx.dpInt(10f), ctx.dpInt(14f), ctx.dpInt(10f))
        when (kind) {
            "primary" -> {
                setTextColor(Color.WHITE)
                background = ctx.rippleBg(palette, palette.accent, 14f)
            }
            "danger" -> {
                setTextColor(palette.error)
                background = ctx.rippleBg(palette, palette.surfaceElevated, 14f, palette.error)
            }
            else -> {
                setTextColor(palette.textPrimary)
                background = ctx.rippleBg(palette, palette.surfaceElevated, 14f, palette.stroke)
            }
        }
        isClickable = true
        isFocusable = true
    }

internal fun sheetField(
    ctx: Context,
    palette: Palette,
    hint: String,
    inputType: Int,
    value: String = ""
): EditText = EditText(ctx).apply {
    this.hint = hint
    this.inputType = inputType
    setText(value)
    setTextColor(palette.textPrimary)
    setHintTextColor(palette.textTertiary)
    setTextSize(TypedValue.COMPLEX_UNIT_SP, 14f)
    setSingleLine(true)
    background = ContextCompat.getDrawable(ctx, R.drawable.bg_field)
    setPadding(ctx.dpInt(12f), ctx.dpInt(11f), ctx.dpInt(12f), ctx.dpInt(11f))
    minHeight = ctx.dpInt(46f)
}

internal fun sheetRow(ctx: Context, palette: Palette, label: String, hint: String? = null): LinearLayout =
    LinearLayout(ctx).apply {
        orientation = LinearLayout.VERTICAL
        addView(sheetLabel(ctx, palette, label))
        if (!hint.isNullOrBlank()) {
            addView(
                sheetHint(ctx, palette, hint),
                LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT
                ).apply { topMargin = ctx.dpInt(2f) }
            )
        }
    }

internal fun sheetSwitch(
    ctx: Context,
    palette: Palette,
    text: String,
    checked: Boolean,
    onChange: (Boolean) -> Unit
): LinearLayout = LinearLayout(ctx).apply {
    orientation = LinearLayout.HORIZONTAL
    gravity = Gravity.CENTER_VERTICAL
    val tv = TextView(ctx).apply {
        this.text = text
        setTextColor(palette.textPrimary)
        setTextSize(TypedValue.COMPLEX_UNIT_SP, 14f)
    }
    addView(tv, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
    val sw = SwitchCompat(ctx).apply {
        isChecked = checked
        setOnCheckedChangeListener { _, value -> onChange(value) }
    }
    addView(sw)
}

internal fun dpLine(ctx: Context, palette: Palette): View = View(ctx).apply {
    background = ctx.roundedBg(palette.stroke, 0.5f)
}
