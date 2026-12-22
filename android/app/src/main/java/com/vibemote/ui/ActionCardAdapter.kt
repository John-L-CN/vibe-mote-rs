package com.vibemote.ui

import android.animation.ObjectAnimator
import android.annotation.SuppressLint
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.RectF
import android.view.HapticFeedbackConstants
import android.view.LayoutInflater
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.view.animation.OvershootInterpolator
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.TextView
import androidx.recyclerview.widget.RecyclerView
import com.vibemote.R

/** 上区动态 Bento 动作卡：Ripple + 物理弹簧缩放（按下 0.96f 80ms，松手过冲回弹 140ms）+ 轻脆触觉反馈。 */
class ActionCardAdapter(
    private val context: android.content.Context,
    private val palette: Palette,
    private val onClick: (ActionButton) -> Unit,
    private val onLongClick: (ActionButton) -> Unit
) : RecyclerView.Adapter<ActionCardAdapter.Holder>() {

    private var items: List<ActionButton> = emptyList()

    @SuppressLint("NotifyDataSetChanged")
    fun submit(list: List<ActionButton>) {
        items = list
        notifyDataSetChanged()
    }

    class Holder(val view: View) : RecyclerView.ViewHolder(view) {
        val icon: ImageView = view.findViewById(R.id.actionIcon)
        val label: TextView = view.findViewById(R.id.actionLabel)
        val shortcut: TextView = view.findViewById(R.id.actionShortcut)
    }

    override fun getItemCount(): Int = items.size

    override fun onCreateViewHolder(parent: ViewGroup, viewType: Int): Holder {
        val v = LayoutInflater.from(parent.context).inflate(R.layout.item_action_card, parent, false)
        val m = context.dpInt(6f)
        val lp = v.layoutParams
        if (lp is ViewGroup.MarginLayoutParams) {
            lp.setMargins(m, m, m, m)
            v.layoutParams = lp
        } else {
            v.layoutParams = RecyclerView.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT
            ).apply { setMargins(m, m, m, m) }
        }
        return Holder(v)
    }

    override fun onBindViewHolder(holder: Holder, position: Int) {
        val action = items[position]
        holder.label.text = action.label
        holder.shortcut.text = action.shortcut
        holder.icon.setImageResource(iconFor(action.icon, action.shortcut, action.label))
        holder.icon.setColorFilter(palette.textPrimary)

        holder.view.setOnClickListener { v ->
            v.performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY)
            onClick(action)
        }
        holder.view.setOnLongClickListener { v ->
            v.performHapticFeedback(HapticFeedbackConstants.LONG_PRESS)
            onLongClick(action)
            true
        }
        holder.view.setOnTouchListener { v, ev ->
            when (ev.actionMasked) {
                MotionEvent.ACTION_DOWN -> {
                    v.animate().cancel()
                    v.animate().scaleX(0.96f).scaleY(0.96f).setDuration(80).start()
                }
                MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                    v.animate().cancel()
                    v.animate().scaleX(1f).scaleY(1f).setDuration(140)
                        .setInterpolator(OvershootInterpolator(2.2f)).start()
                }
            }
            false
        }
    }
}
