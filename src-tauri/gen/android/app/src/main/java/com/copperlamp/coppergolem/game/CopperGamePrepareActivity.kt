package com.copperlamp.coppergolem.game

import android.app.Activity
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Color
import android.graphics.drawable.ColorDrawable
import android.graphics.drawable.GradientDrawable
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.util.TypedValue
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.widget.Button
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.ScrollView
import android.widget.TextView
import com.microsoft.xal.androidjava.Storage
import com.microsoft.xal.crypto.Ecdsa
import org.json.JSONObject
import java.io.File
import java.text.SimpleDateFormat
import java.util.ArrayDeque
import java.util.Date
import java.util.Locale
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean

/**
 * 启动准备界面。
 *
 * 原生库解压 + 镜像重写 + 引导 gxcore 在 arm64 上通常要数秒到数十秒，
 * 必须有可见进度与可复制的错误日志：这些阶段完全没有游戏画面，
 * 失败时若只留一个黑屏，用户和开发者都无法定位。
 *
 * 流程：`onCreate` 先渲染界面并等首帧，再在后台线程执行
 * [CopperGameRuntimePreparer]，成功后进入 [CopperGameActivity] 并 finish 自己。
 */
class CopperGamePrepareActivity : Activity(), CopperGameRuntimePreparer.ProgressListener {
    private val mainHandler = Handler(Looper.getMainLooper())
    private val executor = Executors.newSingleThreadExecutor()
    private val timeFormat = SimpleDateFormat("HH:mm:ss", Locale.US)
    private val visibleLog = ArrayDeque<String>()
    private val preparingStarted = AtomicBoolean(false)
    private val returningToLauncher = AtomicBoolean(false)

    private lateinit var progressBar: ProgressBar
    private lateinit var statusView: TextView
    private lateinit var detailView: TextView
    private lateinit var logView: TextView
    private lateinit var logScroll: ScrollView
    private lateinit var returnButton: Button
    private val accentColor: Int by lazy { resolveAccentColor() }

    private var trace: CopperGameTrace? = null
    private var lastLogMessage: String? = null
    private var currentProgress = 0
    private var enteringGame = false
    private var ownsProcess = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        ownsProcess = CopperGameSession.beginPreparation()
        if (!ownsProcess) {
            finish()
            return
        }
        window.addFlags(WindowManager.LayoutParams.FLAG_FULLSCREEN)
        window.setBackgroundDrawable(ColorDrawable(backgroundColor()))
        hideSystemUi()

        trace = CopperGameTrace.ensure(intent)

        buildUi()
        CopperGamePackageManager.reset()
        CopperGameExitRecord.resetDebounce()
        trace?.milestone("准备界面就绪")

