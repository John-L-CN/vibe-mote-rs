package com.vibemote.transport

import android.annotation.SuppressLint
import android.bluetooth.BluetoothAdapter
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothManager
import android.bluetooth.BluetoothSocket
import android.content.Context
import android.os.Build
import android.os.Handler
import android.os.Looper
import com.vibemote.BuildConfig
import com.vibemote.audio.MicStreamer
import com.vibemote.bridge.RustCore
import org.json.JSONObject
import java.io.IOException
import java.io.InputStream
import java.util.UUID
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit

private data class BtSppParams(
    val address: String,
    val displayName: String,
    val pin: String,
    var token: String
)

private enum class BtSppResult {
    DROPPED,
    WELCOME_DROPPED,
    AUTH_FAILED
}

/**
 * 蓝牙 SPP 传输（Android 5.0+ / API 21+ 全系支持，无任何 `@RequiresApi` 限制）：
 * - 通过系统已配对电脑的蓝牙 MAC 地址建立 RFCOMM 串口：
 *   `device.createRfcommSocketToServiceRecord(UUID.fromString(RustCore.getBtSppUuid()))`；
 * - 帧协议与 PC `bt_server.rs` 100% 对齐：
 *   `[1B kind: 0x01=TEXT / 0x02=BINARY][4B u32 BE len][payload]`；
 * - 单写线程队列 + 单读线程循环；首帧 `hello` → 收 `welcome` 保存 Token / 刷新模板 →
 *   启动 10 秒 `ping`/`pong` 测 RTT；断线指数退避重连（500ms → 1s → 2s → 3s）；
 *   `auth_error` 停止重连并提示重新输入配对码；
 * - 语音链路：`MicStreamer` 16 kHz PCM16 → `RustCore.sppPcmFeed` 切 640B 帧 → 0x02 二进制帧，
 *   松手 `RustCore.sppPcmFlush` 后发 `voice_end`，豆包流式语音与 WiFi/USB 完全一致。
 */
