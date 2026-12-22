package com.vibemote.ui

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.SharedPreferences
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.graphics.drawable.GradientDrawable
import android.os.Build
import android.os.Bundle
import android.util.TypedValue
import android.view.Gravity
import android.view.HapticFeedbackConstants
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.widget.ImageButton
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.TextView
import android.widget.Toast
import androidx.annotation.RequiresApi
import androidx.appcompat.app.AppCompatActivity
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import androidx.recyclerview.widget.GridLayoutManager
import androidx.recyclerview.widget.RecyclerView
import com.vibemote.R
import com.vibemote.bridge.RustCallback
import com.vibemote.bridge.RustCore
import com.vibemote.service.ConnectionService
import com.vibemote.transport.BtHidTransport
import com.vibemote.transport.ConnectionPrefs
import com.vibemote.transport.RemoteTransport
import com.vibemote.transport.WifiUsbTransport
import org.json.JSONObject

/**
 * 唯一 Activity：Apple HIG 极简四区主界面（灵动胶囊 / 实时字幕 / Bento 矩阵 + 滚轮条 / 悬浮语音主场），
 * 同时支持 WiFi 局域网、USB adb reverse 兜底与 Android 9+ 蓝牙 HID 免上位机三种路径。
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
    private var adapter: ActionCardAdapter? = null
    private var idleDimmer: IdleDimmer? = null

    // ---- 状态 ----
    private var presets: MutableList<AgentPreset> = mutableListOf()
    private var fixedActions: List<ActionButton> = DEFAULT_FIXED_ACTIONS
    private var activePresetId = "cursor"
    private var autoFollow = true
    private var lockedPreset = false
    private var isBtMode = false
    private var wifiModeLabel = "WiFi"
    private var connectedState = "disconnected"
    private var hostLabel = ""
    private var rttMs = 0
    private var connectedWifiUsb = false
    private var voiceActive = false
    private var lastFinalText = ""
    private var btStatus = ""
    private var lastVoiceUiState = VoiceDeckView.State.Idle
    private var pendingStartVoice = false
    private var pendingBtAddress: String? = null
    private var serviceStarted = false

    private var transport: RemoteTransport? = null
    private var wifiTransport: WifiUsbTransport? = null
    private var btTransport: BtHidTransport? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        prefs = getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        lightTheme = prefs.getBoolean("light_theme", false)
        keepScreenOn = prefs.getBoolean("keep_screen_on", true)
        idleDimEnabled = prefs.getBoolean("idle_dim", true)
        voiceMode = prefs.getString("voice_mode", "hold") ?: "hold"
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
        val savedActive = prefs.getString("bt_active_preset", null)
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
        subtitleCard.setOnClickListener { copyLastText() }

        scrollStrip.onScroll = { delta ->
            val t = transport
            if (t == null || (!isBtMode && !connectedWifiUsb)) {
                toast("请先连接手机（点顶部状态）")
            } else {
                t.sendScroll(delta)
            }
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
                if (isBtMode) {
                    transport?.startVoice()
                    return
                }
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
    }

    private fun autoReconnectIfNeeded() {
        val saved = ConnectionPrefs.load(this) ?: return
        when (saved.mode) {
            "wifi", "usb" -> {
                val token = ConnectionPrefs.token(this)
                if (token.isNotEmpty() || saved.pin.isNotEmpty()) {
                    connectWifiInternal(
                        saved.host, saved.port, saved.pin, saved.isUsb,
                        silent = true, preferToken = true
                    )
                }
            }
            "bt" -> if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P && hasBtPermission()) {
                connectBluetoothHidNow(null)
            }
        }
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
        if (t == null) {
            toast("请先连接手机（点顶部状态）")
            return
        }
        if (isBtMode) {
            t.triggerAction(activePresetId, action.id, action.stepsJson(), action.hidFallback)
            return
        }
        if (!connectedWifiUsb) {
            toast("尚未连接电脑（${connectionStateText()}）")
            return
        }
        t.triggerAction(activePresetId, action.id, action.stepsJson(), action.hidFallback)
    }

    private fun showEditActionSheet(action: ActionButton) {
        val presetId = activePresetId
        EditActionSheet(this, palette, presetId, action, isBtMode) { pid, updated ->
            val p = presets.firstOrNull { it.id == pid }
            val idx = p?.contextActions?.indexOfFirst { it.id == updated.id } ?: -1
            if (p != null && idx >= 0) {
                p.contextActions[idx] = updated
                LocalOverrides.save(this, pid, updated)
                renderPreset()
                if (isBtMode) {
                    toast("已保存（本机）：${updated.label}")
                } else if (connectedWifiUsb) {
                    try {
                        RustCore.nativeUpdateAction(pid, updated.toJson().toString())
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
            this, palette, presets, activePresetId, autoFollow, isBtMode,
            onSelect = { id -> selectPreset(id) },
            onAutoFollowChanged = { enabled -> setAutoFollow(enabled) }
        ).show()
    }

    private fun selectPreset(id: String) {
        if (presets.none { it.id == id }) return
        activePresetId = id
        lockedPreset = true
        prefs.edit().putString("bt_active_preset", id).apply()
        renderPreset()
        val name = currentPreset()?.name ?: id
        if (isBtMode) {
            toast("已切换模板：$name")
        } else if (connectedWifiUsb) {
            try {
                RustCore.nativeSelectPreset(id, true)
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
        if (isBtMode) {
            toast("蓝牙免上位机模式无 PC 前景窗口跟随")
            return
        }
        if (connectedWifiUsb) {
            try {
                RustCore.nativeSetAutoFollow(enabled)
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
                voiceMode = mode
                prefs.edit().putString("voice_mode", mode).apply()
                if (::voiceDeck.isInitialized) voiceDeck.mode = mode
                toast("语音操作方式：${voiceModeTitle(mode)}")
            }
        ).show()
    }

    private fun voiceModeTitle(mode: String): String = when (mode) {
        "tap" -> "轻点开始 / 再点结束"
        "volume" -> "音量键 PTT"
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
            onConnectBt = { address -> connectBluetoothHid(address) }
        ).show(tab)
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
        val useSavedToken = savedToken.isNotEmpty() && (preferToken || pin.isEmpty())
        val effectiveToken = if (useSavedToken) savedToken else ""
        val effectivePin = if (useSavedToken) "" else pin
        // 保存最近一次连接参数（手动输入过配对码时保留配对码，供 Token 失效后回退）
        ConnectionPrefs.save(
            this, host, port,
            if (preferToken && pin.isNotEmpty()) pin else effectivePin,
            isUsb, if (isUsb) "usb" else "wifi"
        )
        if (!silent) toast("正在连接 $host:$port …")
        connectedState = "connecting"
        updateConnectionUi()
        t.connect(host, port, effectivePin, effectiveToken, Build.MODEL ?: "Android", isUsb)
    }

    private fun switchToWifiTransport(label: String) {
        val old = transport
        if (old is BtHidTransport && Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            try { old.shutdown() } catch (_: Throwable) {}
            btTransport = null
            btStatus = ""
        }
        isBtMode = false
        wifiModeLabel = label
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
                    }
                }
            )
        }
        transport = wifiTransport
        if (::voiceDeck.isInitialized) voiceDeck.mode = voiceMode
        updateConnectionUi()
        renderPreset()
    }

    private fun connectBluetoothHid(address: String?) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.P) {
            toast("Android 9+ 才支持蓝牙 HID 免上位机模式，请使用 WiFi / USB")
            openConnectSheet(0)
            return
        }
        if (!hasBtPermission()) {
            pendingBtAddress = address
            ActivityCompat.requestPermissions(
                this,
                arrayOf(Manifest.permission.BLUETOOTH_CONNECT),
                REQ_BT
            )
            return
        }
        connectBluetoothHidNow(address)
    }

    @RequiresApi(Build.VERSION_CODES.P)
    private fun connectBluetoothHidNow(address: String?) {
        // 切到蓝牙模式前先断开 WiFi / USB 上位机连接
        try { wifiTransport?.disconnect() } catch (_: Throwable) {}
        stopConnectionService()
        wifiTransport = null
        connectedWifiUsb = false
        connectedState = "connecting"
        if (voiceActive) {
            voiceActive = false
            lastVoiceUiState = VoiceDeckView.State.Idle
            voiceDeck.state = VoiceDeckView.State.Idle
            voiceDeck.clearLock()
        }
        ConnectionPrefs.markBtMode(this)
        isBtMode = true
        val bt = BtHidTransport(this) { msg ->
            runOnUiThread { onBtStatus(msg) }
        }
        btTransport = bt
        transport = bt
        voiceDeck.mode = voiceMode
        if (address != null) bt.connectAddress(address) else bt.start()
        updateConnectionUi()
        renderPreset()
        subtitleHint.text = if (address != null) "正在连接蓝牙设备…" else btStatus.ifBlank { "蓝牙免上位机模式：电脑端无需运行上位机" }
    }

    private fun onBtStatus(msg: String) {
        btStatus = msg
        val connected = msg.contains("已连接：")
        if (connected) {
            connectedState = "connected"
            hostLabel = msg.substringAfter("已连接：")
        } else if (msg.contains("未连接") || msg.contains("已断开") || msg.contains("拔出") || msg.contains("失败") || msg.contains("未找到")) {
            connectedState = "disconnected"
        }
        val important = msg.contains("失败") || msg.contains("权限") || msg.contains("请先") ||
            msg.contains("未找到") || msg.contains("中文") || msg.contains("已发送") || msg.contains("已连接：")
        if (important) toast(msg)
        updateConnectionUi()
        if (::subtitleHint.isInitialized && lastVoiceUiState == VoiceDeckView.State.Idle) {
            subtitleHint.text = btStatus.ifBlank { "蓝牙免上位机模式：电脑端无需运行上位机" }
        }
    }

    private fun connectionStateText(): String = when (connectedState) {
        "connected" -> "已连接"
        "connecting" -> "连接中…"
        "reconnecting" -> "重连中…"
        "auth_failed" -> "配对失败"
        else -> "未连接"
    }

    private fun modeDescription(): String = when {
        isBtMode -> "蓝牙 HID 免上位机（${if (connectedState == "connected") "已连接" else "未连接"}）"
        connectedWifiUsb -> "$wifiModeLabel 上位机（${hostLabel.ifBlank { "电脑" }}）"
        else -> "未连接"
    }

    private fun statusSummary(): String = when {
        isBtMode -> "VibeMote · 蓝牙 HID · ${if (connectedState == "connected") "已连接" else "未连接"} · 轻触屏幕唤醒"
        connectedState == "connected" -> "VibeMote · $wifiModeLabel 已连接 · 轻触屏幕唤醒"
        else -> "VibeMote · ${connectionStateText()} · 轻触屏幕唤醒"
    }

    private fun updateConnectionUi() {
        if (!::modeLabel.isInitialized) return
        val connected = connectedState == "connected"
        val dotColor = when {
            isBtMode && connected -> palette.listening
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
            isBtMode -> "蓝牙 HID"
            connectedState == "connected" -> wifiModeLabel
            connectedState == "connecting" -> "连接中"
            connectedState == "reconnecting" -> "重连中"
            connectedState == "auth_failed" -> "配对失败"
            else -> "未连接"
        }
        rttLabel.text = when {
            isBtMode -> if (connected) "已连接" else if (btStatus.isNotBlank()) "点击连接" else "点击连接"
            connectedState == "connected" -> "${rttMs.coerceAtLeast(0)} ms"
            connectedState == "connecting" -> "连接中…"
            connectedState == "reconnecting" -> "重连中…"
            connectedState == "auth_failed" -> "点击重连"
            else -> "点击连接"
        }
        if (lastVoiceUiState == VoiceDeckView.State.Idle) {
            subtitleHint.text = when {
                isBtMode -> btStatus.ifBlank { "蓝牙免上位机模式：电脑端无需运行上位机" }
                connectedState == "connected" -> "已连接 $wifiModeLabel · ${hostLabel.ifBlank { "电脑" }}"
                connectedState == "connecting" || connectedState == "reconnecting" -> "正在连接 $hostLabel…"
                connectedState == "auth_failed" -> "配对码或令牌无效，点顶部状态重新连接"
                else -> "连接电脑后即可开始语音输入（点顶部状态）"
            }
        }
        presetChip.text = currentPreset()?.name ?: "模板"
        idleDimmer?.setStatus(statusSummary())
    }

    private fun startConnectionService() {
        if (isBtMode) return
        serviceStarted = true
        ConnectionService.start(
            this,
            "已连接 $wifiModeLabel · ${hostLabel.ifBlank { "电脑" }} · 轻触返回控制台"
        )
    }

    private fun updateConnectionServiceText() {
        if (isBtMode || !serviceStarted) return
        ConnectionService.update(this, "已连接 $wifiModeLabel · ${hostLabel.ifBlank { "电脑" }}")
    }

    private fun stopConnectionService() {
        if (serviceStarted) {
            serviceStarted = false
            ConnectionService.stop(this)
        }
    }

    // ============================================================ Rust 回调

    override fun onConnectionChanged(state: String, host: String, rttMs: Int) {
        connectedState = state
        hostLabel = host
        this.rttMs = rttMs
        val wasConnected = connectedWifiUsb
        connectedWifiUsb = !isBtMode && state == "connected"
        if (!isBtMode && state != "connected" && voiceActive) {
            voiceActive = false
            lastVoiceUiState = VoiceDeckView.State.Idle
            voiceDeck.clearLock()
            voiceDeck.state = VoiceDeckView.State.Idle
        }
        if (!isBtMode && connectedWifiUsb && !wasConnected) {
            startConnectionService()
        }
        updateConnectionUi()
    }

    private fun jsonStr(obj: JSONObject, key: String, fallback: String = ""): String {
        if (obj.isNull(key)) return fallback
        return obj.optString(key, fallback)
    }

    override fun onServerMessage(json: String) {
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
                val serverName = jsonStr(obj, "host_name").ifBlank { hostLabel }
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
            "auth_error" -> {
                val msg = jsonStr(obj, "message").ifBlank { "配对失败" }
                toast("配对失败：$msg")
                connectedState = "auth_failed"
                updateConnectionUi()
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
            }
            "error" -> {
                voiceActive = false
                lastVoiceUiState = VoiceDeckView.State.Idle
                voiceDeck.clearLock()
                voiceDeck.state = VoiceDeckView.State.Idle
                updateSubtitle("出错了", error.ifBlank { "识别失败" }, palette.error, "可重新按住说话")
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
                        if (isBtMode) "蓝牙 HID 模式：语音键发送系统听写快捷键 Win+H"
                        else "连接电脑后即可开始语音输入"
                    )
                }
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

    private fun hasBtPermission(): Boolean {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) return true
        return ContextCompat.checkSelfPermission(this, Manifest.permission.BLUETOOTH_CONNECT) ==
            PackageManager.PERMISSION_GRANTED
    }

    private fun startVoiceFromUi() {
        val t = transport
        if (t == null) {
            toast("请先连接手机（点顶部状态）")
            if (::voiceDeck.isInitialized) voiceDeck.clearLock()
            return
        }
        if (isBtMode) {
            t.startVoice()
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
        lastVoiceUiState = VoiceDeckView.State.Listening
        voiceDeck.state = VoiceDeckView.State.Listening
        t.startVoice()
        updateSubtitle("正在聆听…", "请开始说话…", palette.textPrimary, "松手结束 · 实时识别中")
    }

    private fun stopVoiceFromUi(cancelled: Boolean) {
        val t = transport ?: return
        if (isBtMode) return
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
        } else {
            updateSubtitle(
                "校验 / 二次纠错中…",
                subtitleText.text.toString().ifBlank { "等待最终文本…" },
                palette.polishing,
                "松手后由豆包返回最终文本"
            )
        }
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
                    pendingBtAddress = null
                    connectBluetoothHid(addr)
                } else {
                    pendingBtAddress = null
                    toast("需要「附近的设备 / 蓝牙连接」权限才能使用蓝牙 HID 模式")
                }
            }
        }
    }

    @SuppressLint("MissingPermission")
    fun pairedBtDevices(): List<Pair<String, String>> {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.P) return emptyList()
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
        if (voiceMode == "volume" && !isBtMode) {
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
        idleDimmer?.release()
        if (isFinishing) {
            try { (transport as? WifiUsbTransport)?.disconnect() } catch (_: Throwable) {}
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                try { (transport as? BtHidTransport)?.shutdown() } catch (_: Throwable) {}
            }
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
