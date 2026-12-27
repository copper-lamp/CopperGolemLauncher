package com.copperlamp.coppergolem.game

import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.os.Looper
import android.os.Handler
import com.copperlamp.coppergolem.network.vpn.CopperVpnService
import com.copperlamp.coppergolem.voice.CopperVoiceService
import com.copperlamp.coppergolem.MainActivity
import com.copperlamp.coppergolem.auth.CopperAuthBrowser
import java.lang.ref.WeakReference
import java.util.concurrent.CountDownLatch
import java.util.concurrent.FutureTask
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference

/** Native service owner, derived only from a published host generation, never from RPC data. */
internal data class AndroidSystemOwner(val module: String, val generation: String) {
    fun isActive() = CopperGameHostBridge.isSystemGenerationActive(this)
}

/** JNI entry point for Rust game launch requests; Activity ownership stays on the UI thread. */
object CopperGameHostBridge {
    private const val TAG = "CopperGameHostBridge"
    private val main = Handler(Looper.getMainLooper())
    private val consentPrompts = mutableMapOf<String, Pair<AndroidSystemOwner, android.app.AlertDialog>>()
    private var voicePrompt: Pair<AndroidSystemOwner, android.app.AlertDialog>? = null
    private var activity = WeakReference<MainActivity>(null)
    @Volatile private var application: android.content.Context? = null

    init {
        nativeRegisterBridge(CopperGameHostBridge::class.java)
    }