@SuppressLint("MissingPermission")
class BtSppTransport(
    context: Context,
    private val callback: Callback
) : RemoteTransport {

    interface Callback {
        fun onConnectionChanged(state: String, host: String, rttMs: Int)
        fun onServerMessage(json: String)
        fun onLevel(level: Float)
        fun onMicError(message: String)
    }

    companion object {
        private const val KIND_TEXT = 0x01
        private const val KIND_BINARY = 0x02
        private const val MAX_FRAME_LEN = 256 * 1024
        private const val PCM_FRAME_BYTES = 640
        private const val HEARTBEAT_MS = 10_000L
        private val BACKOFF_MS = longArrayOf(500L, 1000L, 2000L, 3000L)
    }

    override val modeLabel: String = "蓝牙"

    private val appContext = context.applicationContext
    private val mainHandler = Handler(Looper.getMainLooper())
    private val adapter: BluetoothAdapter? =
        (appContext.getSystemService(Context.BLUETOOTH_SERVICE) as? BluetoothManager)?.adapter

    // ---- 会话状态（跨线程 volatile）----
    @Volatile
    private var params: BtSppParams? = null
    @Volatile
    private var connectGen: Int = 0
    @Volatile
    private var connected: Boolean = false
    @Volatile
    private var sessionSock: BluetoothSocket? = null
    @Volatile
    private var writeQueue: LinkedBlockingQueue<ByteArray>? = null

    private val mic = MicStreamer(
        onLevel = { level -> postLevel(level.coerceIn(0f, 1f)) },
        onError = { msg -> postMicError(msg) },
        feed = { pcm ->
            var level = 0f
            try {
                val out = RustCore.sppPcmFeed(pcm)
                var off = 0
                while (off + PCM_FRAME_BYTES <= out.size) {
                    val frame = out.copyOfRange(off, off + PCM_FRAME_BYTES)
                    enqueueFrame(KIND_BINARY, frame)
                    off += PCM_FRAME_BYTES
                }
                level = RustCore.sppPcmLevel()
            } catch (_: Throwable) {
            }
            level
        }
    )

    private fun postState(state: String, host: String, rttMs: Int) {
        mainHandler.post { callback.onConnectionChanged(state, host, rttMs) }
    }

    private fun postMessage(json: String) {
        mainHandler.post { callback.onServerMessage(json) }
    }

    private fun postLevel(level: Float) {
        mainHandler.post { callback.onLevel(level) }
    }

    private fun postMicError(message: String) {
        mainHandler.post { callback.onMicError(message) }
    }

    /** 连接目标：系统已配对电脑的蓝牙 MAC 地址 + 6 位配对码 / 已保存 Token。 */
    fun connect(address: String, displayName: String, pin: String, token: String) {
        val cleanAddress = address.trim()
        if (cleanAddress.isEmpty()) {
            postState("disconnected", displayName, 0)
            return
        }
        val saved = ConnectionPrefs.token(appContext)
        val initialToken = token.trim().ifEmpty { saved }
        params = BtSppParams(
            address = cleanAddress,
            displayName = displayName.trim(),
            pin = pin.trim(),
            token = initialToken
        )
        connected = false
        connectGen += 1
        val gen = connectGen
        Thread({ connectLoop(gen) }, "vibemote-bt-connect").apply {
            isDaemon = true
            start()
        }
    }

    private fun findBondedDevice(address: String): BluetoothDevice? {
        return try {
            adapter?.bondedDevices?.firstOrNull { it.address.equals(address, ignoreCase = true) }
        } catch (_: Throwable) {
            null
        }
    }

    private fun cancelDiscovery() {
        try { adapter?.cancelDiscovery() } catch (_: Throwable) {}
    }

    private fun safeClose(sock: BluetoothSocket?) {
        try { sock?.close() } catch (_: Throwable) {}
    }

    private fun sleepBackoff(gen: Int, ms: Long): Boolean {
        var remaining = ms
        while (remaining > 0 && gen == connectGen) {
            val step = minOf(remaining, 100L)
            try {
                Thread.sleep(step)
            } catch (_: InterruptedException) {
                return false
            }
            remaining -= step
        }
        return gen == connectGen
    }

    /** 连接主循环：RFCOMM 建链 → 协议会话 → 失败按 500/1000/2000/3000ms 退避重连。 */
    private fun connectLoop(gen: Int) {
        val p = params ?: return
        var hostDisplay = p.displayName.ifBlank { p.address }
        var backoffIdx = 0
        while (gen == connectGen) {
            postState(if (backoffIdx == 0) "connecting" else "reconnecting", hostDisplay, 0)
            val device = findBondedDevice(p.address)
            if (device == null) {
                postState("disconnected", hostDisplay, 0)
                return
            }
            val sock: BluetoothSocket = try {
                cancelDiscovery()
                val uuid = try {
                    UUID.fromString(RustCore.getBtSppUuid())
                } catch (_: Throwable) {
                    UUID.fromString("b8c5e310-7d4a-4f2b-9a1e-5c8d3f2a0001")
                }
                device.createRfcommSocketToServiceRecord(uuid).also { it.connect() }
            } catch (_: Throwable) {
                if (gen != connectGen) return
                postState("reconnecting", hostDisplay, 0)
                val idx = backoffIdx.coerceIn(0, BACKOFF_MS.size - 1)
                backoffIdx = (idx + 1).coerceAtMost(BACKOFF_MS.size - 1)
                if (!sleepBackoff(gen, BACKOFF_MS[idx])) return
                continue
            }
            if (gen != connectGen) {
                safeClose(sock)
                return
            }

            val result = runSession(sock, gen, p, hostDisplay) { newHost -> hostDisplay = newHost }
            if (gen != connectGen) return
            if (result == BtSppResult.AUTH_FAILED) {
                connected = false
                postState("auth_failed", hostDisplay, 0)
                return
            }
            connected = false
            val waitMs = if (result == BtSppResult.WELCOME_DROPPED) {
                backoffIdx = 1
                BACKOFF_MS[0]
            } else {
                val idx = backoffIdx.coerceIn(0, BACKOFF_MS.size - 1)
                backoffIdx = (idx + 1).coerceAtMost(BACKOFF_MS.size - 1)
                BACKOFF_MS[idx]
            }
            postState("reconnecting", hostDisplay, 0)
            if (!sleepBackoff(gen, waitMs)) return
        }
    }

    /**
     * 单条 RFCOMM 连接协议会话：单写线程从阻塞队列取帧写出，调用线程负责单读循环。
     * 返回 `AUTH_FAILED` 时上层停止重连并提示重新输入配对码。
     */
    private fun runSession(
        sock: BluetoothSocket,
        gen: Int,
        p: BtSppParams,
        initialHost: String,
        onHost: (String) -> Unit
    ): BtSppResult {
        val input: InputStream
        val output: java.io.OutputStream
        try {
            input = sock.inputStream
            output = sock.outputStream
        } catch (_: Throwable) {
            safeClose(sock)
            return BtSppResult.DROPPED
        }

        val queue = LinkedBlockingQueue<ByteArray>()
        sessionSock = sock
        writeQueue = queue

        // 单写线程：队列里的帧按序写出（避免多个调用线程并发写同一 OutputStream）
        val writerThread = Thread({
            try {
                while (gen == connectGen && sessionSock === sock) {
                    val frame = queue.poll(150L, TimeUnit.MILLISECONDS) ?: continue
                    output.write(frame)
                    output.flush()
                }
            } catch (_: Throwable) {
            } finally {
                try { sock.close() } catch (_: Throwable) {}
            }
        }, "vibemote-bt-tx").apply {
            isDaemon = true
            start()
        }

        // 首帧 Hello（6 位配对码或持久 Token，与 WS 协议完全一致）
        val hello = JSONObject()
            .put("type", "hello")
            .put("device_name", Build.MODEL ?: "Android")
            .put("client_version", BuildConfig.VERSION_NAME)
            .put("token", p.token)
            .put("pin", p.pin)
        val helloOk = try {
            output.write(frameBytes(KIND_TEXT, hello.toString().toByteArray(Charsets.UTF_8)))
            output.flush()
            true
        } catch (_: Throwable) {
            false
        }
        if (!helloOk) {
            cleanupSession(sock)
            writerThread.interrupt()
            return BtSppResult.DROPPED
        }

        var hostDisplay = initialHost
        var gotWelcome = false
        var result = BtSppResult.DROPPED

        val pingRunnable = object : Runnable {
            override fun run() {
                if (gen == connectGen && connected) {
                    sendPing()
                    mainHandler.postDelayed(this, HEARTBEAT_MS)
                }
            }
        }

        try {
            while (gen == connectGen && sessionSock === sock) {
                val (kind, payload) = readFrame(input) ?: break
                if (kind != KIND_TEXT) continue
                val text = String(payload, Charsets.UTF_8)
                val obj = try {
                    JSONObject(text)
                } catch (_: Throwable) {
                    continue
                }
                when (obj.optString("type")) {
                    "welcome" -> {
                        gotWelcome = true
                        val newToken = obj.optString("token")
                        if (newToken.isNotBlank()) {
                            p.token = newToken
                            ConnectionPrefs.saveToken(appContext, newToken)
                        }
                        val serverName = obj.optString("host_name")
                        if (serverName.isNotBlank()) {
                            hostDisplay = serverName
                            onHost(hostDisplay)
                        }
                        connected = true
                        postState("connected", hostDisplay, 0)
                        postMessage(text)
                        // 连接建立后立即发一次心跳，并每 10 秒 ping/pong 计算 RTT
                        sendPing()
                        mainHandler.postDelayed(pingRunnable, HEARTBEAT_MS)
                    }
                    "auth_error" -> {
                        postMessage(text)
                        result = BtSppResult.AUTH_FAILED
                        break
                    }
                    "pong" -> {
                        val ts = obj.optLong("ts", 0L)
                        val rtt = if (ts > 0L) {
                            (System.currentTimeMillis() - ts)
                                .coerceIn(0L, Int.MAX_VALUE.toLong())
                                .toInt()
                        } else {
                            0
                        }
                        postState("connected", hostDisplay, rtt)
                        postMessage(text)
                    }
                    else -> postMessage(text)
                }
            }
            if (gen == connectGen && result != BtSppResult.AUTH_FAILED && gotWelcome) {
                result = BtSppResult.WELCOME_DROPPED
            }
        } catch (_: Throwable) {
            if (result != BtSppResult.AUTH_FAILED && gotWelcome) {
                result = BtSppResult.WELCOME_DROPPED
            }
        } finally {
            mainHandler.removeCallbacks(pingRunnable)
            connected = false
            cleanupSession(sock)
            writerThread.interrupt()
            try {
                writerThread.join(500L)
            } catch (_: Throwable) {
            }
        }
        return result
    }

    private fun cleanupSession(sock: BluetoothSocket) {
        if (sessionSock === sock) {
            sessionSock = null
            writeQueue = null
        }
        safeClose(sock)
    }

    private fun sendPing() {
        sendText(JSONObject().put("type", "ping").put("ts", System.currentTimeMillis()))
    }

    private fun sendText(obj: JSONObject) {
        enqueueFrame(KIND_TEXT, obj.toString().toByteArray(Charsets.UTF_8))
    }

    private fun enqueueFrame(kind: Int, payload: ByteArray) {
        if (payload.size > MAX_FRAME_LEN) return
        val q = writeQueue ?: return
        q.offer(frameBytes(kind, payload))
    }

    private fun frameBytes(kind: Int, payload: ByteArray): ByteArray {
        val out = ByteArray(5 + payload.size)
        out[0] = kind.toByte()
        val len = payload.size
        out[1] = ((len ushr 24) and 0xFF).toByte()
        out[2] = ((len ushr 16) and 0xFF).toByte()
        out[3] = ((len ushr 8) and 0xFF).toByte()
        out[4] = (len and 0xFF).toByte()
        System.arraycopy(payload, 0, out, 5, len)
        return out
    }

    private fun readFully(input: InputStream, buf: ByteArray): Boolean {
        var off = 0
        while (off < buf.size) {
            val n = input.read(buf, off, buf.size - off)
            if (n < 0) return false
            if (n == 0) continue
            off += n
        }
        return true
    }

    private fun readFrame(input: InputStream): Pair<Int, ByteArray>? {
        val head = ByteArray(5)
        if (!readFully(input, head)) return null
        val kind = head[0].toInt() and 0xFF
        if (kind != KIND_TEXT && kind != KIND_BINARY) {
            throw IOException("未知帧类型：0x%02x".format(kind))
        }
        val len = ((head[1].toInt() and 0xFF) shl 24) or
            ((head[2].toInt() and 0xFF) shl 16) or
            ((head[3].toInt() and 0xFF) shl 8) or
            (head[4].toInt() and 0xFF)
        if (len < 0 || len > MAX_FRAME_LEN) {
            throw IOException("帧负载超限：$len")
        }
        val payload = ByteArray(len)
        if (len > 0 && !readFully(input, payload)) return null
        return kind to payload
    }

    // ---- 语音链路 ----

    override fun startVoice() {
        if (!connected) return
        RustCore.sppPcmReset()
        sendText(
            JSONObject()
                .put("type", "voice_start")
                .put("sample_rate", 16000)
                .put("channels", 1)
                .put("format", "pcm_s16le")
        )
        mic.start()
    }

    override fun endVoice() {
        mic.stop()
        try {
            val tail = RustCore.sppPcmFlush()
            var off = 0
            while (off + PCM_FRAME_BYTES <= tail.size) {
                enqueueFrame(KIND_BINARY, tail.copyOfRange(off, off + PCM_FRAME_BYTES))
                off += PCM_FRAME_BYTES
            }
        } catch (_: Throwable) {
        }
        sendText(JSONObject().put("type", "voice_end"))
    }

    override fun cancelVoice() {
        mic.stop()
        RustCore.sppPcmReset()
        sendText(JSONObject().put("type", "voice_cancel"))
    }

    // ---- 动作 / 触控 / 模板（与 WiFi/USB 共用同一套 ClientMsg JSON）----

    override fun triggerAction(presetId: String, actionId: String, stepsJson: String) {
        sendText(
            JSONObject()
                .put("type", "action_trigger")
                .put("preset_id", presetId)
                .put("action_id", actionId)
        )
    }

    override fun sendScroll(delta: Int) {
        sendText(JSONObject().put("type", "scroll").put("delta", delta))
    }

    override fun sendMouseMove(dx: Int, dy: Int) {
        sendText(JSONObject().put("type", "mouse_move").put("dx", dx).put("dy", dy))
    }

    override fun sendMouseButton(button: String, down: Boolean) {
        sendText(
            JSONObject()
                .put("type", "mouse_button")
                .put("button", button)
                .put("down", down)
        )
    }

    override fun sendMouseClick(button: String, doubleClick: Boolean) {
        sendText(
            JSONObject()
                .put("type", "mouse_click")
                .put("button", button)
                .put("double", doubleClick)
        )
    }

    override fun sendTypeText(text: String) {
        if (text.isEmpty()) return
        sendText(JSONObject().put("type", "type_text").put("text", text))
    }

    override fun sendKey(spec: String) {
        if (spec.isBlank()) return
        sendText(JSONObject().put("type", "key").put("spec", spec))
    }

    override fun selectPreset(presetId: String, locked: Boolean) {
        sendText(
            JSONObject()
                .put("type", "preset_select")
                .put("preset_id", presetId)
                .put("locked", locked)
        )
    }

    override fun setAutoFollow(enabled: Boolean) {
        sendText(JSONObject().put("type", "preset_auto_follow").put("enabled", enabled))
    }

    override fun updateAction(presetId: String, actionJson: String) {
        val action = try {
            JSONObject(actionJson)
        } catch (_: Throwable) {
            return
        }
        sendText(
            JSONObject()
                .put("type", "update_action")
                .put("preset_id", presetId)
                .put("action", action)
        )
    }

    override fun disconnect() {
        connectGen += 1
        connected = false
        try { mic.stop() } catch (_: Throwable) {}
        val sock = sessionSock
        sessionSock = null
        writeQueue = null
        safeClose(sock)
        postState("disconnected", "", 0)
    }
}
