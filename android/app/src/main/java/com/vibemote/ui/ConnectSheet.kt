package com.vibemote.ui

import android.text.InputFilter
import android.text.InputType
import android.view.Gravity
import android.view.ViewGroup
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.TextView
import com.vibemote.R
import com.vibemote.bridge.RustCore
import com.vibemote.transport.ConnectionPrefs
import org.json.JSONArray
import java.util.concurrent.atomic.AtomicReference

/**
 * 配对与模式切换 Sheet（WiFi / USB / 蓝牙 SPP 全部连入同一套 PC 服务端）：
 * - 标签 1「WiFi / USB」：UDP 自动发现局域网电脑、手动 IP:端口 + 6 位配对码、USB 有线一键直连；
 * - 标签 2「蓝牙（连服务端）」：Android 5.0+ 全系列出系统已配对电脑，6 位配对码 / 已保存 Token 一键直连；
 *   Android 12+ 缺 `BLUETOOTH_CONNECT` 时展示授权按钮。
 */
class ConnectSheet(
    private val activity: MainActivity,
    private val palette: Palette,
    private val onConnectWifi: (host: String, port: Int, pin: String, isUsb: Boolean) -> Unit,
    private val onConnectBt: (address: String, name: String, pin: String) -> Unit
) {
    private val host = createBottomSheet(activity, palette, 0.86f)
    private val tabWifi: TextView
    private val tabBt: TextView
    private val content: LinearLayout

    private val hostField: EditText
    private val portField: EditText
    private val pinField: EditText
    private lateinit var btPinField: EditText
    private val resultBox: LinearLayout
    private val discoverBtn: TextView
    private val scanStatus: TextView
    private var switchTabImpl: ((Int) -> Unit)? = null

    init {
        val ctx = activity
        host.container.addView(sheetTitle(ctx, palette, "连接电脑"))
        host.container.addView(
            sheetHint(
                ctx, palette,
                "一套 PC 服务端，双形态共存：Google TV 实体遥控器 + 手机（WiFi / USB / 蓝牙 SPP 统一接入，Android 5.0+ 全功能）。"
            )
        )

        val tabRow = LinearLayout(ctx).apply {
            orientation = LinearLayout.HORIZONTAL
            setPadding(0, ctx.dpInt(14f), 0, ctx.dpInt(12f))
        }
        tabWifi = sheetButton(ctx, palette, "WiFi / USB", "primary")
        tabBt = sheetButton(ctx, palette, "蓝牙（连服务端）", "normal")
        tabRow.addView(tabWifi, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f).apply { marginEnd = ctx.dpInt(8f) })
        tabRow.addView(tabBt, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
        host.container.addView(tabRow)

        content = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL }
        host.container.addView(content)

        // ---- WiFi / USB 标签页视图 ----
        resultBox = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL }
        discoverBtn = sheetButton(ctx, palette, "扫描局域网电脑（UDP 18789）")
        scanStatus = sheetHint(ctx, palette, "")
        val saved = ConnectionPrefs.load(activity)
        val savedWifi = saved?.takeIf { it.mode == ConnectionPrefs.MODE_WIFI_USB }
        val savedBt = saved?.takeIf { it.mode == ConnectionPrefs.MODE_BT_SPP }
        hostField = sheetField(
            ctx, palette, "电脑 IP，例如 192.168.1.20", InputType.TYPE_CLASS_TEXT,
            savedWifi?.host ?: ""
        )
        portField = sheetField(
            ctx, palette, "端口", InputType.TYPE_CLASS_NUMBER,
            (savedWifi?.port ?: 18788).toString()
        )
        pinField = sheetField(
            ctx, palette,
            if (saved?.pin.isNullOrBlank() && ConnectionPrefs.token(activity).isNotEmpty()) "已保存设备令牌，可留空直接连接"
            else "6 位配对码（电脑「手机遥控」页查看）",
            InputType.TYPE_CLASS_NUMBER,
            savedWifi?.pin ?: ""
        )
        pinField.filters = arrayOf(InputFilter.LengthFilter(6))

        // ---- 蓝牙（连服务端 · SPP）标签页 ----
        val btPage = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL }
        btPage.addView(
            sheetHint(
                ctx, palette,
                "请先在系统蓝牙与电脑配对，并启动电脑端 VibeMote。手机通过蓝牙 SPP 连入电脑端同一服务端，豆包实时语音、字幕、触控板、常用工具与 12 套模板全部可用。"
            )
        )
        val savedToken = ConnectionPrefs.token(activity)
        btPinField = sheetField(
            ctx, palette,
            if (savedToken.isNotEmpty()) "已授权可留空直连（重新输入 6 位配对码可重新授权）"
            else "6 位配对码（电脑端「手机遥控」页查看）",
            InputType.TYPE_CLASS_NUMBER,
            savedBt?.pin ?: ""
        )
        btPinField.filters = arrayOf(InputFilter.LengthFilter(6))
        btPage.addView(
            btPinField,
            LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT)
                .apply { topMargin = ctx.dpInt(10f) }
        )
        if (!activity.btPermissionGranted()) {
            btPage.addView(
                sheetHint(ctx, palette, "Android 12+ 需要「附近的设备 / 蓝牙连接」权限才能读取已配对电脑并建立连接。"),
                LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT)
                    .apply { topMargin = ctx.dpInt(12f) }
            )
            val grant = sheetButton(ctx, palette, "授予蓝牙权限", "primary")
            grant.setOnClickListener { activity.requestBtPermissionForSheet() }
            btPage.addView(
                grant,
                LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT)
                    .apply { topMargin = ctx.dpInt(10f) }
            )
        } else {
            val pairs = activity.pairedBtDevices()
            if (pairs.isEmpty()) {
                btPage.addView(
                    sheetHint(ctx, palette, "尚未发现已配对的电脑（请先在系统蓝牙中与电脑配对）"),
                    LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT)
                        .apply { topMargin = ctx.dpInt(12f) }
                )
            } else {
                btPage.addView(
                    sheetLabel(ctx, palette, "已配对电脑（点选一键连接）"),
                    LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT)
                        .apply { topMargin = ctx.dpInt(14f) }
                )
                for ((name, address) in pairs) {
                    val row = sheetButton(ctx, palette, "$name  ·  $address")
                    row.setOnClickListener { submitBt(address, name) }
                    btPage.addView(
                        row,
                        LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT)
                            .apply { topMargin = ctx.dpInt(8f) }
                    )
                }
                btPage.addView(
                    sheetHint(ctx, palette, "连接期间电脑端需保持运行 VibeMote 且蓝牙 SPP 服务端开关开启（「手机遥控」页）。"),
                    LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT)
                        .apply { topMargin = ctx.dpInt(10f) }
                )
            }
        }

        // ---- 组装 WiFi 标签页 ----
        val wifiPage = LinearLayout(ctx).apply {
            orientation = LinearLayout.VERTICAL
            addView(discoverBtn, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT))
            addView(scanStatus, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = ctx.dpInt(6f) })
            addView(resultBox, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = ctx.dpInt(4f) })
            addView(sheetLabel(ctx, palette, "手动输入"), LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = ctx.dpInt(12f) })
            addView(hostField, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = ctx.dpInt(6f) })
            val portRow = LinearLayout(ctx).apply { orientation = LinearLayout.HORIZONTAL }
            portRow.addView(sheetLabel(ctx, palette, "端口"), LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f).apply { gravity = Gravity.CENTER_VERTICAL })
            portRow.addView(portField, LinearLayout.LayoutParams(ctx.dpInt(110f), ViewGroup.LayoutParams.WRAP_CONTENT))
            addView(portRow, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = ctx.dpInt(8f) })
            addView(pinField, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = ctx.dpInt(8f) })
            addView(
                sheetHint(ctx, palette, "USB 有线兜底：手机开启 USB 调试并连接电脑，电脑执行 adb reverse tcp:18788 tcp:18788 后点下方按钮。"),
                LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = ctx.dpInt(10f) }
            )
            val connectBtn = sheetButton(ctx, palette, "连接 WiFi 上位机", "primary")
            connectBtn.setOnClickListener { submitWifi(isUsb = false) }
            addView(connectBtn, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = ctx.dpInt(10f) })
            val usbBtn = sheetButton(ctx, palette, "USB 有线直连（127.0.0.1:18788）")
            usbBtn.setOnClickListener { submitWifi(isUsb = true) }
            addView(usbBtn, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = ctx.dpInt(8f) })
        }

        val pages = listOf(wifiPage, btPage)
        tabWifi.setOnClickListener { switchTab(0) }
        tabBt.setOnClickListener { switchTab(1) }

        fun switchTabInternal(index: Int) {
            content.removeAllViews()
            content.addView(pages[index])
            styleTab(tabWifi, index == 0)
            styleTab(tabBt, index == 1)
        }
        switchTabImpl = { switchTabInternal(it) }

        discoverBtn.setOnClickListener { startDiscovery() }
    }

    private fun switchTab(index: Int) {
        switchTabImpl?.invoke(index)
    }

    private fun styleTab(btn: TextView, selected: Boolean) {
        val ctx = activity
        btn.setTextColor(if (selected) android.graphics.Color.WHITE else palette.textPrimary)
        btn.background = if (selected) ctx.rippleBg(palette, palette.accent, 14f)
        else ctx.rippleBg(palette, palette.surfaceElevated, 14f, palette.stroke)
    }

    fun show(initialTab: Int = 0) {
        switchTab(initialTab)
        host.dialog.show()
    }

    private fun submitWifi(isUsb: Boolean) {
        val hostText = hostField.text.toString().trim()
        val port = portField.text.toString().trim().toIntOrNull() ?: 18788
        val pin = pinField.text.toString().trim()
        val targetHost = if (isUsb) "127.0.0.1" else hostText
        val targetPort = if (isUsb) 18788 else port
        if (targetHost.isEmpty()) {
            activity.toast("请填写电脑 IP 或先扫描局域网")
            return
        }
        if (targetPort !in 1..65535) {
            activity.toast("端口无效")
            return
        }
        if (pin.isNotEmpty() && (pin.length != 6 || !pin.all { it.isDigit() })) {
            activity.toast("配对码应为 6 位数字")
            return
        }
        val savedToken = ConnectionPrefs.token(activity)
        if (pin.isEmpty() && savedToken.isEmpty()) {
            activity.toast("请填写电脑端显示的 6 位配对码")
            return
        }
        host.dialog.dismiss()
        onConnectWifi(targetHost, targetPort, pin, isUsb)
    }

    private fun submitBt(address: String, name: String) {
        val pin = btPinField.text.toString().trim()
        if (pin.isEmpty() && ConnectionPrefs.token(activity).isEmpty()) {
            activity.toast("请填写电脑端显示的 6 位配对码")
            return
        }
        if (pin.isNotEmpty() && (pin.length != 6 || !pin.all { it.isDigit() })) {
            activity.toast("配对码应为 6 位数字")
            return
        }
        host.dialog.dismiss()
        onConnectBt(address, name, pin)
    }

    private fun startDiscovery() {
        discoverBtn.isEnabled = false
        discoverBtn.text = "正在扫描局域网…"
        scanStatus.text = "广播 VIBEMOTE_DISCOVER_V1 至 UDP 18789，等待电脑应答…"
        val resultRef = AtomicReference<String?>(null)
        Thread({
            val raw = try {
                RustCore.nativeDiscoverHosts(1800)
            } catch (_: Throwable) {
                "[]"
            }
            resultRef.set(raw)
            activity.runOnUiThread {
                if (host.dialog.isShowing) {
                    discoverBtn.isEnabled = true
                    discoverBtn.text = "重新扫描局域网电脑（UDP 18789）"
                    renderDiscovered(raw)
                }
            }
        }, "vibemote-discover").start()
    }

    private fun renderDiscovered(raw: String) {
        resultBox.removeAllViews()
        val list = try {
            JSONArray(raw)
        } catch (_: Throwable) {
            JSONArray()
        }
        if (list.length() == 0) {
            scanStatus.text = "未发现电脑。请确认手机与电脑在同一 Wi-Fi、电脑端 VibeMote 已启动，或使用 USB 有线兜底 / 手动填写 IP。"
            return
        }
        scanStatus.text = "发现 ${list.length()} 台电脑，点选填入："
        for (i in 0 until list.length()) {
            val o = list.optJSONObject(i) ?: continue
            val ip = o.optString("host")
            val port = o.optInt("port", 18788)
            val reply = o.optJSONObject("reply")
            val name = reply?.optString("host_name")?.takeIf { it.isNotBlank() } ?: "VibeMote-PC"
            val ver = reply?.optString("server_version") ?: ""
            val row = sheetButton(activity, palette, "$name  ·  $ip:$port  ·  v$ver")
            row.setOnClickListener {
                hostField.setText(ip)
                portField.setText(port.toString())
                pinField.requestFocus()
            }
            resultBox.addView(
                row,
                LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply {
                    topMargin = activity.dpInt(6f)
                }
            )
        }
    }
}
