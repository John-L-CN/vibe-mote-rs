package com.vibemote.service

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.os.Build
import android.os.IBinder
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat
import com.vibemote.R
import com.vibemote.bridge.RustCore
import com.vibemote.transport.ConnectionPrefs
import com.vibemote.ui.MainActivity

/**
 * WiFi / USB 连接活跃期间的极简前台保活服务：
 * - 低优先级静默常驻通知（带「断开」按钮），降低旧 ROM 杀进程断连概率；
 * - 监听网络恢复（onLost → onAvailable）自动通知 RustCore 立即重连。
 */
class ConnectionService : Service() {
    companion object {
        private const val TAG = "ConnectionService"
        const val CHANNEL_ID = "vibemote_connection"
        const val NOTIF_ID = 18788
        const val ACTION_UPDATE = "com.vibemote.action.UPDATE"
        const val ACTION_DISCONNECT = "com.vibemote.action.DISCONNECT"
        const val EXTRA_TEXT = "text"

        fun start(context: Context, text: String) {
            val intent = Intent(context, ConnectionService::class.java)
                .putExtra(EXTRA_TEXT, text)
            try {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                    ContextCompat.startForegroundService(context, intent)
                } else {
                    context.startService(intent)
                }
            } catch (_: Throwable) {
            }
        }

        fun update(context: Context, text: String) {
            val intent = Intent(context, ConnectionService::class.java)
                .setAction(ACTION_UPDATE)
                .putExtra(EXTRA_TEXT, text)
            try {
                context.startService(intent)
            } catch (_: Throwable) {
            }
        }

        fun stop(context: Context) {
            try {
                context.stopService(Intent(context, ConnectionService::class.java))
            } catch (_: Throwable) {
            }
        }
    }

    private var networkCallback: ConnectivityManager.NetworkCallback? = null
    private var networkLost = false

    override fun onCreate() {
        super.onCreate()
        createChannel()
        registerNetworkCallback()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_DISCONNECT) {
            try { RustCore.nativeDisconnect() } catch (_: Throwable) {}
            ConnectionPrefs.markDisconnected(this)
            stopSelf()
            return START_NOT_STICKY
        }
        val text = intent?.getStringExtra(EXTRA_TEXT) ?: "VibeMote 手机遥控保活中"
        try {
            startForeground(NOTIF_ID, buildNotification(text))
        } catch (e: SecurityException) {
            Log.w(TAG, "startForeground denied, stopping service: ${e.message}")
            stopSelf()
            return START_NOT_STICKY
        } catch (e: IllegalStateException) {
            Log.w(TAG, "startForeground failed, stopping service: ${e.message}")
            stopSelf()
            return START_NOT_STICKY
        }
        return START_STICKY
    }

    private fun buildNotification(text: String): Notification {
        val flags = PendingIntent.FLAG_UPDATE_CURRENT or
            (if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) PendingIntent.FLAG_IMMUTABLE else 0)
        val open = PendingIntent.getActivity(
            this, 0, Intent(this, MainActivity::class.java), flags
        )
        val disconnect = PendingIntent.getService(
            this, 1,
            Intent(this, ConnectionService::class.java).setAction(ACTION_DISCONNECT),
            flags
        )
        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_mic)
            .setContentTitle("VibeMote 手机遥控")
            .setContentText(text)
            .setContentIntent(open)
            .setOngoing(true)
            .setSilent(true)
            .setPriority(NotificationCompat.PRIORITY_LOW)
            .addAction(0, "断开", disconnect)
            .build()
    }

    private fun createChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val nm = getSystemService(NotificationManager::class.java) ?: return
            val channel = NotificationChannel(
                CHANNEL_ID,
                "连接保活",
                NotificationManager.IMPORTANCE_LOW
            )
            channel.description = "保持手机与电脑的遥控连接"
            channel.setShowBadge(false)
            nm.createNotificationChannel(channel)
        }
    }

    private fun registerNetworkCallback() {
        val cm = getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager ?: return
        val cb = object : ConnectivityManager.NetworkCallback() {
            override fun onLost(network: Network) {
                networkLost = true
            }

            override fun onAvailable(network: Network) {
                if (!networkLost) return
                networkLost = false
                val args = ConnectionPrefs.load(this@ConnectionService) ?: return
                if (args.mode != ConnectionPrefs.MODE_WIFI_USB) return
                // 网络恢复：立即通知 RustCore 触发即时重连（优先复用持久 Token）
                try {
                    RustCore.nativeConnect(
                        args.host,
                        args.port,
                        if (ConnectionPrefs.token(this@ConnectionService).isNotEmpty()) "" else args.pin,
                        ConnectionPrefs.token(this@ConnectionService),
                        Build.MODEL ?: "Android"
                    )
                } catch (_: Throwable) {
                }
            }
        }
        try {
            val request = NetworkRequest.Builder()
                .addCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
                .build()
            cm.registerNetworkCallback(request, cb)
            networkCallback = cb
        } catch (_: Throwable) {
        }
    }

    override fun onDestroy() {
        try {
            val cm = getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
            networkCallback?.let { cm?.unregisterNetworkCallback(it) }
        } catch (_: Throwable) {
        }
        networkCallback = null
        super.onDestroy()
    }

    override fun onBind(intent: Intent?): IBinder? = null
}