    @JvmStatic
    fun attach(host: MainActivity) {
        application = host.applicationContext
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

    internal fun isSystemGenerationActive(owner: AndroidSystemOwner): Boolean =
        nativeSystemGenerationActive(owner.module, owner.generation)

    private fun <T> onSystemMain(action: () -> T): T {
        if (Looper.myLooper() == Looper.getMainLooper()) return action()
        val task = FutureTask { action() }
        check(main.post(task)) { "Android resource main looper is unavailable" }
        try {
            return task.get(1_500, TimeUnit.MILLISECONDS)
        } finally {
            // Do not execute a request which timed out still queued behind other UI work.
            if (task.cancel(false)) main.removeCallbacks(task)
        }
    }

    private fun requireSystemHost(): MainActivity = checkNotNull(activity.get()).also {
        check(!it.isFinishing && !it.isDestroyed) { "Android host Activity is unavailable" }
    }

    @androidx.annotation.Keep
    @JvmStatic
    fun systemConsent(kind: String, requester: String, generation: String, prompt: Boolean): Int = onSystemMain {
            val owner = AndroidSystemOwner(requester, generation)
            check(owner.isActive()) { "The Android resource owner is no longer published" }
            val host = requireSystemHost()
            val vpn = if (kind == "vpn") android.net.VpnService.prepare(host) else null
            val granted = when (kind) {
                "vpn" -> vpn == null
                "microphone" -> host.checkSelfPermission(android.Manifest.permission.RECORD_AUDIO) ==
                    android.content.pm.PackageManager.PERMISSION_GRANTED
                else -> throw IllegalArgumentException("Unknown Android capability")
            }
            if (granted) 0
            else if (consentPrompts[kind]?.first == owner) 1
            else if (consentPrompts.containsKey(kind)) 2
            else if (prompt && host.hasWindowFocus()) {
                val dialog = android.app.AlertDialog.Builder(host)
                    .setTitle(if (kind == "vpn") "VPN" else host.getString(com.copperlamp.coppergolem.R.string.copper_microphone_consent))
                    .setMessage(host.getString(com.copperlamp.coppergolem.R.string.copper_system_consent_request, requester))
                    .setNegativeButton(android.R.string.cancel, null)
                    .setPositiveButton(android.R.string.ok) { _, _ ->
                        if (!owner.isActive() || host.isFinishing || host.isDestroyed) return@setPositiveButton
                        try {
                            if (kind == "vpn") {
                                android.net.VpnService.prepare(host)?.let { host.startActivityForResult(it, 4320) }
                            } else {
                                host.requestPermissions(arrayOf(android.Manifest.permission.RECORD_AUDIO), 4321)
                            }
                        } catch (error: RuntimeException) {
                            android.util.Log.w(TAG, "System consent could not be opened", error)
                        }
                    }.create()
                dialog.setOnDismissListener {
                    if (consentPrompts[kind]?.second === dialog) consentPrompts.remove(kind)
                }
                dialog.show()
                consentPrompts[kind] = owner to dialog
                1
            } else 2
    }

    @androidx.annotation.Keep
    @JvmStatic
    fun revokeSystemSessions(module: String, generation: String) {
        val owner = AndroidSystemOwner(module, generation)
        // Queue without waiting for the main thread, which may be blocked by a host lifecycle call.
        check(main.post {
            for ((kind, pending) in consentPrompts.toMap()) {
                if (pending.first == owner) {
                    consentPrompts.remove(kind)
                    pending.second.dismiss()
                }
            }
            if (voicePrompt?.first == owner) {
                val pending = voicePrompt?.second
                voicePrompt = null
                pending?.dismiss()
            }
            application?.let { context ->
                CopperVpnService.revoke(context, owner)
                CopperVoiceService.revoke(context, owner)
            }
        }) { "Android resource main looper is unavailable" }
    }

    @androidx.annotation.Keep
    @JvmStatic
    fun systemSessionsReclaimed(module: String, generation: String): Boolean = onSystemMain {
        val owner = AndroidSystemOwner(module, generation)
        !owner.isActive() && voicePrompt?.first != owner && consentPrompts.values.none { it.first == owner } &&
            CopperVpnService.isReclaimed(owner) && CopperVoiceService.isReclaimed(owner)
    }

    @androidx.annotation.Keep
    @JvmStatic
    fun systemSession(method: String, module: String, generation: String, raw: String): String {
        if (method == "android.vpn.session.exchange") {
            require(raw.length <= 24576)
            return CopperVpnService.exchange(AndroidSystemOwner(module, generation), org.json.JSONObject(raw)).toString()
        }
        require(raw.length <= 8192) { "Session arguments are too large" }
        val params = if (raw == "null") org.json.JSONObject() else org.json.JSONObject(raw)
        val vpn = method.startsWith("android.vpn.")
        val operation = method.substringAfterLast('.')
        return onSystemMain {
            val owner = AndroidSystemOwner(module, generation)
            check(owner.isActive()) { "The Android resource owner is no longer published" }
            val host = requireSystemHost()
            var response = org.json.JSONObject().put("state", "not_granted")
            fun dispatch(): org.json.JSONObject = if (vpn) {
                CopperVpnService.dispatch(host, owner, operation, params)
            } else {
                CopperVoiceService.dispatch(host, owner, operation, params)
            }
            if (!vpn && operation == "stop" && voicePrompt?.first == owner) {
                val pending = voicePrompt?.second
                voicePrompt = null
                pending?.dismiss()
            }
            if (vpn || operation != "start") {
                response = dispatch()
            } else if (!host.hasWindowFocus() || voicePrompt != null) {
                response.put("ok", false).put("error", "foreground_required_or_busy")
            } else {
                val uri = java.net.URI(params.getString("endpoint"))
                require(uri.scheme == "wss" && uri.host != null && uri.userInfo == null && uri.fragment == null && uri.rawQuery == null)
                val room = params.getString("room")
                require(room.matches(Regex("[A-Za-z0-9_.-]{1,128}")))
                val sharing = host.getString(if (params.optBoolean("shareWithGame"))
                    com.copperlamp.coppergolem.R.string.copper_voice_shared
                else com.copperlamp.coppergolem.R.string.copper_voice_private)
                var confirmed = false
                lateinit var dialog: android.app.AlertDialog
                fun startWhenFocused(attempt: Int) {
                    if (voicePrompt?.second !== dialog) return
                    if (!owner.isActive()) {
                        voicePrompt = null
                        return
                    }
                    if (!host.hasWindowFocus() && !host.isFinishing && !host.isDestroyed && attempt < 20) {
                        android.os.Handler(Looper.getMainLooper()).postDelayed({ startWhenFocused(attempt + 1) }, 50)
                        return
                    }
                    voicePrompt = null
                    val result = if (host.hasWindowFocus() && !host.isFinishing && !host.isDestroyed)
                        runCatching { dispatch() }.getOrNull() else null
                    if (result?.optBoolean("ok") != true) {
                        android.widget.Toast.makeText(host, com.copperlamp.coppergolem.R.string.copper_voice_retry, android.widget.Toast.LENGTH_LONG).show()
                    }
                }
                dialog = android.app.AlertDialog.Builder(host)
                    .setTitle(com.copperlamp.coppergolem.R.string.copper_microphone_consent)
                    .setMessage(host.getString(com.copperlamp.coppergolem.R.string.copper_voice_start, owner.module, uri.rawAuthority, room, sharing))
                    .setNegativeButton(android.R.string.cancel, null)
                    .setPositiveButton(android.R.string.ok) { _, _ ->
                        confirmed = true
                        android.os.Handler(Looper.getMainLooper()).post { startWhenFocused(0) }
                    }.create()
                voicePrompt = owner to dialog
                dialog.setOnDismissListener { if (!confirmed && voicePrompt?.second === dialog) voicePrompt = null }
                dialog.show()
                response.put("ok", true).put("state", "awaiting_consent")
            }
            response.toString()
        }
    }

    @JvmStatic private external fun nativeSystemGenerationActive(module: String, generation: String): Boolean
    @JvmStatic private external fun nativeRegisterHost(host: Activity)
    @JvmStatic private external fun nativeClearHost(host: Activity)
    @JvmStatic private external fun nativeRegisterBridge(bridge: Class<*>)
}
