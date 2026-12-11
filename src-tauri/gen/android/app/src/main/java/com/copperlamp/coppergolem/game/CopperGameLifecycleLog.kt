package com.copperlamp.coppergolem.game

import android.content.Context
import android.os.Process
import android.os.SystemClock
import java.io.File
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

/**
 * 游戏宿主进程生命周期落盘日志。
 *
 * `:game` 进程被回收、被重建、被自己 `exitProcess` 掉，在没有 adb 的情况下只能靠
 * 落盘证据区分。这里把进程启动、Activity 生命周期、交接认领结果、前台服务与
 * XAL 重定向全部追加到应用私有目录，用户复现后导出即可定位。
 *
 * 写入目标固定为 `applicationContext.filesDir`：游戏 Activity 覆写了 `getFilesDir`
 * 指向实例目录，直接用 `applicationContext` 才能拿到稳定的应用级路径。
 * 任何失败都不得影响游戏启动。
 */
object CopperGameLifecycleLog {
    private const val FILE_NAME = "copper-game-lifecycle.log"
    private const val MAX_BYTES = 512L * 1024L
    private val format = SimpleDateFormat("MM-dd HH:mm:ss.SSS", Locale.US)

    @Synchronized
    fun record(context: Context?, event: String, detail: String? = null): Boolean {
        if (context == null) return false
        try {
            val dir = context.applicationContext.filesDir ?: return false
            if (!dir.exists()) dir.mkdirs()
            val file = File(dir, FILE_NAME)
            if (file.exists() && file.length() > MAX_BYTES) {
                // 保留尾部：现场最有价值的是最近一次复现。
                val tail = file.readLines().takeLast(200)
                file.writeText(tail.joinToString("\n", postfix = "\n"))
            }
            val suffix = if (detail.isNullOrEmpty()) "" else " $detail"
            val line = "${format.format(Date())} pid=${Process.myPid()} " +
                "uptime=${SystemClock.elapsedRealtime()}ms $event$suffix"
            file.appendText(line + "\n")
            return true
        } catch (_: Throwable) {
            // 诊断日志失败不能影响游戏。
            return false
        }
    }

    fun path(context: Context): File = File(context.applicationContext.filesDir, FILE_NAME)
}
