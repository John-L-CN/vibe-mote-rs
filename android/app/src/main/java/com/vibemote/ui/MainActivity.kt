package com.vibemote.ui

import android.Manifest
import android.animation.ObjectAnimator
import android.animation.ValueAnimator
import android.annotation.SuppressLint
import android.app.Activity
import android.app.AppOpsManager
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.SharedPreferences
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.graphics.Color
import android.graphics.drawable.GradientDrawable
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.VibrationEffect
import android.os.Vibrator
import android.provider.Settings
import android.text.InputType
import android.util.TypedValue
import android.view.Gravity
import android.view.HapticFeedbackConstants
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.ImageButton
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.TextView
import android.widget.Toast
import androidx.annotation.RequiresApi
import androidx.appcompat.app.AlertDialog
import androidx.appcompat.app.AppCompatActivity
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import androidx.recyclerview.widget.GridLayoutManager
import androidx.recyclerview.widget.RecyclerView
import com.vibemote.R
import com.vibemote.bridge.RustCallback
import com.vibemote.bridge.RustCore
import com.vibemote.service.ConnectionService
import com.vibemote.transport.BtSppTransport
import com.vibemote.transport.ConnectionPrefs
import com.vibemote.transport.RemoteTransport
import com.vibemote.transport.WifiUsbTransport
import org.json.JSONObject

/**
 * 唯一 Activity：Apple HIG 极简四区主界面（灵动胶囊 / 实时字幕 / Bento 矩阵 + 滚轮条 / 悬浮语音主场），
 * 手机经 WiFi / USB / 蓝牙 SPP 统一连入同一套 PC 服务端，全功能一致。
 */
class MainActivity : AppCompatActivity(), RustCallback {
    companion object {
        private const val REQ_AUDIO = 101

        private const val REQ_BT = 102
        private const val PREFS = "vibemote_settings"
    }

    private lateinit var prefs: SharedPreferences
    private lateinit var palette: Palette
    private var lightTheme = false
    private var keepScreenOn = true
    private var idleDimEnabled = true
    private var voiceMode = "hold"
    private var volumePttEnabled = false

    // ---- v0.4.0 触控 / 滚轮 / Agent 偏好 ----
    private var naturalScroll = true
    private var scrollSensitivity = 1.0f
    private var cursorSpeed = 1.2f
    private var showSideScrollStrip = true
    private var agentAttentionWake = true

    private data class AgentQuickActionUi(
        val label: String,
        val spec: String,
        val tone: String
    )

    private data class AgentStatusUi(
        val agent: String,
        val state: String,
        val title: String,
        val summary: String,
        val tool: String,
        val needsAttention: Boolean,
        val quickActions: List<AgentQuickActionUi>,
        val updatedAtMs: Long
    )

    // ---- 视图 ----
    private lateinit var statusDot: View
    private lateinit var modeLabel: TextView
    private lateinit var rttLabel: TextView
    private lateinit var presetChip: TextView
    private lateinit var settingsBtn: ImageButton
    private lateinit var subtitleCard: LinearLayout
    private lateinit var subtitleLabel: TextView
    private lateinit var subtitleText: TextView
    private lateinit var subtitleHint: TextView
    private lateinit var actionGrid: RecyclerView
    private lateinit var fixedRow: LinearLayout
    private lateinit var voiceDeck: VoiceDeckView
    private lateinit var scrollStrip: ScrollStripView
    private lateinit var viewSegment: SegmentedPillView
    private lateinit var centerHost: FrameLayout
    private lateinit var utilityPanel: UtilityPanelView
    private lateinit var trackpad: TrackpadView
    private lateinit var agentDot: View
    private lateinit var agentStateBadge: TextView
    private lateinit var agentTitle: TextView
    private lateinit var agentToolChip: TextView
    private lateinit var agentSummary: TextView
    private lateinit var agentQuickRow: LinearLayout
    private lateinit var agentHeader: LinearLayout
    private lateinit var agentSummaryRow: LinearLayout
    private var currentTab = 0
    private var adapter: ActionCardAdapter? = null
    private var idleDimmer: IdleDimmer? = null

    // ---- 状态 ----
    private var presets: MutableList<AgentPreset> = mutableListOf()
    private var fixedActions: List<ActionButton> = DEFAULT_FIXED_ACTIONS
    private var activePresetId = "cursor"
    private var autoFollow = true
    private var lockedPreset = false
    private var transportLabel = "WiFi"
    private var connectedState = "disconnected"
    private var hostLabel = ""
    private var rttMs = 0
    private var connectedWifiUsb = false
    private var voiceActive = false
    private var lastFinalText = ""
    private var lastVoiceUiState = VoiceDeckView.State.Idle
    private var pendingStartVoice = false
    private var pendingBtAddress: String? = null
    private var pendingBtPin: String = ""
    private var pendingBtName: String = ""
    private var serviceStarted = false

    // ---- Agent 状态卡 ----
    private var agentStatus: AgentStatusUi? = null
    private var lastAgentAttentionSig = ""
    private var voiceFinishedAt = 0L
    private val uiHandler = Handler(Looper.getMainLooper())
    private var voiceReturnRunnable: Runnable? = null
    private var agentPulse: ObjectAnimator? = null