        appendLog("正在解析实例")
        startPreparingAfterFirstDraw()
    }

    // ------------------------------------------------------------------ 界面

    private fun backgroundColor(): Int =
        if (isDarkMode()) Color.rgb(16, 18, 20) else Color.rgb(250, 250, 250)

    private fun secondaryTextColor(): Int =
        if (isDarkMode()) Color.rgb(168, 174, 180) else Color.rgb(96, 104, 112)

    private fun primaryTextColor(): Int =
        if (isDarkMode()) Color.rgb(236, 238, 240) else Color.rgb(28, 32, 36)

    private fun resolveAccentColor(): Int {
        val typed = TypedValue()
        return if (theme.resolveAttribute(android.R.attr.colorAccent, typed, true)) {
            typed.data
        } else {
            Color.rgb(198, 124, 46)
        }
    }

    private fun dp(value: Int): Int = (value * resources.displayMetrics.density + 0.5f).toInt()

    private fun buildUi() {
        val root = FrameLayout(this).apply { setBackgroundColor(backgroundColor()) }

        val content = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_HORIZONTAL
            setPadding(dp(32), dp(28), dp(32), dp(24))
        }
        root.addView(
            content,
            FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
                Gravity.CENTER
            )
        )

        statusView = TextView(this).apply {
            text = "准备游戏运行时"
            setTextColor(primaryTextColor())
            textSize = 18f
            gravity = Gravity.CENTER
            typeface = android.graphics.Typeface.DEFAULT_BOLD
            includeFontPadding = false
        }
        content.addView(statusView, LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT,
            ViewGroup.LayoutParams.WRAP_CONTENT
        ))

        detailView = TextView(this).apply {
            text = ""
            setTextColor(secondaryTextColor())
            textSize = 12f
            gravity = Gravity.CENTER
            includeFontPadding = false
        }
        content.addView(detailView, LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT,
            ViewGroup.LayoutParams.WRAP_CONTENT
        ).apply { topMargin = dp(8) })

        progressBar = ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal).apply {
            max = 100
            progressTintList = android.content.res.ColorStateList.valueOf(accentColor)
            progressBackgroundTintList = android.content.res.ColorStateList.valueOf(withAlpha(accentColor, 42))
        }
        content.addView(progressBar, LinearLayout.LayoutParams(
            (resources.displayMetrics.widthPixels - dp(120)).coerceIn(dp(200), dp(420)),
            dp(5)
        ).apply { topMargin = dp(20) })

        logScroll = ScrollView(this).apply {
            isFillViewport = false
            background = GradientDrawable().apply {
                cornerRadius = dp(8).toFloat()
                setColor(if (isDarkMode()) Color.argb(238, 24, 26, 28) else Color.WHITE)
                setStroke(dp(1), withAlpha(accentColor, if (isDarkMode()) 88 else 120))
            }
        }
        logView = TextView(this).apply {
            setTextColor(secondaryTextColor())
            textSize = 11f
            includeFontPadding = false
            typeface = android.graphics.Typeface.MONOSPACE
        }
        logScroll.addView(logView, FrameLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT,
            ViewGroup.LayoutParams.WRAP_CONTENT
        ))
        content.addView(logScroll, LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT,
            dp(150)
        ).apply { topMargin = dp(22) })

        returnButton = Button(this).apply {
            setText("返回启动器")
            isVisible(false)
            backgroundTintList = android.content.res.ColorStateList.valueOf(accentColor)
            setTextColor(Color.WHITE)
            setOnClickListener { returnToLauncher() }
        }
        content.addView(returnButton, LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.WRAP_CONTENT,
            ViewGroup.LayoutParams.WRAP_CONTENT
        ).apply { topMargin = dp(18) })

        setContentView(root)
    }

    private fun View.isVisible(visible: Boolean) {
        visibility = if (visible) View.VISIBLE else View.GONE
    }

    private fun withAlpha(color: Int, alpha: Int): Int = Color.argb(
        alpha.coerceIn(0, 255),
        Color.red(color),
        Color.green(color),
        Color.blue(color)
    )

    private fun isDarkMode(): Boolean =
        (resources.configuration.uiMode and android.content.res.Configuration.UI_MODE_NIGHT_MASK) ==
            android.content.res.Configuration.UI_MODE_NIGHT_YES

    // ------------------------------------------------------------------ 流程

    private fun startPreparingAfterFirstDraw() {
        val content = window.decorView
        content.viewTreeObserver.addOnPreDrawListener(object : android.view.ViewTreeObserver.OnPreDrawListener {
            override fun onPreDraw(): Boolean {
                if (content.viewTreeObserver.isAlive) {
                    content.viewTreeObserver.removeOnPreDrawListener(this)
                }
                content.post { startPreparingOnce() }
                return true
            }
        })
        content.postDelayed({ startPreparingOnce() }, FIRST_FRAME_FALLBACK_MS)
    }

    private fun startPreparingOnce() {
        if (!preparingStarted.compareAndSet(false, true)) return
        executor.execute {
            try {
                // 先把 AGDK 宿主契约验掉：声明缺失或不存在的库会让游戏在
                // onCreate 里 UnsatisfiedLinkError 秒退，事后无从定位。
                verifyHostContract()
                ensureManagedDeviceKey()
                logXalDiagnostics()
                val game = CopperGameInstance.fromIntent(applicationContext, intent)
                trace?.milestone("实例已解析，APK 已验证: ${game.name} (${game.versionCode})")

                onProgress(6, "准备游戏文件", game.baseApk.name)
                val manager = CopperGamePackageManager.getInstance(applicationContext, game, this)
                onProgress(40, "准备启动", game.versionCode)

                val gameIntent = Intent(intent).setClass(this, CopperGameActivity::class.java)
                CopperGameRuntimePreparer.fillLaunchExtras(gameIntent, game, manager)
                CopperGameRuntimePreparer.configureFirebaseExtras(gameIntent, manager)
                trace?.mark("启动 Intent 已填充")

                onProgress(44, "加载原生库")
                CopperGameRuntimePreparer.loadNativeLibraries(game, manager, this)
                trace?.milestone("原生库加载完成")
                onProgress(92, "加载原生模组")
                val nativeModsEnabled = intent.getBooleanExtra(CopperGameInstance.EXTRA_NATIVE_MODS, true)
                val accepted = game.loadEnabledNativeModules(applicationContext, this, nativeModsEnabled) { version ->
                    CopperPreloaderRules.prepare(applicationContext, version) { onLog(it) }
                }
                trace?.milestone("原生模组加载完成")
                try {
                    val instanceRoot = game.root.canonicalFile
                    val mojang = File(CopperGameLayout.gameFilesDir(instanceRoot), "games/com.mojang")
                    val modules = accepted.map { File(instanceRoot, "mods/${it.name}") }
                    CopperBundledModPacks.sync(mojang, modules) {
                        Log.i("CopperNativeMods", it)
                        onLog(it)
                    }
                } catch (error: java.io.IOException) {
                    Log.w("CopperNativeMods", "无法解析实例资源包路径", error)
                    onLog("无法解析实例资源包路径: ${error.message}")
                }

                onProgress(100, "正在进入游戏")
                mainHandler.post { enterGame(gameIntent, CopperGameSession.Prepared(game, manager)) }
            } catch (error: Throwable) {
                CopperGameRuntimePreparer.logFailure("运行时准备", error)
                mainHandler.post { showFailure(error) }
            }
        }
    }

    /**
     * AGDK 宿主契约自检（P0-1）。
     *
     * `androidx.games.GameActivity` 在 `onCreate` 里按 Manifest 的
     * `android.app.lib_name` 反推 `lib<值>.so` 并加载；声明缺失、或指向一个
     * 不存在的库，结果就是进入游戏那一刻 `UnsatisfiedLinkError` 秒退——现场
     * 只剩一帧黑屏，用户与开发者都拿不到线索。
     *
     * 因此这里在准备阶段先把契约验掉，失败时走既有的失败界面显示原因。
     * 校验两件事：
     * 1. Manifest 里的 meta-data 与 [CopperGameLayout.DECLARED_NATIVE_LIBRARY] 一致；
     * 2. 使用与 AGDK 相同的加载方式确认该库可加载，兼容直接从 APK 加载的布局。
     *
     * 这里只加载宿主库，后续的引导和游戏库加载顺序仍由 [CopperGameRuntimePreparer] 管理。
     */
    private fun verifyHostContract() {
        val declared = readLibNameMetaData()
        check(declared == CopperGameLayout.DECLARED_NATIVE_LIBRARY) {
            "宿主契约不一致：Manifest 声明 android.app.lib_name=" +
                "${declared ?: "（缺失）"}，期望 ${CopperGameLayout.DECLARED_NATIVE_LIBRARY}"
        }
        val libName = "lib${CopperGameLayout.DECLARED_NATIVE_LIBRARY}.so"
        check(CopperNativeBridge.ensureGxCoreLoaded()) { "无法加载 $libName（AGDK 宿主契约要求）" }
        trace?.mark("宿主契约自检通过: $libName")
    }

    /**
     * 启动器托管登录时，确保 XAL 设备密钥与导出凭证中的 deviceId 一致。
     *
     * 游戏只从 SharedPreferences 读取密钥对，而凭证文件由 Rust 侧导出；
     * 两者不一致时游戏会在登录阶段失败且没有可读原因，因此必须在进入游戏前
     * 对齐。生成失败直接中止启动，错误会显示在准备界面。
     */
    private fun ensureManagedDeviceKey() {
        if (!Storage.isLauncherManaged(this)) return
        val xalRoot = File(applicationContext.filesDir, "xal")
        val deviceId = try {
            JSONObject(File(xalRoot, ".copper-device.json").readText()).optString("id").trim()
        } catch (_: Exception) {
            ""
        }
        check(deviceId.isNotEmpty()) { "启动器凭证缺少设备标识，请重新登录账户" }
        val expected = "{$deviceId}"
        val prefs = getSharedPreferences("org.levimc.xal.crypto", MODE_PRIVATE)
        if (prefs.getString("id", "") == expected &&
            !prefs.getString("public", "").isNullOrEmpty() &&
            !prefs.getString("private", "").isNullOrEmpty()
        ) {
            return
        }
        onLog("生成游戏设备密钥")
        val ecdsa = Ecdsa()
        ecdsa.generateKey(expected)
        check(ecdsa.storeKeyPairAndId(this, expected)) { "无法保存游戏设备密钥" }
    }

    /**
     * 把游戏将要读到的 XAL 凭证状态打进启动日志。
     *
     * 登录失败在游戏里只有一个「无法登录」或网络错误，没有任何可读原因；
     * 而 adb 在现场往往不可用。这里在进入游戏前把「游戏实际会读到什么」
     * 落成可复制的文本：目录清单、每张票据的 RelyingParty 与 NotAfter、
     * MSA 令牌有效期、设备密钥 id 是否对齐。用户把启动日志发回来即可定位，
     * 不需要抓包或连调试桥。
     */
    private fun logXalDiagnostics() {
        // 纯诊断路径：任何异常都不得影响启动。
        try {
            logXalDiagnosticsOrThrow()
        } catch (error: Throwable) {
            onLog("XAL 诊断失败：${error.message}")
        }
    }

    private fun logXalDiagnosticsOrThrow() {
        val xalRoot = File(filesDir, "xal")
        if (!xalRoot.isDirectory) {
            onLog("XAL 诊断：目录不存在，游戏将使用自身登录")
            return
        }
        val managed = File(xalRoot, ".copper-managed.json").isFile
        onLog("XAL 诊断：接管=$managed 目录=${xalRoot.absolutePath}")
        xalRoot.walk().maxDepth(2).filter { it.isFile }.forEach { file ->
            onLog("XAL 文件：${file.relativeTo(xalRoot).path}（${file.length()} 字节）")
        }
        val prefs = getSharedPreferences("org.levimc.xal.crypto", MODE_PRIVATE)
        val keyId = prefs.getString("id", "") ?: ""
        onLog(
            "XAL 设备密钥：id=${keyId.ifEmpty { "缺失" }} " +
                "public=${!prefs.getString("public", "").isNullOrEmpty()} " +
                "private=${!prefs.getString("private", "").isNullOrEmpty()}"
        )
        val now = System.currentTimeMillis()
        xalRoot.walk().maxDepth(2).filter { it.isFile }.forEach { file ->
            if (!file.name.contains(".User.") && !file.name.contains(".Msa.")) return@forEach
            val json = try {
                JSONObject(file.readText())
            } catch (error: Exception) {
                onLog("XAL 解析失败：${file.name} ${error.message}")
                return@forEach
            }
            if (file.name.contains(".Msa.")) {
                val tokens = json.optJSONArray("access_tokens")
                val expires = tokens?.optJSONObject(0)?.optString("xal_expires", "?") ?: "?"
                onLog("XAL MSA：user_id=${json.optString("user_id", "?")} xal_expires=$expires")
                return@forEach
            }
            val tokens = json.optJSONArray("tokens")
            if (tokens == null) {
                onLog("XAL User：缺少 tokens 数组")
                return@forEach
            }
            onLog("XAL User：deviceId=${json.optString("deviceId", "?")} 票据数=${tokens.length()}")
            for (index in 0 until tokens.length()) {
                val envelope = tokens.optJSONObject(index) ?: continue
                val notAfter = envelope.optJSONObject("TokenData")?.optString("NotAfter", "?") ?: "?"
                val expired = runCatching {
                    SimpleDateFormat("yyyy-MM-dd'T'HH:mm:ss.SSS'Z'", Locale.US).apply {
                        timeZone = java.util.TimeZone.getTimeZone("UTC")
                    }.parse(notAfter)?.time?.let { it <= now } ?: false
                }.getOrDefault(false)
                onLog(
                    "XAL 票据：rp=${envelope.optString("RelyingParty", "?")} " +
                        "type=${envelope.optString("IdentityType", "?")} " +
                        "NotAfter=$notAfter${if (expired) "（已过期）" else ""}"
                )
            }
        }
    }

    /** 读取 Manifest 中 `<application>` 上的 `android.app.lib_name`。 */
    private fun readLibNameMetaData(): String? = try {
        packageManager
            .getApplicationInfo(packageName, PackageManager.GET_META_DATA)
            ?.metaData
            ?.getString(CopperGameLayout.LIB_NAME_META_DATA)
    } catch (_: PackageManager.NameNotFoundException) {
        null
    }

    private fun enterGame(gameIntent: Intent, prepared: CopperGameSession.Prepared) {
        if (enteringGame || returningToLauncher.get() || isFinishing || isDestroyed) return
        val token = java.util.UUID.randomUUID().toString()
        CopperGameSession.publish(token, prepared)
        gameIntent.putExtra(CopperGameSession.EXTRA_HANDOFF, token)
        // 先开前台服务再进游戏：浏览器被拉起后 :game 进程才不会降级被回收，
        // XAL 授权回调才能在同一个进程里命中已加载的原生会话。
        CopperGameForegroundService.start(this)
        try {
            startActivity(gameIntent)
        } catch (error: Exception) {
            CopperGameForegroundService.stop(this)
            showFailure(error)
            return
        }
        enteringGame = true
        trace?.milestone("进入游戏 Activity")
        overridePendingTransition(0, 0)
        finish()
        overridePendingTransition(0, 0)
    }

    private fun showFailure(error: Throwable) {
        if (isFinishing || isDestroyed) return
        val message = error.message ?: error.javaClass.simpleName
        statusView.text = "启动失败"
        detailView.text = message
        progressBar.progress = 100
        appendLog("启动失败")
        appendLog(message)
        returnButton.visibility = View.VISIBLE
        trace?.error("准备失败", message)
    }

    override fun onProgress(progress: Int, status: String, detail: String?) {
        mainHandler.post {
            if (isFinishing || isDestroyed) return@post
            currentProgress = progress.coerceIn(0, 100)
            progressBar.progress = currentProgress
            statusView.text = status
            detailView.text = detail.orEmpty()
        }
    }

    override fun onLog(message: String) {
        mainHandler.post { appendLog(message) }
    }

    private fun appendLog(message: String) {
        if (isFinishing || isDestroyed) return
        if (message == lastLogMessage) return
        lastLogMessage = message
        visibleLog.addLast("[${timeFormat.format(Date())}] $message")
        while (visibleLog.size > MAX_LOG_LINES) visibleLog.removeFirst()
        logView.text = visibleLog.joinToString(separator = "\n", postfix = "\n")
        logScroll.post { logScroll.fullScroll(ScrollView.FOCUS_DOWN) }
    }

    private fun returnToLauncher() {
        if (!returningToLauncher.compareAndSet(false, true)) return
        finish()
        overridePendingTransition(0, 0)
    }

    @Deprecated("Deprecated in Java")
    @Suppress("DEPRECATION")
    override fun onBackPressed() {
        returnToLauncher()
    }

    override fun onResume() {
        super.onResume()
        hideSystemUi()
    }

    override fun onDestroy() {
        executor.shutdownNow()
        mainHandler.removeCallbacksAndMessages(null)
        super.onDestroy()
        // 游戏已经交接出去时，这个进程归游戏所有：准备页销毁绝不能退出它。
        // 原来只守 enteringGame，一旦 enterGame 在 startActivity 之后被打断（例如
        // 准备页被系统先销毁），这里就会把刚 resume 的游戏进程一起 exitProcess(0)，
        // 表现为「进入游戏立刻闪退」，且与游戏版本无关。
        val handedOff = enteringGame || CopperGameSession.activeToken() != null
        if (ownsProcess && !handedOff) CopperGameProcess.retire(this)
    }

    private fun hideSystemUi() {
        val decor = window.decorView
        window.statusBarColor = Color.TRANSPARENT
        window.navigationBarColor = Color.TRANSPARENT
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            window.isStatusBarContrastEnforced = false
            window.isNavigationBarContrastEnforced = false
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            window.setDecorFitsSystemWindows(false)
            decor.windowInsetsController?.let { controller ->
                controller.systemBarsBehavior =
                    android.view.WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
                controller.hide(android.view.WindowInsets.Type.statusBars() or android.view.WindowInsets.Type.navigationBars())
            }
        }
        @Suppress("DEPRECATION")
        decor.systemUiVisibility =
            View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY or
                View.SYSTEM_UI_FLAG_FULLSCREEN or
                View.SYSTEM_UI_FLAG_HIDE_NAVIGATION or
                View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN or
                View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION or
                View.SYSTEM_UI_FLAG_LAYOUT_STABLE
    }

    private companion object {
        const val FIRST_FRAME_FALLBACK_MS = 240L
        const val MAX_LOG_LINES = 60
    }
}
