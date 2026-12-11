package com.copperlamp.coppergolem.game

import android.app.ActivityManager
import android.app.ApplicationExitInfo
import android.content.Context
import android.os.Build
import android.util.Log
import androidx.annotation.RequiresApi
import java.util.concurrent.Executors

/** Snapshot the OS exit reason in the launcher process, not the process that may crash. */
object CopperGameExitHistory {
    private val worker = Executors.newSingleThreadExecutor()

    fun capture(context: Context) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return
        val app = context.applicationContext
        worker.execute {
            runCatching { captureSupported(app) }
                .onFailure { Log.w("CopperExitHistory", "无法读取进程退出原因", it) }
        }
    }

    @RequiresApi(Build.VERSION_CODES.R)
    private fun captureSupported(context: Context) {
        val manager = context.getSystemService(ActivityManager::class.java) ?: return
        val recent = manager.getHistoricalProcessExitReasons(context.packageName, 0, 24)
            .filter { it.processName == "${context.packageName}:game" }
            .sortedWith(compareBy({ it.timestamp }, { it.pid }))
        val prefs = context.getSharedPreferences("copper-exit-history", Context.MODE_PRIVATE)
        val lastTime = prefs.getLong("timestamp", 0L)
        val lastPid = prefs.getInt("pid", 0)
        var latest: ApplicationExitInfo? = null
        for (exit in recent) {
            if (exit.timestamp < lastTime || (exit.timestamp == lastTime && exit.pid <= lastPid)) continue
            val reason = when (exit.reason) {
                ApplicationExitInfo.REASON_CRASH -> "java-crash"
                ApplicationExitInfo.REASON_CRASH_NATIVE -> "native-crash"
                ApplicationExitInfo.REASON_SIGNALED -> "signal"
                ApplicationExitInfo.REASON_LOW_MEMORY -> "low-memory"
                ApplicationExitInfo.REASON_ANR -> "anr"
                ApplicationExitInfo.REASON_EXIT_SELF -> "exit-self"
                ApplicationExitInfo.REASON_USER_REQUESTED -> "user-requested"
                else -> "other"
            }
            if (!CopperGameLifecycleLog.record(context, "game-process-exit",
                "gamePid=${exit.pid} timestamp=${exit.timestamp} reason=$reason(${exit.reason}) status=${exit.status}")) break
            latest = exit
        }
        latest?.let { prefs.edit().putLong("timestamp", it.timestamp).putInt("pid", it.pid).apply() }
    }
}
