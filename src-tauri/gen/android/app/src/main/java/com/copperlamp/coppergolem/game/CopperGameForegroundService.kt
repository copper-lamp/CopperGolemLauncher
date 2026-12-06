package com.copperlamp.coppergolem.game

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.wifi.WifiManager
import android.os.Build
import android.os.IBinder
import android.os.PowerManager
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat
import com.copperlamp.coppergolem.R

/**
 * 游戏会话前台服务。
 *
 * 游戏运行在独立的 `:game` 进程里。外部账号授权会拉起浏览器，此时整个游戏进程
 * 降为后台进程；游戏内存占用大，很容易被系统回收。一旦被回收，XAL 的授权回调
 * 只能落到一个没有加载原生运行时的冷进程里，表现为「游戏退出、回到启动器、
 * 登录没有完成」。
 *
 * 因此把服务声明在 `:game` 进程（见 AndroidManifest），让游戏进程在授权期间
 * 保持前台优先级。服务生命周期严格等于游戏 Activity 生命周期：进入游戏前启动，
 * 游戏 Activity 销毁时停止；用户主动退出游戏时一并结束，不做伪保活。
 */
class CopperGameForegroundService : Service() {
    private var wakeLock: PowerManager.WakeLock? = null
    private var wifiLock: WifiManager.WifiLock? = null

    override fun onCreate() {
        super.onCreate()
        runCatching { createNotificationChannel() }
        CopperGameLifecycleLog.record(this, "fgs-create")
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        // 这个服务与游戏同处 :game 进程：任何逃逸出去的异常都会连带杀死正在运行的游戏，
        // 所以整段都必须在 catch 里收口，只记录不抛出。
        try {
            acquireBackgroundLocks()
            val notification = createNotification()
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                startForeground(
                    NOTIFICATION_ID,
                    notification,
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE,
                )
            } else {
                startForeground(NOTIFICATION_ID, notification)
            }
            CopperGameLifecycleLog.record(this, "fgs-foreground")
        } catch (error: Throwable) {
            // 前台服务起不来时不能让游戏跟着崩：释放锁并退出服务即可。
            Log.w(TAG, "无法进入前台服务状态", error)
            CopperGameLifecycleLog.record(this, "fgs-foreground-failed", error.javaClass.simpleName)
            runCatching { releaseBackgroundLocks() }
            stopSelf()
            return START_NOT_STICKY
        }
        return START_NOT_STICKY
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onDestroy() {
        CopperGameLifecycleLog.record(this, "fgs-destroy")
        runCatching { releaseBackgroundLocks() }
        super.onDestroy()
    }

    private fun acquireBackgroundLocks() {
        if (wakeLock?.isHeld != true) {
            val powerManager = getSystemService(PowerManager::class.java)
            wakeLock = powerManager?.newWakeLock(
                PowerManager.PARTIAL_WAKE_LOCK,
                "$packageName:GameSession",
            )?.apply {
                setReferenceCounted(false)
                acquire()
            }
        }

        if (wifiLock?.isHeld != true) {
            val wifiManager = applicationContext.getSystemService(WifiManager::class.java)
            wifiLock = wifiManager?.createWifiLock(
                WifiManager.WIFI_MODE_FULL_HIGH_PERF,
                "$packageName:GameSessionWifi",
            )?.apply {
                setReferenceCounted(false)
                acquire()
            }
        }
    }

    private fun releaseBackgroundLocks() {
        try {
            if (wifiLock?.isHeld == true) wifiLock?.release()
        } catch (_: Throwable) {
        } finally {
            wifiLock = null
        }

        try {
            if (wakeLock?.isHeld == true) wakeLock?.release()
        } catch (_: Throwable) {
        } finally {
            wakeLock = null
        }
    }

    private fun createNotificationChannel() {
        val manager = getSystemService(NotificationManager::class.java) ?: return
        val channel = NotificationChannel(
            CHANNEL_ID,
            getString(R.string.game_session_channel),
            NotificationManager.IMPORTANCE_LOW,
        ).apply {
            setShowBadge(false)
        }
        manager.createNotificationChannel(channel)
    }

    private fun createNotification(): Notification {
        // 游戏 Activity 存在时，REORDER_TO_FRONT + SINGLE_TOP 会复用实例并触发
        // onNewIntent；实例已被系统销毁时，必须带上交接令牌，否则 onCreate 认领失败。
        val gameIntent = Intent(this, CopperGameActivity::class.java).apply {
            addFlags(
                Intent.FLAG_ACTIVITY_NEW_TASK or
                    Intent.FLAG_ACTIVITY_REORDER_TO_FRONT or
                    Intent.FLAG_ACTIVITY_SINGLE_TOP,
            )
            CopperGameSession.activeToken()?.let { putExtra(CopperGameSession.EXTRA_HANDOFF, it) }
        }
        val contentIntent = PendingIntent.getActivity(
            this,
            0,
            gameIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_game_session)
            .setContentTitle(getString(R.string.game_session_title))
            .setContentText(getString(R.string.game_session_text))
            .setContentIntent(contentIntent)
            .setCategory(NotificationCompat.CATEGORY_SERVICE)
            .setPriority(NotificationCompat.PRIORITY_LOW)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .build()
    }

    companion object {
        private const val TAG = "CopperGameSession"
        private const val CHANNEL_ID = "copper_game_session"
        private const val NOTIFICATION_ID = 0x4D47

        /** 在进入游戏前调用；失败只记录日志，不阻断游戏启动。 */
        @JvmStatic
        fun start(context: Context) {
            try {
                ContextCompat.startForegroundService(
                    context.applicationContext,
                    Intent(context.applicationContext, CopperGameForegroundService::class.java),
                )
            } catch (error: Throwable) {
                Log.w(TAG, "无法启动游戏会话前台服务", error)
            }
        }

        /** 游戏 Activity 销毁时调用；进程即将退出，失败也无需处理。 */
        @JvmStatic
        fun stop(context: Context) {
            try {
                context.applicationContext.stopService(
                    Intent(context.applicationContext, CopperGameForegroundService::class.java),
                )
            } catch (error: Throwable) {
                Log.w(TAG, "无法停止游戏会话前台服务", error)
            }
        }
    }
}