    private var transport: RemoteTransport? = null
    private var wifiTransport: WifiUsbTransport? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        prefs = getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        lightTheme = prefs.getBoolean("light_theme", false)
        keepScreenOn = prefs.getBoolean("keep_screen_on", true)
        idleDimEnabled = prefs.getBoolean("idle_dim", true)
        val savedVoiceMode = prefs.getString("voice_mode", "hold") ?: "hold"
        if (savedVoiceMode == "volume") {
            // 旧版「音量键 PTT」为互斥模式；迁移为独立开关 + 默认按住说话，可与触摸方式共存
            voiceMode = "hold"
            volumePttEnabled = true
            prefs.edit().putString("voice_mode", "hold").putBoolean("volume_ptt", true).apply()
        } else {
            voiceMode = if (savedVoiceMode == "tap") "tap" else "hold"
            volumePttEnabled = prefs.getBoolean("volume_ptt", false)
        }
        naturalScroll = ConnectionPrefs.naturalScroll(this)
        scrollSensitivity = ConnectionPrefs.scrollSensitivity(this)
        cursorSpeed = ConnectionPrefs.cursorSpeed(this)
        showSideScrollStrip = ConnectionPrefs.showSideScrollStrip(this)
        agentAttentionWake = ConnectionPrefs.agentAttentionWake(this)
        setTheme(if (lightTheme) R.style.Theme_VibeMote_CeramicLight else R.style.Theme_VibeMote_DeepSpace)
        super.onCreate(savedInstanceState)
        palette = Palette.from(this)
        window.statusBarColor = palette.background
        window.navigationBarColor = palette.background
        // 先加载内置预设（Rust .so 提供 JSON），再绑定界面
        loadInitialPresets()
        bindUi()
        try {
            RustCore.init(this)
        } catch (t: Throwable) {
            toast("核心库加载失败：${t.message}")
        }
        // 主题切换 / 重建后：若上次有连接参数且权限允许，自动重连（连接关键路径）
        autoReconnectIfNeeded()
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        bindUi()
    }

    private fun loadInitialPresets() {
        val builtin = try {
            AgentPreset.parseList(RustCore.nativeGetBuiltinPresetsJson())
        } catch (_: Throwable) {
            mutableListOf()
        }
        presets = if (builtin.isNotEmpty()) {
            LocalOverrides.apply(this, builtin)
        } else {
            mutableListOf()
        }
        val savedActive = prefs.getString("mobile_active_preset", null)
        if (!savedActive.isNullOrBlank()) activePresetId = savedActive
        if (presets.isNotEmpty() && presets.none { it.id == activePresetId }) {
            activePresetId = presets.first().id
        }
        fixedActions = DEFAULT_FIXED_ACTIONS
    }

    private fun bindUi() {
        setContentView(R.layout.activity_main)
        palette = Palette.from(this)
        statusDot = findViewById(R.id.statusDot)
        modeLabel = findViewById(R.id.modeLabel)
        rttLabel = findViewById(R.id.rttLabel)
        presetChip = findViewById(R.id.presetChip)
        settingsBtn = findViewById(R.id.settingsBtn)
        subtitleCard = findViewById(R.id.subtitleCard)
        subtitleLabel = findViewById(R.id.subtitleLabel)
        subtitleText = findViewById(R.id.subtitleText)
        subtitleHint = findViewById(R.id.subtitleHint)
        actionGrid = findViewById(R.id.actionGrid)
        fixedRow = findViewById(R.id.fixedRow)
        voiceDeck = findViewById(R.id.voiceDeck)
        scrollStrip = findViewById(R.id.scrollStrip)
        viewSegment = findViewById(R.id.viewSegment)
        centerHost = findViewById(R.id.centerHost)
        utilityPanel = findViewById(R.id.utilityPanel)
        trackpad = findViewById(R.id.trackpad)
        buildAgentCard()
        setupInteractionViews()
        viewSegment.setSelected(currentTab, notify = false)
        applyTabVisibility()

        adapter = ActionCardAdapter(
            this, palette,
            onClick = { action -> handleActionTrigger(action) },
            onLongClick = { action -> showEditActionSheet(action) }
        )
        actionGrid.layoutManager = GridLayoutManager(this, resources.getInteger(R.integer.bento_columns))
        actionGrid.adapter = adapter

        renderFixedRow()
        renderPreset()

        presetChip.setOnClickListener { showPresetSheet() }
        settingsBtn.setOnClickListener { showSettingsSheet() }
        // 设置图标 VectorDrawable 为白色描边，浅色主题下需按主文字色重新着色
        settingsBtn.setColorFilter(palette.textPrimary)
        modeLabel.setOnClickListener { openConnectSheet(0) }
        rttLabel.setOnClickListener { openConnectSheet(0) }
        statusDot.setOnClickListener { openConnectSheet(0) }
        subtitleCard.setOnClickListener {
            if (isVoiceCardVisible()) copyLastText()
        }

        voiceDeck.mode = voiceMode
        voiceDeck.state = lastVoiceUiState
        voiceDeck.listener = object : VoiceDeckView.Listener {
            override fun onHoldStart() {
                startVoiceFromUi()
            }

            override fun onHoldEnd(cancelled: Boolean) {
                stopVoiceFromUi(cancelled)
            }

            override fun onTap() {
                if (voiceActive) stopVoiceFromUi(false) else startVoiceFromUi()
            }
        }

        // 防烧屏暗屏覆盖层（挂在根 FrameLayout 最上层）
        val root = findViewById<ViewGroup>(R.id.root)
        idleDimmer = IdleDimmer(this, root, palette).also {
            it.setEnabled(keepScreenOn, idleDimEnabled)
            it.setStatus(statusSummary())
        }
        updateConnectionUi()
        refreshAgentCard()
    }

    // ============================================================ Agent 状态卡 / 三视图 / 触控

    private fun buildAgentCard() {
        agentHeader = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        agentDot = View(this).apply {
            layoutParams = LinearLayout.LayoutParams(dpInt(9f), dpInt(9f))
            background = GradientDrawable().apply {
                shape = GradientDrawable.OVAL
                setColor(palette.textTertiary)
            }
        }
        agentStateBadge = TextView(this).apply {
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 10.5f)
            setPadding(dpInt(8f), dpInt(3f), dpInt(8f), dpInt(3f))
            setTextColor(palette.textPrimary)
            background = roundedBg(palette.surfaceElevated, 10f, palette.stroke)
        }
        agentTitle = TextView(this).apply {
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 13f)
            setTypeface(android.graphics.Typeface.create("sans-serif-medium", android.graphics.Typeface.BOLD))
            setTextColor(palette.textPrimary)
            maxLines = 1
            ellipsize = android.text.TextUtils.TruncateAt.END
            setPadding(dpInt(8f), 0, 0, 0)
        }
        agentHeader.addView(agentDot)
        agentHeader.addView(agentStateBadge, LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT
        ).apply { marginStart = dpInt(7f) })
        agentHeader.addView(agentTitle, LinearLayout.LayoutParams(
            0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f
        ))
        subtitleCard.addView(agentHeader, LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT
        ).apply { topMargin = dpInt(2f) })

        agentSummaryRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        agentToolChip = TextView(this).apply {
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 10f)
            setTextColor(palette.accent)
            setPadding(dpInt(7f), dpInt(2f), dpInt(7f), dpInt(2f))
            background = roundedBg(palette.surfaceElevated, 8f, null)
            visibility = View.GONE
        }
        agentSummary = TextView(this).apply {
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 13.5f)
            setTextColor(palette.textSecondary)
            maxLines = 2
            ellipsize = android.text.TextUtils.TruncateAt.END
            setLineSpacing(dp(1f), 1f)
        }
        agentSummaryRow.addView(agentToolChip)
        agentSummaryRow.addView(agentSummary, LinearLayout.LayoutParams(
            0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f
        ).apply { marginStart = dpInt(5f) })
        subtitleCard.addView(agentSummaryRow, LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT
        ).apply { topMargin = dpInt(6f) })

        agentQuickRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            visibility = View.GONE
        }
        subtitleCard.addView(agentQuickRow, LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT
        ).apply { topMargin = dpInt(8f) })
    }

    private fun setupInteractionViews() {
        scrollStrip.sensitivity = scrollSensitivity
        scrollStrip.onScroll = { raw -> sendScrollRaw(raw) }
        trackpad.scrollSensitivity = scrollSensitivity
        trackpad.cursorSpeed = cursorSpeed
        trackpad.onMouseMove = { dx, dy -> withConnectedTransport { it.sendMouseMove(dx, dy) } }
        trackpad.onMouseButton = { button, down ->
            withConnectedTransport { it.sendMouseButton(button, down) }
        }
        trackpad.onMouseClick = { button, double ->
            withConnectedTransport { it.sendMouseClick(button, double) }
        }
        trackpad.onScroll = { raw -> sendScrollRaw(raw) }
        utilityPanel.onKey = { spec -> sendKey(spec) }
        utilityPanel.onTypeTextClick = { showTypeTextDialog() }
        viewSegment.onSelect = { tab -> switchTab(tab) }
    }

    private fun switchTab(tab: Int) {
        if (tab == currentTab) return
        currentTab = tab.coerceIn(0, 2)
        applyTabVisibility()
    }

    private fun applyTabVisibility() {
        if (!::actionGrid.isInitialized) return
        actionGrid.visibility = if (currentTab == 0) View.VISIBLE else View.GONE
        trackpad.visibility = if (currentTab == 1) View.VISIBLE else View.GONE
        utilityPanel.visibility = if (currentTab == 2) View.VISIBLE else View.GONE

        val showStrip = showSideScrollStrip
        scrollStrip.visibility = if (showStrip) View.VISIBLE else View.GONE
        (actionGrid.layoutParams as? ViewGroup.MarginLayoutParams)?.let {
            it.marginEnd = dpInt(if (showStrip) 40f else 10f)
            actionGrid.layoutParams = it
        }
        (utilityPanel.layoutParams as? ViewGroup.MarginLayoutParams)?.let {
            it.marginEnd = dpInt(if (showStrip) 38f else 4f)
            utilityPanel.layoutParams = it
        }
        (trackpad.layoutParams as? ViewGroup.MarginLayoutParams)?.let {
            it.marginEnd = dpInt(if (showStrip) 40f else 16f)
            trackpad.layoutParams = it
        }
    }

    /**
     * 统一滚动方向（指令 / 触控板 / 工具三个标签页共用）：
     * raw +1 = 手指上滑。开启自然滚动时与拖动/滚轮上滚同向（delta = +raw）；
     * 关闭时反向（delta = -raw）。
     */
    private fun sendScrollRaw(raw: Int) {
        if (raw == 0) return
        val delta = if (naturalScroll) raw else -raw
        withConnectedTransport { it.sendScroll(delta) }
    }

    private fun sendKey(spec: String) {
        if (spec.isBlank()) return
        withConnectedTransport { it.sendKey(spec) }
    }

    private fun withConnectedTransport(block: (RemoteTransport) -> Unit) {
        val t = transport
        if (t == null || !connectedWifiUsb) {
            toast("请先连接电脑（点顶部状态）")
            return
        }
        block(t)
    }

    private fun showTypeTextDialog() {
        val input = EditText(this).apply {
            hint = "输入任意中文 / 英文文本"
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_MULTI_LINE
            maxLines = 4
            setTextColor(palette.textPrimary)
            setHintTextColor(palette.textTertiary)
            setPadding(dpInt(14f), dpInt(12f), dpInt(14f), dpInt(12f))
            background = roundedBg(palette.surfaceElevated, 12f, palette.stroke)
        }
        val dialog = AlertDialog.Builder(this)
            .setTitle("键入文本到电脑")
            .setView(input)
            .setNegativeButton("取消", null)
            .setNeutralButton("发送并回车") { _, _ ->
                val text = input.text.toString()
                if (text.isNotEmpty()) {
                    withConnectedTransport {
                        it.sendTypeText(text)
                        it.sendKey("ENTER")
                    }
                }
            }
            .setPositiveButton("发送文本") { _, _ ->
                val text = input.text.toString()
                if (text.isNotEmpty()) withConnectedTransport { it.sendTypeText(text) }
            }
            .create()
        dialog.show()
    }

    private fun scheduleVoiceReturn() {
        voiceReturnRunnable?.let { uiHandler.removeCallbacks(it) }
        val r = Runnable {
            if (!voiceActive && lastVoiceUiState == VoiceDeckView.State.Idle) {
                refreshAgentCard()
            }
        }
        voiceReturnRunnable = r
        uiHandler.postDelayed(r, 3100L)
    }

    private fun isVoiceCardVisible(): Boolean {
        if (lastVoiceUiState != VoiceDeckView.State.Idle) return true
        return voiceFinishedAt > 0L && System.currentTimeMillis() - voiceFinishedAt < 3000L
    }

    private fun agentStateColor(state: String): Int = when (state) {
        "thinking" -> 0xFF0A84FF.toInt()
        "tool_use" -> 0xFF64D2FF.toInt()
        "waiting_approval" -> 0xFFFF9F0A.toInt()
        "done" -> 0xFF30D158.toInt()
        "error" -> 0xFFFF453A.toInt()
        else -> palette.textTertiary
    }

    private fun agentStateLabel(state: String): String = when (state) {
        "thinking" -> "思考中"
        "tool_use" -> "调用工具"
        "waiting_approval" -> "等待确认"
        "done" -> "已完成"
        "error" -> "异常"
        else -> "待命"
    }

    private fun prettySpec(spec: String): String {
        val s = spec.trim()
        if (s.startsWith("TEXT:", ignoreCase = true)) return s.substring(5)
        return s
    }

    private fun startAgentPulse(state: String) {
        agentPulse?.cancel()
        agentDot.alpha = 1f
        if (state != "thinking" && state != "tool_use" && state != "waiting_approval") return
        agentPulse = ObjectAnimator.ofFloat(agentDot, "alpha", 1f, 0.35f).apply {
            duration = 650
            repeatCount = ValueAnimator.INFINITE
            repeatMode = ValueAnimator.REVERSE
            start()
        }
    }

    private fun refreshAgentCard() {
        if (!::agentHeader.isInitialized) return
        val voiceVisible = isVoiceCardVisible()
        val st = agentStatus
        if (voiceVisible || st == null) {
            subtitleLabel.visibility = View.VISIBLE
            subtitleText.visibility = View.VISIBLE
            subtitleHint.visibility = View.VISIBLE
            agentHeader.visibility = View.GONE
            agentSummaryRow.visibility = View.GONE
            agentQuickRow.visibility = View.GONE
            agentPulse?.cancel()
            return
        }
        subtitleLabel.visibility = View.GONE
        subtitleText.visibility = View.GONE
        subtitleHint.visibility = View.GONE
        agentHeader.visibility = View.VISIBLE
        agentSummaryRow.visibility = View.VISIBLE

        val color = agentStateColor(st.state)
        (agentDot.background as? GradientDrawable)?.let { it.setColor(color) }
        agentStateBadge.text = agentStateLabel(st.state)
        agentStateBadge.setTextColor(color)
        agentStateBadge.background = roundedBg(Color.argb(28, Color.red(color), Color.green(color), Color.blue(color)), 10f, color)
        agentTitle.text = st.title.ifBlank { "Agent" }
        if (st.tool.isNotBlank()) {
            agentToolChip.visibility = View.VISIBLE
            agentToolChip.text = st.tool
        } else {
            agentToolChip.visibility = View.GONE
        }
        agentSummary.text = st.summary.ifBlank { agentStateLabel(st.state) }
        startAgentPulse(st.state)

        val attention = st.state == "waiting_approval" || st.needsAttention
        subtitleCard.background = if (attention) {
            roundedBg(palette.surface, 16f, palette.polishing, 1.2f)
        } else {
            ContextCompat.getDrawable(this, R.drawable.bg_card)
        }

        agentQuickRow.removeAllViews()
        if (st.quickActions.isEmpty()) {
            agentQuickRow.visibility = View.GONE
        } else {
            agentQuickRow.visibility = View.VISIBLE
            st.quickActions.take(3).forEachIndexed { index, qa ->
                val toneColor = when (qa.tone) {
                    "accent" -> palette.accent
                    "danger" -> palette.error
                    else -> palette.textSecondary
                }
                val label = buildString {
                    append(qa.label.ifBlank { prettySpec(qa.spec) })
                    val specText = prettySpec(qa.spec)
                    if (specText.isNotBlank() && !qa.label.contains(specText, ignoreCase = true)) {
                        append(" ")
                        append(specText)
                    }
                }
                val btn = TextView(this).apply {
                    text = label
                    gravity = Gravity.CENTER
                    maxLines = 1
                    ellipsize = android.text.TextUtils.TruncateAt.END
                    setTextSize(TypedValue.COMPLEX_UNIT_SP, 11.5f)
                    setTypeface(android.graphics.Typeface.create("sans-serif-medium", android.graphics.Typeface.BOLD))
                    setTextColor(toneColor)
                    setPadding(dpInt(8f), dpInt(6f), dpInt(8f), dpInt(6f))
                    background = rippleBg(palette, palette.surfaceElevated, 12f, toneColor)
                    isClickable = true
                    isFocusable = true
                    setOnClickListener { v ->
                        v.performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY)
                        sendKey(qa.spec)
                    }
                }
                agentQuickRow.addView(btn, LinearLayout.LayoutParams(
                    0, dpInt(34f), 1f
                ).apply {
                    marginStart = dpInt(if (index == 0) 0f else 3f)
                    marginEnd = dpInt(if (index == st.quickActions.take(3).lastIndex) 0f else 3f)
                })
            }
        }
    }

    private fun parseAgentStatus(obj: JSONObject): AgentStatusUi {
        val actions = mutableListOf<AgentQuickActionUi>()
        val arr = obj.optJSONArray("quick_actions")
        if (arr != null) {
            for (i in 0 until arr.length()) {
                val a = arr.optJSONObject(i) ?: continue
                val label = a.optString("label")
                val spec = a.optString("spec")
                if (label.isNotBlank() || spec.isNotBlank()) {
                    actions.add(AgentQuickActionUi(label, spec, a.optString("tone", "neutral")))
                }
            }
        }
        val state = obj.optString("state", "idle").ifBlank { "idle" }
        val needs = obj.optBoolean("needs_attention", false) || state == "waiting_approval"
        return AgentStatusUi(
            agent = obj.optString("agent", "custom"),
            state = state,
            title = obj.optString("title").ifBlank { "Agent" },
            summary = obj.optString("summary"),
            tool = if (obj.isNull("tool")) "" else obj.optString("tool"),
            needsAttention = needs,
            quickActions = actions,
            updatedAtMs = obj.optLong("updated_at_ms", 0L)
        )
    }

    private fun handleAgentStatus(obj: JSONObject) {
        val st = parseAgentStatus(obj)
        agentStatus = st
        val sig = listOf(st.state, st.needsAttention, st.title, st.summary, st.tool).joinToString("|")
        if (st.needsAttention || st.state == "waiting_approval") {
            if (sig != lastAgentAttentionSig) {
                lastAgentAttentionSig = sig
                if (agentAttentionWake) triggerAgentAttention()
            }
        } else {
            lastAgentAttentionSig = ""
        }
        refreshAgentCard()
    }

    @SuppressLint("MissingPermission")
    private fun triggerAgentAttention() {
        val vib = getSystemService(Context.VIBRATOR_SERVICE) as? Vibrator
        if (vib != null) {
            try {
                val pattern = longArrayOf(0L, 45L, 90L, 55L)
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                    vib.vibrate(VibrationEffect.createWaveform(pattern, -1))
                } else {
                    vib.vibrate(pattern, -1)
                }
            } catch (_: Throwable) {
            }
        }
        if (idleDimmer?.isDimmed == true) {
            idleDimmer?.wakeFor(5000L)
        }
    }

    private fun autoReconnectIfNeeded() {
        val saved = ConnectionPrefs.load(this) ?: return
        when (saved.mode) {
            ConnectionPrefs.MODE_WIFI_USB -> {
                val token = ConnectionPrefs.token(this)
                if (token.isNotEmpty() || saved.pin.isNotEmpty()) {
                    connectWifiInternal(
                        saved.host, saved.port, saved.pin, saved.isUsb,
                        silent = true, preferToken = true
                    )
                }
            }
            ConnectionPrefs.MODE_BT_SPP -> {
                if (hasBtPermission()) {
                    connectBluetoothSppNow(
                        saved.btAddress, saved.pin, saved.btName,
                        silent = true, preferToken = true
                    )
                } else {
                    pendingBtAddress = saved.btAddress
                    pendingBtPin = saved.pin
                    pendingBtName = saved.btName
                    requestBtPermissionRaw()
                }
            }
        }
    }

    /** Android 12+ 运行时申请 BLUETOOTH_CONNECT（读取已配对电脑 / 建立 SPP 连接）。 */
    private fun requestBtPermissionRaw() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) return
        ActivityCompat.requestPermissions(
            this,
            arrayOf(Manifest.permission.BLUETOOTH_CONNECT),
            REQ_BT
        )
    }

    /** 供 ConnectSheet 查询蓝牙权限状态。 */
    fun btPermissionGranted(): Boolean = hasBtPermission()

    /** 供 ConnectSheet 的「授予蓝牙权限」按钮调用。 */
    fun requestBtPermissionForSheet() {
        pendingBtAddress = null
        pendingBtPin = ""
        pendingBtName = ""
        requestBtPermissionRaw()
    }

    // ============================================================ 预设 / 动作

    private fun currentPreset(): AgentPreset? =
        presets.firstOrNull { it.id == activePresetId } ?: presets.firstOrNull()

    private fun renderPreset() {
        val p = currentPreset()
        presetChip.text = p?.name ?: "模板"
        adapter?.submit(p?.contextActions ?: emptyList())
    }

    private fun renderFixedRow() {
        if (!::fixedRow.isInitialized) return
        fixedRow.removeAllViews()
        val list = fixedActions.ifEmpty { DEFAULT_FIXED_ACTIONS }
        for ((i, action) in list.withIndex()) {
            val tv = TextView(this).apply {
                text = "${action.label}\n${action.shortcut}"
                gravity = Gravity.CENTER
                setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
                setTextColor(palette.textPrimary)
                setLineSpacing(dp(2f), 1f)
                background = ContextCompat.getDrawable(this@MainActivity, R.drawable.bg_card_ripple)
                setPadding(dpInt(2f), dpInt(8f), dpInt(2f), dpInt(8f))
                isClickable = true
                isFocusable = true
                setOnClickListener { v ->
                    v.performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY)
                    handleActionTrigger(action)
                }
            }
            val lp = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f).apply {
                marginStart = dpInt(if (i == 0) 0f else 3f)
                marginEnd = dpInt(if (i == list.lastIndex) 0f else 3f)
            }
            fixedRow.addView(tv, lp)
        }
    }

    private fun handleActionTrigger(action: ActionButton) {
        val t = transport
        if (t == null || !connectedWifiUsb) {
            toast("尚未连接电脑（${connectionStateText()}）")
            return
        }
        t.triggerAction(activePresetId, action.id, action.stepsJson())
    }

    private fun showEditActionSheet(action: ActionButton) {
        val presetId = activePresetId
        EditActionSheet(this, palette, presetId, action) { pid, updated ->
            val p = presets.firstOrNull { it.id == pid }
            val idx = p?.contextActions?.indexOfFirst { it.id == updated.id } ?: -1
            if (p != null && idx >= 0) {
                p.contextActions[idx] = updated
                LocalOverrides.save(this, pid, updated)
                renderPreset()
                if (connectedWifiUsb) {
                    try {
                        transport?.updateAction(pid, updated.toJson().toString())
                        toast("已同步到电脑：${updated.label}")
                    } catch (_: Throwable) {
                        toast("同步失败，已保存本地")
                    }
                } else {
                    toast("已保存本地；连接电脑后可重试同步")
                }
            }
        }.show()
    }

    private fun showPresetSheet() {
        if (presets.isEmpty()) {
            toast("预设尚未加载")
            return
        }
        PresetSheet(
            this, palette, presets, activePresetId, autoFollow,
            onSelect = { id -> selectPreset(id) },
            onAutoFollowChanged = { enabled -> setAutoFollow(enabled) }
        ).show()
    }

    private fun selectPreset(id: String) {
        if (presets.none { it.id == id }) return
        activePresetId = id
        lockedPreset = true
        prefs.edit().putString("mobile_active_preset", id).apply()
        renderPreset()
        val name = currentPreset()?.name ?: id
        if (connectedWifiUsb) {
            try {
                transport?.selectPreset(id, true)
                toast("已切换模板：$name（已锁定，手动选择后暂停自动跟随）")
            } catch (_: Throwable) {
                toast("切换失败")
            }
        } else {
            toast("已本地切换：$name（连接电脑后同步）")
        }
    }

    private fun setAutoFollow(enabled: Boolean) {
        autoFollow = enabled
        if (connectedWifiUsb) {
            try {
                transport?.setAutoFollow(enabled)
                lockedPreset = false
                toast("前景窗口自动跟随已${if (enabled) "开启" else "关闭"}")
            } catch (_: Throwable) {
            }
        } else {
            toast("未连接电脑，自动跟随将在下次连接后生效")
        }
    }

    private fun showSettingsSheet() {
        SettingsSheet(
            this, palette, lightTheme, keepScreenOn, idleDimEnabled, voiceMode, modeDescription(),
            onThemeChanged = { checked ->
                lightTheme = checked
                prefs.edit().putBoolean("light_theme", checked).apply()
                recreate()
            },
            onKeepScreenOnChanged = { checked ->
                keepScreenOn = checked
                prefs.edit().putBoolean("keep_screen_on", checked).apply()
                applyKeepScreenOn()
                idleDimmer?.setEnabled(keepScreenOn, idleDimEnabled)
            },
            onIdleDimChanged = { checked ->
                idleDimEnabled = checked
                prefs.edit().putBoolean("idle_dim", checked).apply()
                idleDimmer?.setEnabled(keepScreenOn, idleDimEnabled)
            },
            onVoiceModeChanged = { mode ->
                voiceMode = if (mode == "tap") "tap" else "hold"
                prefs.edit().putString("voice_mode", voiceMode).apply()
                if (::voiceDeck.isInitialized) voiceDeck.mode = voiceMode
                toast("触摸语音方式：${voiceModeTitle(voiceMode)}")
            },
            volumePttEnabled = volumePttEnabled,
            onVolumePttChanged = { enabled ->
                volumePttEnabled = enabled
                prefs.edit().putBoolean("volume_ptt", enabled).apply()
                toast("音量键 PTT 已${if (enabled) "开启" else "关闭"}（与触摸方式共存）")
            },
            naturalScroll = naturalScroll,
            scrollSensitivity = scrollSensitivity,
            cursorSpeed = cursorSpeed,
            showSideScrollStrip = showSideScrollStrip,
            agentAttentionWake = agentAttentionWake,
            onNaturalScrollChanged = { checked ->
                naturalScroll = checked
                ConnectionPrefs.setNaturalScroll(this, checked)
                toast(
                    if (checked) "自然滚动已开启（手指上滑 → 页面上滚，指令 / 触控板 / 工具统一）"
                    else "自然滚动已关闭（反向滚动，指令 / 触控板 / 工具统一）"
                )
            },
            onScrollSensitivityChanged = { value ->
                scrollSensitivity = value
                ConnectionPrefs.setScrollSensitivity(this, value)
                if (::scrollStrip.isInitialized) scrollStrip.sensitivity = value
                if (::trackpad.isInitialized) trackpad.scrollSensitivity = value
            },
            onCursorSpeedChanged = { value ->
                cursorSpeed = value
                ConnectionPrefs.setCursorSpeed(this, value)
                if (::trackpad.isInitialized) trackpad.cursorSpeed = value
            },
            onShowSideScrollStripChanged = { checked ->
                showSideScrollStrip = checked
                ConnectionPrefs.setShowSideScrollStrip(this, checked)
                applyTabVisibility()
            },
            onAgentAttentionWakeChanged = { checked ->
                agentAttentionWake = checked
                ConnectionPrefs.setAgentAttentionWake(this, checked)
            }
        ).show()
    }

    private fun voiceModeTitle(mode: String): String = when (mode) {
        "tap" -> "轻点开始 / 再点结束"
        else -> "按住说话"
    }

    private fun applyKeepScreenOn() {
        if (keepScreenOn) {
            window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        } else {
            window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        }
    }

    // ============================================================ 连接与传输

    private fun openConnectSheet(tab: Int) {
        ConnectSheet(
            this, palette,
            onConnectWifi = { host, port, pin, isUsb ->
                connectWifiInternal(host, port, pin, isUsb, silent = false)
            },
            onConnectBt = { address, name, pin ->
                connectBluetoothSpp(address, pin, name)
            }
        ).show(tab)
    }

    private fun resetLocalVoiceUi() {
        voiceActive = false
        lastVoiceUiState = VoiceDeckView.State.Idle
        if (::voiceDeck.isInitialized) {
            voiceDeck.clearLock()
            voiceDeck.state = VoiceDeckView.State.Idle
        }
    }

    private fun connectWifiInternal(
        host: String,
        port: Int,
        pin: String,
        isUsb: Boolean,
        silent: Boolean,
        preferToken: Boolean = false
    ) {
        switchToWifiTransport(if (isUsb) "USB" else "WiFi")
        val t = wifiTransport ?: return
        val savedToken = ConnectionPrefs.token(this)
        val useSavedToken = savedToken.isNotEmpty() && (preferToken || pin.isBlank())
        val effectiveToken = if (useSavedToken) savedToken else ""
        val effectivePin = if (useSavedToken) "" else pin
        // 保存最近一次连接参数（手动输入过配对码时保留配对码，供 Token 失效后回退）
        ConnectionPrefs.saveWifiUsb(
            this, host, port,
            if (preferToken && pin.isNotBlank()) pin else effectivePin,
            isUsb
        )
        if (!silent) toast("正在连接 $host:$port …")
        connectedState = "connecting"
        hostLabel = if (isUsb) "USB 127.0.0.1" else host
        updateConnectionUi()
        t.connect(host, port, effectivePin, effectiveToken, Build.MODEL ?: "Android", isUsb)
    }

    private fun switchToWifiTransport(label: String) {
        val old = transport
        if (old is BtSppTransport) {
            try { old.disconnect() } catch (_: Throwable) {}
        }
        stopConnectionService()
        connectedWifiUsb = false
        transportLabel = label
        if (wifiTransport == null) {
            wifiTransport = WifiUsbTransport(
                label,
                { level ->
                    runOnUiThread {
                        if (::voiceDeck.isInitialized) voiceDeck.setLevel(level)
                    }
                },
                { err ->
                    runOnUiThread {
                        toast(err)
                        if (voiceActive) stopVoiceFromUi(true) else voiceDeck.clearLock()
                        maybeShowMicBlockedDialog()
                    }
                }
            )
        }
        transport = wifiTransport
        if (::voiceDeck.isInitialized) voiceDeck.mode = voiceMode
        updateConnectionUi()
        renderPreset()
    }

    private fun resolveBondedBt(address: String): Pair<String, String>? {
        val pairs = pairedBtDevices()
        if (pairs.isEmpty()) return null
        if (address.isBlank()) return pairs.first()
        return pairs.firstOrNull { it.second.equals(address, ignoreCase = true) }
    }

    private fun connectBluetoothSpp(address: String, pin: String, name: String) {
        if (!hasBtPermission()) {
            pendingBtAddress = address
            pendingBtPin = pin
            pendingBtName = name
            requestBtPermissionRaw()
            return
        }
        connectBluetoothSppNow(address, pin, name, silent = false, preferToken = false)
    }

    /** 蓝牙 SPP 连入同一 PC 服务端（Android 5.0+ 全系支持）。 */
    private fun connectBluetoothSppNow(
        address: String,
        pin: String,
        name: String,
        silent: Boolean,
        preferToken: Boolean
    ) {
        val target = resolveBondedBt(address)
        if (target == null) {
            if (!silent) toast("未找到已配对的电脑，请先在系统蓝牙中与电脑配对")
            connectedState = "disconnected"
            updateConnectionUi()
            return
        }
        val targetName = name.ifBlank { target.first }
        val targetAddress = target.second
        try { wifiTransport?.disconnect() } catch (_: Throwable) {}
        stopConnectionService()
        wifiTransport = null
        connectedWifiUsb = false
        resetLocalVoiceUi()
        val savedToken = ConnectionPrefs.token(this)
        val useToken = savedToken.isNotEmpty() && (preferToken || pin.isBlank())
        val effectiveToken = if (useToken) savedToken else ""
        val effectivePin = if (useToken) "" else pin
        ConnectionPrefs.saveBtSpp(
            this, targetName, targetAddress,
            if (preferToken && pin.isNotBlank()) pin else effectivePin
        )
        transportLabel = "蓝牙"
        connectedState = "connecting"
        hostLabel = targetName.ifBlank { targetAddress }
        updateConnectionUi()
        renderPreset()
        if (!silent) toast("正在通过蓝牙 SPP 连接 $targetName …")

        var btRef: BtSppTransport? = null
        val bt = BtSppTransport(this, object : BtSppTransport.Callback {
            override fun onConnectionChanged(state: String, host: String, rttMs: Int) {
                if (transport !== btRef) return
                handleTransportConnectionChanged(state, host, rttMs)
            }

            override fun onServerMessage(json: String) {
                if (transport !== btRef) return
                this@MainActivity.handleServerMessage(json)
            }

            override fun onLevel(level: Float) {
                if (transport !== btRef) return
                if (::voiceDeck.isInitialized) voiceDeck.setLevel(level)
            }

            override fun onMicError(message: String) {
                if (transport !== btRef) return
                toast(message)
                if (voiceActive) stopVoiceFromUi(true) else if (::voiceDeck.isInitialized) voiceDeck.clearLock()
                maybeShowMicBlockedDialog()
            }
        })
        btRef = bt
        transport = bt
        if (::voiceDeck.isInitialized) voiceDeck.mode = voiceMode
        bt.connect(targetAddress, targetName, effectivePin, effectiveToken)
    }

    private fun connectionStateText(): String = when (connectedState) {
        "connected" -> "已连接"
        "connecting" -> "连接中…"
        "reconnecting" -> "重连中…"
        "auth_failed" -> "配对失败"
        else -> "未连接"
    }

    private fun modeDescription(): String = when {
        connectedState == "connected" -> "$transportLabel 上位机（${hostLabel.ifBlank { "电脑" }}）"
        connectedState == "auth_failed" -> "配对失败"
        connectedState == "connecting" || connectedState == "reconnecting" -> "$transportLabel 连接中"
        else -> "未连接"
    }

    private fun statusSummary(): String = when {
        connectedState == "connected" -> "VibeMote · $transportLabel 已连接 · 轻触屏幕唤醒"
        else -> "VibeMote · ${connectionStateText()} · 轻触屏幕唤醒"
    }

    private fun updateConnectionUi() {
        if (!::modeLabel.isInitialized) return
        val connected = connectedState == "connected"
        val dotColor = when {
            connected -> palette.listening
            connectedState == "connecting" || connectedState == "reconnecting" -> palette.polishing
            connectedState == "auth_failed" -> palette.error
            else -> palette.textTertiary
        }
        statusDot.background = GradientDrawable().apply {
            shape = GradientDrawable.OVAL
            setColor(dotColor)
        }
        modeLabel.text = when {
            connected -> transportLabel
            connectedState == "connecting" -> "连接中"
            connectedState == "reconnecting" -> "重连中"
            connectedState == "auth_failed" -> "配对失败"
            else -> "未连接"
        }
        rttLabel.text = when {
            connectedState == "connected" -> "${rttMs.coerceAtLeast(0)} ms"
            connectedState == "connecting" -> "连接中…"
            connectedState == "reconnecting" -> "重连中…"
            connectedState == "auth_failed" -> "点击重连"
            else -> "点击连接"
        }
        if (lastVoiceUiState == VoiceDeckView.State.Idle) {
            subtitleHint.text = when {
                connectedState == "connected" -> "已连接 $transportLabel · ${hostLabel.ifBlank { "电脑" }}"
                connectedState == "connecting" || connectedState == "reconnecting" -> "正在连接 $hostLabel…"
                connectedState == "auth_failed" -> "配对码或令牌无效，点顶部状态重新连接"
                else -> "连接电脑后即可开始语音输入（点顶部状态）"
            }
        }
        presetChip.text = currentPreset()?.name ?: "模板"
        idleDimmer?.setStatus(statusSummary())
    }

    private fun startConnectionService() {
        if (serviceStarted) {
            updateConnectionServiceText()
            return
        }
        serviceStarted = true
        ConnectionService.start(
            this,
            "已连接 $transportLabel · ${hostLabel.ifBlank { "电脑" }} · 轻触返回控制台"
        )
    }

    private fun updateConnectionServiceText() {
        if (!serviceStarted) return
        ConnectionService.update(this, "已连接 $transportLabel · ${hostLabel.ifBlank { "电脑" }}")
    }

    private fun stopConnectionService() {
        if (serviceStarted) {
            serviceStarted = false
            ConnectionService.stop(this)
        }
    }

    // ============================================================ Rust 回调

    override fun onConnectionChanged(state: String, host: String, rttMs: Int) {
        // 已切到蓝牙 SPP 时忽略旧 WiFi/USB Rust 网络线程的迟到回调
        if (transport is BtSppTransport) return
        handleTransportConnectionChanged(state, host, rttMs)
    }

    private fun handleTransportConnectionChanged(state: String, host: String, rttMs: Int) {
        connectedState = state
        if (host.isNotBlank()) hostLabel = host
        this.rttMs = rttMs
        val wasConnected = connectedWifiUsb
        connectedWifiUsb = state == "connected"
        if (state != "connected" && voiceActive) {
            resetLocalVoiceUi()
        }
        if (connectedWifiUsb && !wasConnected) {
            startConnectionService()
            updateConnectionServiceText()
        }
        updateConnectionUi()
    }

    private fun jsonStr(obj: JSONObject, key: String, fallback: String = ""): String {
        if (obj.isNull(key)) return fallback
        return obj.optString(key, fallback)
    }

    override fun onServerMessage(json: String) {
        // Rust 同步 WS 客户端回调：当前已是蓝牙 SPP 时忽略旧连接的迟到消息
        if (transport is BtSppTransport) return
        handleServerMessage(json)
    }

    private fun handleServerMessage(json: String) {
        val obj = try {
            JSONObject(json)
        } catch (_: Throwable) {
            return
        }
        when (obj.optString("type")) {
            "welcome" -> {
                ConnectionPrefs.saveToken(this, jsonStr(obj, "token"))
                val p = AgentPreset.listFromJson(obj.optJSONArray("presets"))
                if (p.isNotEmpty()) {
                    presets = LocalOverrides.apply(this, p)
                }
                val fx = ActionButton.listFromJson(obj.optJSONArray("fixed_actions"))
                if (fx.isNotEmpty()) {
                    fixedActions = fx
                    renderFixedRow()
                }
                val ap = jsonStr(obj, "active_preset")
                if (ap.isNotEmpty() && presets.any { it.id == ap }) activePresetId = ap
                autoFollow = obj.optBoolean("auto_follow", autoFollow)
                lockedPreset = false
                renderPreset()
                updateConnectionServiceText()
                obj.optJSONObject("agent_status")?.let { handleAgentStatus(it) }
                val serverName = jsonStr(obj, "host_name").ifBlank { hostLabel }
                if (serverName.isNotBlank()) hostLabel = serverName
                updateConnectionUi()
                toast("已连接电脑：$serverName")
            }
            "presets_updated" -> {
                val p = AgentPreset.listFromJson(obj.optJSONArray("presets"))
                if (p.isNotEmpty()) {
                    presets = LocalOverrides.apply(this, p)
                    renderPreset()
                }
            }
            "preset_changed" -> {
                val id = jsonStr(obj, "preset_id")
                val reason = jsonStr(obj, "reason")
                if (id.isNotEmpty() && presets.any { it.id == id }) {
                    activePresetId = id
                    if (reason == "manual") lockedPreset = true
                    if (reason == "auto_follow") lockedPreset = false
                    renderPreset()
                    if (reason == "auto_follow") {
                        val name = presets.firstOrNull { it.id == id }?.name ?: id
                        val title = jsonStr(obj, "window_title")
                        toast("自动跟随：$name${if (title.isNotBlank()) "（$title）" else ""}")
                    }
                }
            }
            "state" -> handleServerState(obj)
            "agent_status" -> handleAgentStatus(obj)
            "auth_error" -> {
                val msg = jsonStr(obj, "message").ifBlank { "配对失败" }
                connectedState = "auth_failed"
                connectedWifiUsb = false
                resetLocalVoiceUi()
                updateConnectionUi()
                try {
                    AlertDialog.Builder(this)
                        .setTitle("配对失败")
                        .setMessage("$msg\n请重新输入电脑端「手机遥控」页显示的 6 位配对码。")
                        .setPositiveButton("重新配对") { _, _ ->
                            openConnectSheet(if (transportLabel == "蓝牙") 1 else 0)
                        }
                        .setNegativeButton("取消", null)
                        .show()
                } catch (_: Throwable) {
                    toast("配对失败：$msg")
                }
            }
        }
    }

    private fun handleServerState(obj: JSONObject) {
        if (!::subtitleText.isInitialized) return
        val phase = jsonStr(obj, "phase", "idle")
        val partial = jsonStr(obj, "partial")
        val finalText = jsonStr(obj, "final_text")
        val error = jsonStr(obj, "error")
        val level = obj.optDouble("level", 0.0).toFloat().coerceIn(0f, 1f)
        val wasVoice = lastVoiceUiState != VoiceDeckView.State.Idle || voiceActive
        when (phase) {
            "listening" -> {
                voiceActive = true
                lastVoiceUiState = VoiceDeckView.State.Listening
                voiceDeck.state = VoiceDeckView.State.Listening
                voiceDeck.setLevel(level)
                updateSubtitle(
                    "正在聆听…",
                    if (partial.isNotEmpty()) partial else "请开始说话…",
                    palette.textPrimary,
                    "松手结束 · 实时识别中"
                )
                voiceFinishedAt = 0L
                voiceReturnRunnable?.let { uiHandler.removeCallbacks(it) }
                refreshAgentCard()
            }
            "polishing" -> {
                voiceActive = false
                lastVoiceUiState = VoiceDeckView.State.Polishing
                voiceDeck.state = VoiceDeckView.State.Polishing
                updateSubtitle(
                    "校验 / 二次纠错中…",
                    partial.ifEmpty { "等待最终文本…" },
                    palette.polishing,
                    "二次纠错 / 智能文字整理"
                )
                voiceFinishedAt = 0L
                voiceReturnRunnable?.let { uiHandler.removeCallbacks(it) }
                refreshAgentCard()
            }
            "error" -> {
                voiceActive = false
                lastVoiceUiState = VoiceDeckView.State.Idle
                voiceDeck.clearLock()
                voiceDeck.state = VoiceDeckView.State.Idle
                updateSubtitle("出错了", error.ifBlank { "识别失败" }, palette.error, "可重新按住说话")
                voiceFinishedAt = System.currentTimeMillis()
                scheduleVoiceReturn()
                refreshAgentCard()
            }
            else -> {
                voiceActive = false
                lastVoiceUiState = VoiceDeckView.State.Idle
                voiceDeck.clearLock()
                voiceDeck.state = VoiceDeckView.State.Idle
                if (finalText.isNotEmpty()) {
                    lastFinalText = finalText
                    updateSubtitle("最近一句（轻点复制）", finalText, palette.textPrimary, "已上屏到电脑当前输入框")
                } else if (error.isNotEmpty()) {
                    updateSubtitle("提示", error, palette.textSecondary, "可继续按住说话")
                } else if (lastFinalText.isEmpty()) {
                    updateSubtitle(
                        getString(R.string.subtitle_label),
                        getString(R.string.subtitle_placeholder),
                        palette.textPrimary,
                        "连接电脑后即可开始语音输入"
                    )
                }
                if (wasVoice) {
                    voiceFinishedAt = System.currentTimeMillis()
                    scheduleVoiceReturn()
                }
                refreshAgentCard()
            }
        }
    }

    private fun updateSubtitle(label: String, text: String, color: Int, hint: String) {
        subtitleLabel.text = label
        subtitleText.text = text
        subtitleText.setTextColor(color)
        subtitleHint.text = hint
    }

    private fun copyLastText() {
        val text = lastFinalText.ifBlank {
            val cur = subtitleText.text.toString()
            if (cur == getString(R.string.subtitle_placeholder)) "" else cur
        }
        if (text.isBlank()) {
            toast("还没有可复制的识别文本")
            return
        }
        try {
            val cm = getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
            cm?.setPrimaryClip(ClipData.newPlainText("VibeMote", text))
            toast("已复制最近识别文本")
        } catch (_: Throwable) {
            toast("复制失败")
        }
    }

    // ============================================================ 语音入口

    private fun hasAudioPermission(): Boolean =
        ContextCompat.checkSelfPermission(this, Manifest.permission.RECORD_AUDIO) ==
            PackageManager.PERMISSION_GRANTED

    /** 系统 AppOps 中 RECORD_AUDIO 是否仍未放行（部分机型 / 隐私开关会在运行时权限已授的情况下仍拦截录音）。 */
    private fun isRecordAudioAppOpBlocked(): Boolean {
        if (!hasAudioPermission()) return false
        return try {
            val ops = getSystemService(Context.APP_OPS_SERVICE) as? AppOpsManager ?: return false
            val mode = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                ops.unsafeCheckOpNoThrow(
                    AppOpsManager.OPSTR_RECORD_AUDIO,
                    android.os.Process.myUid(),
                    packageName
                )
            } else {
                @Suppress("DEPRECATION")
                ops.checkOpNoThrow(
                    AppOpsManager.OPSTR_RECORD_AUDIO,
                    android.os.Process.myUid(),
                    packageName
                )
            }
            mode != AppOpsManager.MODE_ALLOWED && mode != AppOpsManager.MODE_FOREGROUND
        } catch (_: Throwable) {
            false
        }
    }

    private var micBlockedDialogShown = false

    private fun maybeShowMicBlockedDialog() {
        if (micBlockedDialogShown || !isRecordAudioAppOpBlocked()) return
        micBlockedDialogShown = true
        try {
            AlertDialog.Builder(this)
                .setTitle("麦克风被系统限制")
                .setMessage("系统隐私权限（AppOps）尚未允许 VibeMote 使用麦克风，录音会初始化失败。请点「打开设置」→ 权限 → 麦克风，选择「允许」，或关闭系统的麦克风隐私开关后重试。")
                .setPositiveButton("打开设置") { _, _ ->
                    try {
                        startActivity(
                            Intent(
                                Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                                Uri.parse("package:$packageName")
                            )
                        )
                    } catch (_: Throwable) {
                        toast("请手动打开系统设置 → 应用 → VibeMote → 权限 → 麦克风")
                    }
                }
                .setNegativeButton("知道了", null)
                .show()
        } catch (_: Throwable) {
            toast("请在系统设置中允许 VibeMote 使用麦克风")
        }
    }

    private fun hasBtPermission(): Boolean {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) return true
        return ContextCompat.checkSelfPermission(this, Manifest.permission.BLUETOOTH_CONNECT) ==
            PackageManager.PERMISSION_GRANTED
    }

    private fun startVoiceFromUi() {
        val t = transport
        if (t == null) {
            toast("请先连接电脑（点顶部状态）")
            if (::voiceDeck.isInitialized) voiceDeck.clearLock()
            return
        }
        if (!connectedWifiUsb) {
            toast("尚未连接电脑（${connectionStateText()}）")
            if (::voiceDeck.isInitialized) voiceDeck.clearLock()
            return
        }
        if (!hasAudioPermission()) {
            pendingStartVoice = true
            if (::voiceDeck.isInitialized) voiceDeck.clearLock()
            ActivityCompat.requestPermissions(
                this,
                arrayOf(Manifest.permission.RECORD_AUDIO),
                REQ_AUDIO
            )
            return
        }
        if (voiceActive) return
        voiceActive = true
        micBlockedDialogShown = false
        lastVoiceUiState = VoiceDeckView.State.Listening
        voiceDeck.state = VoiceDeckView.State.Listening
        t.startVoice()
        updateSubtitle("正在聆听…", "请开始说话…", palette.textPrimary, "松手结束 · 实时识别中")
        voiceFinishedAt = 0L
        voiceReturnRunnable?.let { uiHandler.removeCallbacks(it) }
        refreshAgentCard()
    }

    private fun stopVoiceFromUi(cancelled: Boolean) {
        val t = transport ?: return
        if (!voiceActive) {
            if (::voiceDeck.isInitialized) voiceDeck.clearLock()
            return
        }
        voiceActive = false
        try {
            if (cancelled) t.cancelVoice() else t.endVoice()
        } catch (_: Throwable) {
        }
        lastVoiceUiState = if (cancelled) VoiceDeckView.State.Idle else VoiceDeckView.State.Polishing
        voiceDeck.state = lastVoiceUiState
        voiceDeck.clearLock()
        if (cancelled) {
            updateSubtitle("已取消", "本段语音已取消", palette.textSecondary, "可重新按住说话")
            voiceFinishedAt = System.currentTimeMillis()
            scheduleVoiceReturn()
        } else {
            updateSubtitle(
                "校验 / 二次纠错中…",
                subtitleText.text.toString().ifBlank { "等待最终文本…" },
                palette.polishing,
                "松手后由豆包返回最终文本"
            )
            voiceFinishedAt = 0L
            voiceReturnRunnable?.let { uiHandler.removeCallbacks(it) }
        }
        refreshAgentCard()
    }

    override fun onRequestPermissionsResult(
        requestCode: Int,
        permissions: Array<out String>,
        grantResults: IntArray
    ) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        val granted = grantResults.isNotEmpty() &&
            grantResults[0] == PackageManager.PERMISSION_GRANTED
        when (requestCode) {
            REQ_AUDIO -> {
                if (granted) {
                    if (pendingStartVoice) {
                        pendingStartVoice = false
                        startVoiceFromUi()
                    }
                } else {
                    pendingStartVoice = false
                    toast("需要麦克风权限才能使用语音输入")
                }
            }
            REQ_BT -> {
                if (granted) {
                    val addr = pendingBtAddress
                    val pin = pendingBtPin
                    val name = pendingBtName
                    pendingBtAddress = null
                    pendingBtPin = ""
                    pendingBtName = ""
                    if (addr.isNullOrBlank()) {
                        // 从连接 Sheet 的「授予蓝牙权限」进入：授权后重新打开蓝牙页
                        openConnectSheet(1)
                    } else {
                        connectBluetoothSppNow(addr, pin, name, silent = false, preferToken = true)
                    }
                } else {
                    pendingBtAddress = null
                    pendingBtPin = ""
                    pendingBtName = ""
                    toast("需要「附近的设备 / 蓝牙连接」权限才能使用蓝牙 SPP 连接")
                }
            }
        }
    }

    @SuppressLint("MissingPermission")
    fun pairedBtDevices(): List<Pair<String, String>> {
        if (!hasBtPermission()) return emptyList()
        return try {
            val bm = getSystemService(Context.BLUETOOTH_SERVICE) as? android.bluetooth.BluetoothManager
            val bonded = bm?.adapter?.bondedDevices ?: return emptyList()
            bonded.filter {
                it.type == android.bluetooth.BluetoothDevice.DEVICE_TYPE_CLASSIC ||
                    it.type == android.bluetooth.BluetoothDevice.DEVICE_TYPE_DUAL
            }.map { (it.name ?: it.address) to it.address }
        } catch (_: Throwable) {
            emptyList()
        }
    }

    // ============================================================ 输入与生命周期

    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        idleDimmer?.onUserInteraction()
        if (volumePttEnabled) {
            when (event.keyCode) {
                KeyEvent.KEYCODE_VOLUME_DOWN -> {
                    if (event.action == KeyEvent.ACTION_DOWN && event.repeatCount == 0) {
                        startVoiceFromUi()
                    } else if (event.action == KeyEvent.ACTION_UP) {
                        stopVoiceFromUi(false)
                    }
                    return true
                }
                KeyEvent.KEYCODE_VOLUME_UP -> {
                    if (event.action == KeyEvent.ACTION_DOWN && event.repeatCount == 0) {
                        val send = fixedActions.firstOrNull { it.id == "send" }
                            ?: DEFAULT_FIXED_ACTIONS.first()
                        handleActionTrigger(send)
                    }
                    return true
                }
            }
        }
        return super.dispatchKeyEvent(event)
    }

    private var wakeGestureActive = false

    override fun dispatchTouchEvent(ev: MotionEvent): Boolean {
        // 暗屏瞬醒的首次触摸必须被完全消费，避免抬手时误触底层动作卡
        if (idleDimmer?.isDimmed == true) {
            idleDimmer?.onUserInteraction()
            wakeGestureActive = true
            return true
        }
        if (wakeGestureActive) {
            if (ev.actionMasked == MotionEvent.ACTION_UP || ev.actionMasked == MotionEvent.ACTION_CANCEL) {
                wakeGestureActive = false
            }
            return true
        }
        idleDimmer?.onUserInteraction()
        return super.dispatchTouchEvent(ev)
    }

    override fun onUserInteraction() {
        super.onUserInteraction()
        idleDimmer?.onUserInteraction()
    }

    override fun onDestroy() {
        voiceReturnRunnable?.let { uiHandler.removeCallbacks(it) }
        uiHandler.removeCallbacksAndMessages(null)
        agentPulse?.cancel()
        idleDimmer?.release()
        if (isFinishing) {
            try { (transport as? WifiUsbTransport)?.disconnect() } catch (_: Throwable) {}
            try { (transport as? BtSppTransport)?.disconnect() } catch (_: Throwable) {}
            try { RustCore.shutdown() } catch (_: Throwable) {}
            ConnectionService.stop(this)
            ConnectionPrefs.markDisconnected(this)
        }
        super.onDestroy()
    }

    /** Bottom Sheet / Dialog 显隐通知：打开期间暂停防烧屏暗屏计时，关闭后重新计时 60 秒。 */
    fun onSheetVisibilityChanged(visible: Boolean) {
        idleDimmer?.setPaused(visible)
    }

    fun toast(msg: String) {
        runOnUiThread {
            Toast.makeText(this, msg, Toast.LENGTH_SHORT).show()
        }
    }
}
