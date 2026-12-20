package com.copperlamp.coppergolem

import android.content.Context
import java.io.File

/**
 * 数据根目录提示：让 Rust 内核与游戏进程都知道"这次运行该用哪个根"。
 *
 * `Application.onCreate` 早于 Tauri 的 `WryActivity`（也就是早于 Rust 内核启动），
 * 在这里把 `getExternalFilesDir(null)` 写成一行文本提示，Rust 侧读同一份文件。
 * 不用 JNI 传值：提示文件在进程被杀、冷启动后依然有效，且游戏进程能独立读到，
 * 不必再为"游戏侧从哪拿路径"另建一条握手链路。
 *
 * 外部存储不可用（如未解锁的直启、被卸载的存储卷）时不写提示，Rust 自动回退
 * 应用内部存储——两侧都以"没有提示 = 内部根"为约定，不会各拿一半。
 */
object AndroidStorageRoot {
    /** Stable internal control files; never relocated along with launcher data. */
    fun bridgeDir(context: Context): File = File(context.applicationContext.dataDir, "copper-android-bridge")

    private const val HINT = "copper-storage-root.txt"

    /** 提示文件位置：`<dataDir>/copper-storage-root.txt`，永远在内部存储上。 */
    fun hintFile(context: Context): File = File(context.dataDir, HINT)

    /**
     * 仅由启动器进程在 `Application.onCreate` 调用：写入或清除提示。
     *
     * 写临时文件再改名，避免进程在写入中途被杀留下半个路径。
     */
    fun prepare(context: Context) {
        val external = context.getExternalFilesDir(null)
        val hint = hintFile(context)
        if (external == null) {
            runCatching { hint.delete() }
            return
        }
        val target = external.absolutePath
        if (runCatching { hint.readText() }.getOrNull()?.trim() == target) return
        runCatching {
            val temp = File(hint.parentFile, "$HINT.tmp")
            temp.writeText(target)
            if (!temp.renameTo(hint)) {
                temp.delete()
                hint.writeText(target)
            }
        }
    }

    fun acquireGameWriter(context: Context): Boolean {
        System.loadLibrary("copper_core_lib")
        return nativeAcquireGameWriter(context.dataDir.absolutePath)
    }

    @JvmStatic private external fun nativeAcquireGameWriter(dataDir: String): Boolean

    /** The kernel publishes this only after opening the selected data root. */
    fun activeRoot(context: Context): File {
        val raw = File(bridgeDir(context), "active-root").readText().trim()
        require(raw.startsWith("/")) { "未找到已确认的安卓数据目录" }
        return File(raw)
    }
}
