package com.vibemote.ui

import android.content.Context
import org.json.JSONArray
import org.json.JSONObject

/** 跨平台宏步骤（与 `vibemote_core::presets::MacroStep` 的 serde JSON 一一对应）。 */
data class MacroStep(
    val kind: String,
    val spec: String = "",
    val value: String = "",
    val delta: Int = 0,
    val ms: Int = 0
) {
    fun toJson(): JSONObject = when (kind) {
        "key" -> JSONObject().put("kind", "key").put("spec", spec)
        "text" -> JSONObject().put("kind", "text").put("value", value)
        "scroll" -> JSONObject().put("kind", "scroll").put("delta", delta)
        "delay" -> JSONObject().put("kind", "delay").put("ms", ms)
        else -> JSONObject().put("kind", kind)
    }

    companion object {
        fun fromJson(o: JSONObject): MacroStep = MacroStep(
            kind = o.optString("kind"),
            spec = o.optString("spec"),
            value = o.optString("value"),
            delta = o.optInt("delta"),
            ms = o.optInt("ms")
        )

        fun listFromJson(arr: JSONArray?): List<MacroStep> {
            if (arr == null) return emptyList()
            val out = ArrayList<MacroStep>(arr.length())
            for (i in 0 until arr.length()) {
                arr.optJSONObject(i)?.let { out.add(fromJson(it)) }
            }
            return out
        }

        fun listToJson(list: List<MacroStep>): JSONArray {
            val arr = JSONArray()
            for (s in list) arr.put(s.toJson())
            return arr
        }
    }
}

/** 动作卡（与 `vibemote_core::presets::ActionButton` 对应）。 */
data class ActionButton(
    val id: String,
    val label: String,
    val shortcut: String,
    val steps: List<MacroStep>,
    val hidFallback: String? = null,
    val icon: String? = null
) {
    fun stepsJson(): String = MacroStep.listToJson(steps).toString()

    fun toJson(): JSONObject = JSONObject()
        .put("id", id)
        .put("label", label)
        .put("shortcut", shortcut)
        .put("steps", MacroStep.listToJson(steps))
        .put("hid_fallback", hidFallback ?: JSONObject.NULL)
        .put("icon", icon ?: JSONObject.NULL)

    companion object {
        fun fromJson(o: JSONObject): ActionButton = ActionButton(
            id = o.optString("id"),
            label = o.optString("label"),
            shortcut = o.optString("shortcut"),
            steps = MacroStep.listFromJson(o.optJSONArray("steps")),
            hidFallback = if (o.isNull("hid_fallback")) null
            else o.optString("hid_fallback").takeIf { it.isNotEmpty() },
            icon = if (o.isNull("icon")) null
            else o.optString("icon").takeIf { it.isNotEmpty() }
        )

        fun listFromJson(arr: JSONArray?): List<ActionButton> {
            if (arr == null) return emptyList()
            val out = ArrayList<ActionButton>(arr.length())
            for (i in 0 until arr.length()) {
                arr.optJSONObject(i)?.let { out.add(fromJson(it)) }
            }
            return out
        }
    }
}

/** Agent 预设模板（与 `vibemote_core::presets::AgentPreset` 对应）。 */
data class AgentPreset(
    val id: String,
    val name: String,
    val description: String,
    val matchProcesses: List<String>,
    val matchTitleKeywords: List<String>,
    val contextActions: MutableList<ActionButton>
) {
    companion object {
        fun fromJson(o: JSONObject): AgentPreset {
            fun strList(key: String): List<String> {
                val arr = o.optJSONArray(key) ?: return emptyList()
                val out = ArrayList<String>(arr.length())
                for (i in 0 until arr.length()) {
                    arr.optString(i).takeIf { it.isNotEmpty() }?.let { out.add(it) }
                }
                return out
            }
            return AgentPreset(
                id = o.optString("id"),
                name = o.optString("name").ifEmpty { o.optString("id") },
                description = o.optString("description"),
                matchProcesses = strList("match_processes"),
                matchTitleKeywords = strList("match_title_keywords"),
                contextActions = ActionButton.listFromJson(o.optJSONArray("context_actions"))
                    .toMutableList()
            )
        }

        fun listFromJson(arr: JSONArray?): MutableList<AgentPreset> {
            val out = ArrayList<AgentPreset>()
            if (arr == null) return out
            for (i in 0 until arr.length()) {
                val o = arr.optJSONObject(i) ?: continue
                val p = fromJson(o)
                if (p.id.isNotEmpty()) out.add(p)
            }
            return out
        }

        fun parseList(raw: String): MutableList<AgentPreset> = try {
            listFromJson(JSONArray(raw))
        } catch (_: Throwable) {
            ArrayList()
        }
    }
}

/** 下区固定肌肉记忆动作（Welcome 未下发 fixed_actions 时的本地兜底）。 */
val DEFAULT_FIXED_ACTIONS: List<ActionButton> = listOf(
    ActionButton(
        "send", "发送", "Enter",
        listOf(MacroStep(kind = "key", spec = "ENTER")), null, "send"
    ),
    ActionButton(
        "stop", "停止", "Esc",
        listOf(MacroStep(kind = "key", spec = "ESC")), null, "stop"
    ),
    ActionButton(
        "undo", "撤销", "Ctrl+Z",
        listOf(MacroStep(kind = "key", spec = "CTRL+Z")), null, "undo"
    ),
    ActionButton(
        "switch", "切窗", "Alt+Tab",
        listOf(MacroStep(kind = "key", spec = "ALT+TAB")), null, "switch"
    )
)

/** 手机本地持久化的动作编辑（蓝牙模式下不连 PC 时也能保留自定义；WiFi 模式作离线缓存）。 */
object LocalOverrides {
    private const val PREFS = "vibemote_overrides"

    fun apply(context: Context, presets: MutableList<AgentPreset>): MutableList<AgentPreset> {
        val sp = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        for (i in presets.indices) {
            val p = presets[i]
            val actions = p.contextActions.map { a ->
                val raw = sp.getString("${p.id}/${a.id}", null) ?: return@map a
                try {
                    ActionButton.fromJson(JSONObject(raw))
                } catch (_: Throwable) {
                    a
                }
            }.toMutableList()
            presets[i] = p.copy(contextActions = actions)
        }
        return presets
    }

    fun save(context: Context, presetId: String, action: ActionButton) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
            .putString("$presetId/${action.id}", action.toJson().toString())
            .apply()
    }
}
