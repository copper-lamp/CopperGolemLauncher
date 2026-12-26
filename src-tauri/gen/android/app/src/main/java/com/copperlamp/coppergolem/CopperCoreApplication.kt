package com.copperlamp.coppergolem

import android.app.Application
import android.content.Context
import com.copperlamp.coppergolem.game.CopperGameLifecycleLog
import com.copperlamp.coppergolem.game.CopperGameProcess
import android.util.Log
import com.copperlamp.coppergolem.nativebackend.CopperNativeBackendBridge
import com.copperlamp.coppergolem.nativebackend.CopperNativeBackendProcesses
import com.copperlamp.coppergolem.play.CopperPlayBridge
import com.copperlamp.coppergolem.secret.SecretStoreBridge

/**
 * 启动器进程级初始化。
 *
 * 存在的唯一理由是**初始化顺序**：凭证存储必须在任何账户读写之前拿到
 * `Context`，而账户读写可能发生在 Rust 内核启动阶段（早于任何 Activity）。
 * `Application.onCreate` 是安卓保证「早于一切组件」的唯一位置。
 *
 * 这里刻意不做别的初始化：路径、日志、数据库都归 Rust 内核，Kotlin 侧只保留
 * 「安卓机制」相关的绑定（与 docs/安卓适配-LeviLaunchroid调研与三功能方案.md
 * 2.3 的职责划分一致）。
 */
class CopperCoreApplication : Application() {
    private companion object {
        private const val TAG = "CopperCoreApplication"

        /** 与 Tauri 生成的 `Rust.<clinit>` 里 `System.loadLibrary` 的参数保持一致。 */
        private const val LIBRARY_NAME = "copper_core_lib"
    }

    override fun attachBaseContext(base: Context) {
        super.attachBaseContext(base)
        if (CopperGameProcess.isCurrent(this)) CopperGameProcess.configureWebView()
    }

    override fun onCreate() {
        super.onCreate()
        if (CopperNativeBackendProcesses.isWorker(this)) return
        val gameProcess = CopperGameProcess.isCurrent(this)
        // 数据根提示必须先落盘：Rust 内核在 Activity 阶段启动，晚于这里。
        // 游戏进程只读不写——它可能先于启动器被系统拉起。
        if (!gameProcess) AndroidStorageRoot.prepare(this)
        // 进程级证据：`:game` 进程每次冷启动都会留下一条，用来区分「进程被回收后重启」
        // 与「进程一直存活」。没有 adb 时这是唯一能确认游戏是否被杀的记录。
        CopperGameLifecycleLog.record(
            this,
            "process-start",
            if (gameProcess) "process=game" else "process=launcher",
        )
        if (gameProcess) return

        // 顺序是硬约束，不能调换。
        //
        // SecretStoreBridge 的 `init` 块会调用 native 的 nativeRegisterBridge 交接桥类，
        // 而该符号由 libcopper_core_lib.so 提供。Application.onCreate 早于 WryActivity，
        // 若不在这里先把库加载起来，init 块就会在库加载之前调用 native 方法而
        // UnsatisfiedLinkError 失败——**且 `init` 块一生只执行一次**，之后即便 Rust
        // 自己把库加载完毕，桥类也再无机会交接，Keystore 将在整个进程内永久不可用
        // （真机实测现象见 docs/安卓端调试.md）。
        //
        // 这里显式「先加载、再初始化」；之后 Rust.<clinit> 的同名 loadLibrary 命中
        // 系统已加载缓存，是幂等的。
        try {
            System.loadLibrary(LIBRARY_NAME)
            CopperNativeBackendBridge.initialize(this)
        } catch (error: UnsatisfiedLinkError) {
            Log.e(TAG, "加载原生库或注册扩展桥失败: ${error.message}")
        }

        SecretStoreBridge.initialize(this)

        // Play 桥同样依赖已加载的原生库：它的 `init` 块要交接对象给 Rust。
        // 必须在库加载之后调用；Application 上下文足够启动登录 Activity。
        CopperPlayBridge.initialize(this)

        // 更新通道：系统安装器需要 Application 上下文（内核在 Rust 工作线程触发，
        // 拿不到 Activity），见 CopperApkInstaller。
        CopperApkInstaller.attach(this)
    }
}
