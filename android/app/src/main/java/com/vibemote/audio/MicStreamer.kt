package com.vibemote.audio

import android.annotation.SuppressLint
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder
import com.vibemote.bridge.RustCore
import java.util.concurrent.atomic.AtomicBoolean

/**
 * 16 kHz 单声道 PCM16 实时录音：优先 `VOICE_RECOGNITION` 音源，失败自动降级 `MIC`。
 * 每次读满 640B（20 ms）即交给 `feed`（默认送 `RustCore.nativeFeedPcm16` 走 WiFi/USB 同步 WS；
 * 蓝牙 SPP 传入自定义 feed，经 `RustCore.sppPcmFeed` 切帧后发二进制帧），并回传当前 RMS 电平给波形。
 */
class MicStreamer(
    private val onLevel: (Float) -> Unit,
    private val onError: (String) -> Unit = {},
    private val feed: (ByteArray) -> Float = { pcm ->
        try { RustCore.nativeFeedPcm16(pcm) } catch (_: Throwable) { 0f }
    }
) {
    companion object {
        const val SAMPLE_RATE = 16000
        private const val CHUNK_BYTES = 640
    }

    private val running = AtomicBoolean(false)
    private var thread: Thread? = null
    @Volatile
    private var record: AudioRecord? = null

    @SuppressLint("MissingPermission")
    private fun createRecord(source: Int): AudioRecord? {
        return try {
            val minBuf = AudioRecord.getMinBufferSize(
                SAMPLE_RATE,
                AudioFormat.CHANNEL_IN_MONO,
                AudioFormat.ENCODING_PCM_16BIT
            )
            val bufSize = maxOf(minBuf, CHUNK_BYTES * 8)
            val rec = AudioRecord(
                source,
                SAMPLE_RATE,
                AudioFormat.CHANNEL_IN_MONO,
                AudioFormat.ENCODING_PCM_16BIT,
                bufSize
            )
            if (rec.state == AudioRecord.STATE_INITIALIZED) rec else {
                try { rec.release() } catch (_: Throwable) {}
                null
            }
        } catch (_: Throwable) {
            null
        }
    }

    fun start() {
        if (!running.compareAndSet(false, true)) return
        thread = Thread({
            val rec = createRecord(MediaRecorder.AudioSource.VOICE_RECOGNITION)
                ?: createRecord(MediaRecorder.AudioSource.MIC)
            if (rec == null) {
                running.set(false)
                onError("麦克风初始化失败（可能被其他应用占用、设备无音频输入，或系统未允许麦克风访问）")
                return@Thread
            }
            record = rec
            try {
                rec.startRecording()
                val buf = ByteArray(CHUNK_BYTES)
                while (running.get()) {
                    var read = 0
                    while (read < CHUNK_BYTES && running.get()) {
                        val n = rec.read(buf, read, CHUNK_BYTES - read)
                        if (n < 0) {
                            running.set(false)
                            onError("麦克风读取失败（错误码 $n）")
                            break
                        }
                        if (n == 0) {
                            Thread.sleep(2)
                            break
                        }
                        read += n
                    }
                    if (read > 0) {
                        val pcm = if (read == CHUNK_BYTES) buf.copyOf() else buf.copyOf(read)
                        val level = try {
                            feed(pcm)
                        } catch (_: Throwable) {
                            0f
                        }
                        onLevel(level)
                    }
                }
            } catch (_: Throwable) {
                // 录音线程被 stop() 打断或设备占用：静默退出
            } finally {
                try { rec.stop() } catch (_: Throwable) {}
                try { rec.release() } catch (_: Throwable) {}
                record = null
            }
        }, "vibemote-mic")
        thread?.start()
    }

    fun stop() {
        if (!running.compareAndSet(true, false)) return
        try { record?.stop() } catch (_: Throwable) {}
        val t = thread
        thread = null
        try { t?.join(600) } catch (_: Throwable) {}
    }
}
