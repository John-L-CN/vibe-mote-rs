package com.vibemote.transport

import android.annotation.SuppressLint
import android.bluetooth.BluetoothAdapter
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothHidDevice
import android.bluetooth.BluetoothHidDeviceAppSdpSettings
import android.bluetooth.BluetoothManager
import android.bluetooth.BluetoothProfile
import android.content.Context
import android.os.Build
import androidx.annotation.RequiresApi
import com.vibemote.bridge.RustCore
import org.json.JSONArray
import org.json.JSONObject
import java.util.concurrent.Executors

/**
 * 模式 B（免上位机 · Android 9+ / API 28+）：
 * 通过系统 `BluetoothHidDevice` 把手机伪装成标准蓝牙复合键鼠（Report ID 1 键盘 + ID 2 滚轮）。
 * HID 字节编码全部来自 Rust `vibemote-core::hid`（桌面端单元测试覆盖）。
 *
 * 严格标注 `@RequiresApi(P)`：API 21–27 绝不触发类加载（由 MainActivity 侧先判断 SDK_INT）。
 */
@RequiresApi(Build.VERSION_CODES.P)
@SuppressLint("MissingPermission")
class BtHidTransport(
    private val context: Context,
    private val onStatus: (String) -> Unit
) : RemoteTransport {
    override val modeLabel: String = "蓝牙 HID"

    private val adapter: BluetoothAdapter? =
        (context.getSystemService(Context.BLUETOOTH_SERVICE) as? BluetoothManager)?.adapter
    private var hidDevice: BluetoothHidDevice? = null
    private var connectedDevice: BluetoothDevice? = null
    @Volatile
    private var registered = false
    @Volatile
    private var pendingAddress: String? = null
    private val mainExecutor = Executors.newSingleThreadExecutor()
    private val sendExecutor = Executors.newSingleThreadExecutor()
    private val executor = Executors.newSingleThreadExecutor()
    /** 当前按住的鼠标键位（供移动报告携带 buttons 字段）。 */
    @Volatile
    private var buttonsState = 0

    private val serviceListener = object : BluetoothProfile.ServiceListener {
        override fun onServiceConnected(profile: Int, proxy: BluetoothProfile) {
            if (profile != BluetoothProfile.HID_DEVICE) return
            hidDevice = proxy as? BluetoothHidDevice
            registerApp()
        }

        override fun onServiceDisconnected(profile: Int) {
            if (profile == BluetoothProfile.HID_DEVICE) {
                hidDevice = null
                connectedDevice = null
                registered = false
                onStatus("蓝牙 HID 服务已断开")
            }
        }
    }

    private val callback = object : BluetoothHidDevice.Callback() {
        override fun onAppStatusChanged(pluggedDevice: BluetoothDevice?, isRegistered: Boolean) {
            registered = isRegistered
            if (isRegistered) {
                onStatus("蓝牙 HID 已注册，正在查找已配对的电脑…")
                val target = pendingAddress
                pendingAddress = null
                if (target != null) connectAddressNow(target) else connectBondedDevice()
            } else {
                onStatus("蓝牙 HID 注册失败或被系统拒绝")
            }
        }

        override fun onConnectionStateChanged(device: BluetoothDevice, state: Int) {
            when (state) {
                BluetoothProfile.STATE_CONNECTED -> {
                    connectedDevice = device
                    onStatus("蓝牙 HID 已连接：${device.name ?: device.address}")
                }
                BluetoothProfile.STATE_DISCONNECTED -> {
                    if (connectedDevice == device) connectedDevice = null
                    onStatus("蓝牙 HID 未连接（请在电脑蓝牙中连接 VibeMote Deck）")
                }
            }
        }

        override fun onGetReport(device: BluetoothDevice, type: Byte, id: Byte, bufferSize: Int) {}
        override fun onSetReport(device: BluetoothDevice, type: Byte, id: Byte, data: ByteArray) {}
        override fun onSetProtocol(device: BluetoothDevice, protocol: Byte) {}
        override fun onInterruptData(device: BluetoothDevice, reportId: Byte, data: ByteArray) {}
        override fun onVirtualCableUnplug(device: BluetoothDevice) {
            connectedDevice = null
            onStatus("蓝牙 HID 虚拟线缆已拔出")
        }
    }

    /** 开始注册 HID 应用并尝试连接已配对的电脑。 */
    fun start() {
        val ad = adapter
        if (ad == null) {
            onStatus("此设备不支持蓝牙")
            return
        }
        try {
            if (!ad.isEnabled) {
                onStatus("请先打开系统蓝牙")
                return
            }
        } catch (_: SecurityException) {
            onStatus("缺少蓝牙连接权限")
            return
        }
        if (hidDevice == null) {
            val ok = try {
                ad.getProfileProxy(context, serviceListener, BluetoothProfile.HID_DEVICE)
            } catch (_: Throwable) {
                false
            }
            if (!ok) onStatus("无法连接系统蓝牙 HID 服务")
        } else if (!registered) {
            registerApp()
        } else {
            connectBondedDevice()
        }
    }

    /** 已配对（bonded）电脑列表（用于 UI 展示）。 */
    fun bondedDevices(): List<BluetoothDevice> {
        return try {
            adapter?.bondedDevices?.filter {
                it.type == BluetoothDevice.DEVICE_TYPE_CLASSIC ||
                    it.type == BluetoothDevice.DEVICE_TYPE_DUAL
            } ?: emptyList()
        } catch (_: Throwable) {
            emptyList()
        }
    }

    private fun registerApp() {
        val hd = hidDevice ?: return
        if (registered) return
        val descriptor = try {
            RustCore.nativeGetHidDescriptor()
        } catch (_: Throwable) {
            ByteArray(0)
        }
        if (descriptor.isEmpty()) {
            onStatus("HID Report Descriptor 为空，无法注册")
            return
        }
        val sdp = BluetoothHidDeviceAppSdpSettings(
            "VibeMote Deck",
            "VibeMote Virtual Keyboard & Mouse Wheel",
            "VibeMote",
            BluetoothHidDevice.SUBCLASS1_COMBO,
            descriptor
        )
        try {
            hd.registerApp(sdp, null, null, executor, callback)
        } catch (_: SecurityException) {
            onStatus("缺少蓝牙连接权限（BLUETOOTH_CONNECT）")
        } catch (e: Throwable) {
            onStatus("蓝牙 HID 注册失败：${e.message}")
        }
    }

    /** 已配对（bonded）电脑列表：`(显示名, 蓝牙地址)`。 */
    fun pairedDevices(): List<Pair<String, String>> {
        return try {
            bondedDevices().map { (it.name ?: it.address) to it.address }
        } catch (_: Throwable) {
            emptyList()
        }
    }

    /** 连接指定蓝牙地址的已配对电脑；未注册完成时挂起，注册成功后自动连接。 */
    fun connectAddress(address: String) {
        pendingAddress = address
        if (hidDevice == null) {
            start()
        } else if (!registered) {
            registerApp()
        } else {
            pendingAddress = null
            connectAddressNow(address)
        }
    }

    private fun connectAddressNow(address: String) {
        val hd = hidDevice ?: return
        if (!registered) return
        val dev = try {
            adapter?.bondedDevices?.firstOrNull { it.address == address }
        } catch (_: Throwable) {
            null
        }
        if (dev == null) {
            onStatus("找不到已配对的设备（$address）")
            return
        }
        try {
            hd.connect(dev)
            onStatus("正在连接 ${dev.name ?: dev.address}…")
        } catch (_: SecurityException) {
            onStatus("缺少蓝牙连接权限（BLUETOOTH_CONNECT）")
        } catch (e: Throwable) {
            onStatus("蓝牙连接失败：${e.message}")
        }
    }

    private fun connectBondedDevice() {
        val hd = hidDevice ?: return
        if (!registered) return
        val targets = bondedDevices()
        val target = targets.firstOrNull()
        if (target == null) {
            onStatus("未找到已配对的电脑，请先在系统蓝牙中配对，然后重新进入蓝牙模式")
            return
        }
        try {
            hd.connect(target)
        } catch (_: SecurityException) {
            onStatus("缺少蓝牙连接权限（BLUETOOTH_CONNECT）")
        } catch (e: Throwable) {
            onStatus("蓝牙连接失败：${e.message}")
        }
    }

    private fun sendReport(reportId: Int, data: ByteArray) {
        val hd = hidDevice ?: return
        val dev = connectedDevice ?: return
        try {
            hd.sendReport(dev, reportId, data)
        } catch (_: Throwable) {
        }
    }

    override fun startVoice() {
        // 蓝牙免上位机模式无法使用豆包流式 ASR：语音键降级为电脑系统听写快捷键 Win+H
        triggerAction(
            "bt",
            "voice",
            "[{\"kind\":\"key\",\"spec\":\"WIN+H\"}]",
            ""
        )
        onStatus("蓝牙模式已发送系统听写快捷键 Win+H；中文豆包语音请切回 WiFi / USB 模式")
    }

    override fun endVoice() {}
    override fun cancelVoice() {}

    override fun triggerAction(
        presetId: String,
        actionId: String,
        stepsJson: String,
        hidFallback: String?
    ) {
        val encoded = try {
            RustCore.nativeEncodeHidMacro(stepsJson, hidFallback ?: "")
        } catch (_: Throwable) {
            ""
        }
        val obj = try {
            JSONObject(encoded)
        } catch (_: Throwable) {
            null
        }
        if (obj == null || !obj.optBoolean("ok", false)) {
            val err = obj?.optString("error")?.takeIf { it.isNotBlank() } ?: "无法编码该动作"
            onStatus(err)
            return
        }
        val frames = obj.optJSONArray("frames") ?: return
        sendFrames(frames)
    }

    /** 在串行发送线程上按帧延迟逐条发送 HID 报告（非阻塞 UI / 主线程）。 */
    private fun sendFrames(frames: JSONArray) {
        if (frames.length() == 0) return
        sendExecutor.execute {
            for (i in 0 until frames.length()) {
                val f = frames.optJSONObject(i) ?: continue
                val reportId = f.optInt("report_id", 1)
                val arr = f.optJSONArray("data") ?: continue
                val data = ByteArray(arr.length()) { j -> arr.optInt(j, 0).toByte() }
                val delay = f.optInt("delay_ms", 8)
                sendReport(reportId, data)
                if (delay > 0) {
                    try { Thread.sleep(delay.toLong()) } catch (_: InterruptedException) { break }
                }
            }
        }
    }

    override fun sendScroll(delta: Int) {
        if (connectedDevice == null) return
        val data = try {
            RustCore.nativeEncodeHidScroll(delta)
        } catch (_: Throwable) {
            null
        } ?: return
        sendExecutor.execute { sendReport(2, data) }
    }

    private fun buttonMask(button: String): Int = when (button.trim().lowercase()) {
        "left" -> 0x01
        "right" -> 0x02
        "middle" -> 0x04
        else -> 0
    }

    override fun sendMouseMove(dx: Int, dy: Int) {
        if (dx == 0 && dy == 0) return
        val data = try {
            RustCore.nativeEncodeHidMouseMove(dx, dy, buttonsState)
        } catch (_: Throwable) {
            return
        }
        if (data.size != 4) return
        sendExecutor.execute { sendReport(2, data) }
    }

    override fun sendMouseButton(button: String, down: Boolean) {
        val mask = buttonMask(button)
        if (mask == 0) return
        buttonsState = if (down) buttonsState or mask else buttonsState and mask.inv()
        val data = try {
            RustCore.nativeEncodeHidMouseButton(button, down)
        } catch (_: Throwable) {
            return
        }
        if (data.size != 4) return
        sendExecutor.execute { sendReport(2, data) }
    }

    override fun sendMouseClick(button: String, doubleClick: Boolean) {
        val encoded = try {
            RustCore.nativeEncodeHidMouseClick(button, doubleClick)
        } catch (_: Throwable) {
            return
        }
        val obj = try { JSONObject(encoded) } catch (_: Throwable) { return }
        if (!obj.optBoolean("ok", false)) {
            onStatus(obj.optString("error", "无法编码鼠标点击"))
            return
        }
        obj.optJSONArray("frames")?.let { sendFrames(it) }
    }

    override fun sendTypeText(text: String) {
        if (text.isEmpty()) return
        val steps = JSONArray().put(
            JSONObject().put("kind", "text").put("value", text)
        ).toString()
        val encoded = try {
            RustCore.nativeEncodeHidMacro(steps, "")
        } catch (_: Throwable) {
            return
        }
        val obj = try { JSONObject(encoded) } catch (_: Throwable) { return }
        if (!obj.optBoolean("ok", false)) {
            val msg = obj.optString("error", "无法编码该文本")
            onStatus(if (msg.contains("ASCII") || msg.contains("非 ASCII")) {
                "蓝牙 HID 模式仅支持 ASCII 文本，请切换到 WiFi / USB 模式输入中文"
            } else msg)
            return
        }
        obj.optJSONArray("frames")?.let { sendFrames(it) }
    }

    override fun sendKey(spec: String) {
        if (spec.isBlank()) return
        val steps = JSONArray().put(
            JSONObject().put("kind", "key").put("spec", spec)
        ).toString()
        val encoded = try {
            RustCore.nativeEncodeHidMacro(steps, "")
        } catch (_: Throwable) {
            return
        }
        val obj = try { JSONObject(encoded) } catch (_: Throwable) { return }
        if (!obj.optBoolean("ok", false)) {
            onStatus(obj.optString("error", "无法编码按键：$spec"))
            return
        }
        obj.optJSONArray("frames")?.let { sendFrames(it) }
    }

    override fun selectPreset(presetId: String, locked: Boolean) {
        // 蓝牙模式无上位机：模板选择完全在手机本地生效（MainActivity 处理）
    }

    override fun setAutoFollow(enabled: Boolean) {
        // 蓝牙模式无 PC 前景窗口，自动跟随不适用
    }

    override fun disconnect() {
        val hd = hidDevice
        if (hd != null) {
            try { connectedDevice?.let { hd.disconnect(it) } } catch (_: Throwable) {}
            try { if (registered) hd.unregisterApp() } catch (_: Throwable) {}
        }
        connectedDevice = null
        registered = false
    }

    /** 彻底释放：注销 HID 应用、关闭 profile proxy、停止线程池。 */
    fun shutdown() {
        val oldProxy = hidDevice
        disconnect()
        try {
            if (oldProxy != null) {
                adapter?.closeProfileProxy(BluetoothProfile.HID_DEVICE, oldProxy)
            }
        } catch (_: Throwable) {}
        hidDevice = null
        try { sendExecutor.shutdownNow() } catch (_: Throwable) {}
        try { executor.shutdownNow() } catch (_: Throwable) {}
        try { mainExecutor.shutdownNow() } catch (_: Throwable) {}
    }
}
