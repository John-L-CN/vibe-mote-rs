package com.vibemote.ui

import android.os.Build
import android.text.InputFilter
import android.text.InputType
import android.view.Gravity
import android.view.ViewGroup
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.TextView
import androidx.appcompat.app.AppCompatActivity
import com.vibemote.R
import com.vibemote.audio.MicStreamer
import com.vibemote.bridge.RustCore
import com.vibemote.transport.ConnectionPrefs
import org.json.JSONArray
import java.util.concurrent.atomic.AtomicReference

/**
 * 配对与模式切换 Sheet：
 * - 标签 1「WiFi / USB 上位机」：UDP 自动发现局域网电脑、手动 IP:端口 + 6 位配对码、USB 一键直连；
 * - 标签 2「蓝牙免上位机」：API 28+ 展示已配对电脑列表一键连接；API 21–27 优雅提示限制并引导切回 WiFi / USB。
 */
class ConnectSheet(
    private val activity: MainActivity,
    private val palette: Palette,
    private val onConnectWifi: (host: String, port: Int, pin: String, isUsb: Boolean) -> Unit,
    private val onConnectBt: (address: String?) -> Unit
) {
    private val host = createBottomSheet(activity, palette, 0.86f)
    private val tabWifi: TextView
    private val tabBt: TextView
    private val content: LinearLayout

    private val hostField: EditText
    private val portField: EditText
    private val pinField: EditText
    private val resultBox: LinearLayout
    private val discoverBtn: TextView
    private val scanStatus: TextView
    private var switchTabImpl: ((Int) -> Unit)? = null

    init {
        val ctx = activity
        host.container.addView(sheetTitle(ctx, palette, "连接手机"))
        host.container.addView(
            sheetHint(
                ctx, palette,
                "模式 A：WiFi 局域网 / USB 有线（豆包流式语音 + 12 套模板）；模式 B：Android 9+ 蓝牙 HID 免上位机键鼠。"
            )
        )

        val tabRow = LinearLayout(ctx).apply {
            orientation = LinearLayout.HORIZONTAL
            setPadding(0, ctx.dpInt(14f), 0, ctx.dpInt(12f))
        }
        tabWifi = sheetButton(ctx, palette, "WiFi / USB 上位机", "primary")
        tabBt = sheetButton(ctx, palette, "蓝牙免上位机", "normal")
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
        val savedWifi = saved?.takeIf { it.mode != "bt" && it.mode != "" }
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

        // ---- 蓝牙标签页 ----
        val btPage = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            btPage.addView(
                sheetHint(
                    ctx, palette,
                    "手机将注册为标准蓝牙 HID 复合键鼠（VibeMote Deck）。请先在系统蓝牙设置中与电脑配对，然后点选下方设备连接；电脑端无需运行上位机。\n\n语音键在蓝牙模式下发送系统听写快捷键 Win+H；中文豆包流式语音需切回 WiFi / USB 模式。"
                )
            )
            val pairs = activity.pairedBtDevices()
            if (pairs.isEmpty()) {
                val none = sheetHint(ctx, palette, "尚未发现已配对的电脑（请先在系统蓝牙中配对）")
                btPage.addView(none, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = ctx.dpInt(12f) })
            } else {
                val label = sheetLabel(ctx, palette, "已配对电脑（点选一键连接）")
                btPage.addView(label, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = ctx.dpInt(14f) })
                for ((name, address) in pairs) {
                    val row = sheetButton(ctx, palette, "$name  ·  $address")
                    row.setOnClickListener {
                        host.dialog.dismiss()
                        onConnectBt(address)
                    }
                    btPage.addView(row, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = ctx.dpInt(8f) })
                }
            }
            val connectDefault = sheetButton(ctx, palette, "连接蓝牙 HID（自动选首个已配对电脑）", "primary")
            connectDefault.setOnClickListener {
                host.dialog.dismiss()
                onConnectBt(null)
            }
            btPage.addView(connectDefault, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = ctx.dpInt(14f) })
        } else {
            btPage.addView(
                sheetHint(
                    ctx, palette,
                    "当前系统为 Android ${Build.VERSION.RELEASE}（API ${Build.VERSION.SDK_INT}）。系统蓝牙 HID 外设接口需要 Android 9+（API 28+），本机请使用 WiFi 或 USB 有线模式，功能同样完整。"
                )
            )
            val back = sheetButton(ctx, palette, "切回 WiFi / USB", "primary")
            back.setOnClickListener { switchTab(0) }
            btPage.addView(back, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = ctx.dpInt(16f) })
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
