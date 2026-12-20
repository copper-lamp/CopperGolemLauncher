package com.copperlamp.coppergolem.game

import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.os.Looper
import com.copperlamp.coppergolem.MainActivity
import com.copperlamp.coppergolem.auth.CopperAuthBrowser
import java.lang.ref.WeakReference
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference

/** JNI entry point for Rust game launch requests; Activity ownership stays on the UI thread. */
object CopperGameHostBridge {
    private const val TAG = "CopperGameHostBridge"
    private var activity = WeakReference<MainActivity>(null)

    init {
        nativeRegisterBridge(CopperGameHostBridge::class.java)
    }

    @JvmStatic
    fun attach(host: MainActivity) {
        activity = WeakReference(host)
        nativeRegisterHost(host)
    }

    @JvmStatic
    fun detach(host: MainActivity) {
        if (activity.get() === host) {
            activity.clear()
            nativeClearHost(host)
        }
    }

    @JvmStatic
    fun prepare(instance: String, connectUri: String?, nativeMods: Boolean, instanceDir: String?) {
        val host = activity.get()
            ?: throw IllegalStateException("启动器 Activity 不可用")
        if (host.isFinishing || host.isDestroyed) {
            throw IllegalStateException("启动器 Activity 正在关闭")
        }
        val failure = AtomicReference<Throwable?>(null)
        val completed = CountDownLatch(1)
        val launch = {
            try {
                val launchIntent = Intent(host, CopperGamePrepareActivity::class.java)
                    .putExtra(CopperGameInstance.EXTRA_INSTANCE, instance)
                    .putExtra(CopperGameInstance.EXTRA_INSTANCE_DIR, instanceDir)
                    .putExtra(CopperGameInstance.EXTRA_NATIVE_MODS, nativeMods)
                // Mojang MainActivity.processIntent 只在 ACTION_VIEW 下解析 minecraft:// URI；
                // 只设 data 不设 action，快速进入参数会被游戏静默忽略。
                connectUri?.let {
                    launchIntent.action = Intent.ACTION_VIEW
                    launchIntent.data = Uri.parse(it)
                }
                // 游戏必须在独立任务栈里运行：
                // 1) XAL 授权回调不会因为 singleTask 的启动器任务清栈而销毁游戏；
                // 2) 启动器 MainActivity 是 singleTask，游戏若与其同栈，点图标回启动器
                //    时会把游戏 Activity 清掉并触发进程退出。
                launchIntent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                host.startActivity(launchIntent)
            } catch (error: Throwable) {
                failure.set(error)
            } finally {
                completed.countDown()
            }
        }
        if (android.os.Looper.myLooper() == android.os.Looper.getMainLooper()) launch()
        else host.runOnUiThread(launch)

        if (!completed.await(10, TimeUnit.SECONDS)) {
            throw IllegalStateException("等待 Android 启动界面超时")
        }
        failure.get()?.let { throw IllegalStateException("无法打开游戏准备界面", it) }
    }

    /**
     * 打开 Microsoft 授权页：先尝试 Custom Tabs（临时会话，不复用浏览器登录态），
     * 再回退系统浏览器，最后回退应用内 WebView。
     */
    @JvmStatic
    fun openAuthUrl(url: String) {
        launchOnUi { host -> CopperAuthBrowser.open(host, url) }
    }

    /** 跳过外部浏览器，直接在应用内 WebView 打开设备码授权页。 */
    @JvmStatic
    fun openAuthUrlInApp(url: String) {
        launchOnUi { host -> CopperAuthBrowser.openInApp(host, url) }
    }

    /**
     * 打开内置授权码登录页。
     *
     * WebView 命中 [redirectUri] 时，把完整回调写入 [resultFile]，由 Rust 校验
     * state 并换取令牌；Kotlin 不接触任何令牌。
     */
    @JvmStatic
    fun openWebLogin(url: String, redirectUri: String, resultFile: String) {
        launchOnUi { host ->
            CopperAuthBrowser.openInApp(host, url, redirectUri, resultFile)
        }
    }

    /**
     * 在 UI 线程执行启动页动作，并同步等待结果。
     *
     * Rust 调用发生在任意线程，而 Activity 启动必须在主线程；等待上限只用于
     * 发现「主线程卡死」这种异常，不会把正常启动拖慢。
     */
    private fun launchOnUi(action: (MainActivity) -> Unit) {
        val host = activity.get()
            ?: throw IllegalStateException("启动器 Activity 不可用")
        if (host.isFinishing || host.isDestroyed) {
            throw IllegalStateException("启动器 Activity 正在关闭")
        }
        val failure = AtomicReference<Throwable?>(null)
        val completed = CountDownLatch(1)
        val launch = {
            try {
                action(host)
            } catch (error: Throwable) {
                failure.set(error)
            } finally {
                completed.countDown()
            }
        }
        if (Looper.myLooper() == Looper.getMainLooper()) launch()
        else host.runOnUiThread(launch)

        if (!completed.await(10, TimeUnit.SECONDS)) {
            throw IllegalStateException("等待 Android 打开授权页超时")
        }
        failure.get()?.let { throw IllegalStateException("无法打开授权页", it) }
    }

    @JvmStatic private external fun nativeRegisterHost(host: Activity)
    @JvmStatic private external fun nativeClearHost(host: Activity)
    @JvmStatic private external fun nativeRegisterBridge(bridge: Class<*>)
}
