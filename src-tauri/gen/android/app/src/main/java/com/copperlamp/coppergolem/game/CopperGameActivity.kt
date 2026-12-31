package com.copperlamp.coppergolem.game

import android.app.ActivityManager
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.res.AssetManager
import android.content.res.Configuration
import android.graphics.Color
import android.graphics.drawable.ColorDrawable
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.OpenableColumns
import android.text.InputType
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.view.WindowInsets
import android.view.WindowManager
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import android.view.inputmethod.InputConnectionWrapper
import android.view.inputmethod.InputMethodManager
import android.widget.EditText
import com.microsoft.xal.browser.GameRedirectBridge
import org.levimc.launcher.core.mods.inbuilt.overlay.InbuiltOverlayManager
import com.mojang.minecraftpe.MainActivity
import java.io.File
import java.io.RandomAccessFile
import java.security.MessageDigest
import android.util.Log
import com.copperlamp.coppergolem.AndroidStorageRoot

/**
 * 真正的游戏宿主 Activity。
 *
 * 继承 Mojang `MainActivity`（编译自 `:minecraft` 模块），负责以下两项：
 *
 * 1. **存储重定向** —— `getFilesDir` / `getDataDir` / `getCacheDir` /
 *    `getDatabasePath` / `getExternalFilesDir` 全部指向当前实例目录，
 *    让每个导入实例拥有独立且互不干扰的存档 worlds、resource_packs 与数据库。
 * 2. **资源重定向** —— `getAssets` 返回挂载了用户 APK 的 `AssetManager`。
 * 其余生命周期行为（`super.onCreate` 触发 native `MainActivity_create`、
 * `onPause` 的 `nativeSuspend`、`onDestroy` 的 `nativeShutdown`）全部交给父类。
 *
 * 父类的 native 桥接库由 Manifest 的 `android.app.lib_name` 声明（见
 * `AndroidManifest.xml` 与 [CopperGameLayout.DECLARED_NATIVE_LIBRARY]）：
 * AGDK 在 `onCreate` 里按它加载 `libgxcore.so`，而真正的游戏原生库
 * （`libminecraftpe.so` 等）已由准备阶段按版本顺序 `System.load` 完毕。
 *
 * 每个 :game 进程只启动一次原生运行时。系统重新创建旧 Activity 时，
 * 没有准备阶段的一次性交接，不可进入 AGDK 的 native onCreate。
 */
class CopperGameActivity : MainActivity() {
    private lateinit var runtime: CopperGameSession.Prepared

    /** XAL 授权结束后由 [GameRedirectBridge] 调用，把游戏任务带回前台。 */
    private val redirectHandler = GameRedirectBridge.Handler { bringToFront() }

    private var sessionLease: RandomAccessFile? = null

    private fun markSessionRunning() {
        runCatching {
            val key = MessageDigest.getInstance("SHA-256")
                .digest(runtime.instance.name.toByteArray(Charsets.UTF_8))
                .joinToString("") { "%02x".format(it.toInt() and 0xff) }
            val root = File(AndroidStorageRoot.bridgeDir(applicationContext), "game-sessions")
            root.mkdirs()
            val file = RandomAccessFile(File(root, key), "rw")
            try {
                checkNotNull(file.channel.tryLock())
                sessionLease = file
            } catch (error: Exception) {
                file.close()
                throw error
            }
        }.onFailure { Log.w("CopperGameActivity", "Game session status unavailable", it) }
    }

    private var panelAvailable = false
    private var panelInput: EditText? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        val trace = trace()
        trace.mark("游戏 Activity onCreate 进入")
        CopperGameLifecycleLog.record(this, "game-activity-create", "savedState=${savedInstanceState != null}")
        val prepared = CopperGameSession.claim(intent.getStringExtra(CopperGameSession.EXTRA_HANDOFF))
        if (prepared == null) {
            // 绝不能在这里退出进程：同一个 :game 进程里可能已经有另一个游戏 Activity
            // 持有会话（重复启动），也可能正有 XAL 授权回调在等待。旧实现直接
            // exitProcess(0)，用户看到的就是「游戏退出、回到启动器」。
            trace.warning("游戏交接不可认领，仅关闭本 Activity，保留 :game 进程")
            CopperGameLifecycleLog.record(this, "game-activity-claim-failed")
            finish()
            return
        }
        CopperGameLifecycleLog.record(this, "game-activity-claim-ok", "instance=${prepared.instance.name}")
        runtime = prepared
        // 注册早于父类初始化：授权回调可能在本界面刚可见时就到达。
        GameRedirectBridge.register(redirectHandler)
        // Play Games 的初始化状态是进程级的。游戏原生代码会通过 JNI 取
        // AchievementsClient；SDK 未初始化就抛 IllegalStateException，异常留在
        // JNI 上没被清掉，CheckJNI 直接 abort 整个 :game 进程。
        // 这里在父类初始化之前显式初始化，确保原生第一次调用前已完成。
        CopperPlayGames.initialize(this)
        // 兼容层与模组启用**只对装了原生模组的实例**执行。
        //
        // Preloader 游戏钩子已在加载模组前准备；这里绑定 Activity 后再启用模组。
        val hasNativeMods = CopperPreloaderBridge.hasLoadedMods()
        if (hasNativeMods) {
            // 部分模组反射查找 LL 的 InbuiltOverlayManager 来创建 HUD UI；
            // 缺失时它们退回 native-only 模式，UI 完全不出现。这里提供兼容实现，
            // 展示统一交给铜傀儡自己的 C++ 面板。
            try {
                InbuiltOverlayManager.attach(this, true)
            } catch (error: Throwable) {
                CopperGameLifecycleLog.record(this, "overlay-compat-failed", error.javaClass.simpleName)
            }
            // 在游戏父类 onCreate 之前启用已加载模组。
            try {
                CopperPanelBridge.attachActivity(this)
                CopperPreloaderBridge.enableLoadedMods()
                CopperGameLifecycleLog.record(this, "native-mods-enabled")
            } catch (error: Throwable) {
                CopperGameLifecycleLog.record(this, "native-mods-enable-failed", error.javaClass.simpleName)
            }
        } else {
            CopperGameLifecycleLog.record(this, "native-mods-skipped", "no-native-mods")
        }
        try {
            window.setBackgroundDrawable(ColorDrawable(Color.BLACK))
            // 这里只设置窗口属性。父类初始化之前 DecorView 尚未创建，任何
            // `window.insetsController` / `window.decorView` 访问都会抛
            // `NullPointerException: … DecorView.getWindowInsetsController() …`，
            // 结果是启动即走 failLaunch（1.26.62 与 1.26.70 都栽在这里）。
            applyFullscreenSurface()
            // 装完模组的钩子后、游戏渲染线程启动前接入同一条 EGL 钩子链。
            initializePanelBridge()
            trace.mark("开始游戏父类初始化")
            super.onCreate(null)
            // 父类 onCreate 之后 DecorView 才存在，系统栏与 insets 相关设置放这里。
            applyImmersiveBars()
            trace.milestone("父类 onCreate 完成，游戏运行时已启动")
            configurePanelView()
            markSessionRunning()
            if (hasNativeMods) CopperGameVoiceBridge.attach(this)
        } catch (error: Exception) {
            failLaunch(error)
        } catch (error: LinkageError) {
            failLaunch(error)
        }
    }

    /**
     * 让游戏表面绘制进刘海 / 挖孔区域。
     *
     * 原版是整屏绘制，刘海那一条同样显示游戏画面。铜傀儡的游戏 Activity 此前
     * 只继承了主题里的 shortEdges 声明，Android 12 起系统仍可能把窗口收进安全区，
     * 于是刘海位置露出窗口底色（黑色）。这里显式声明绘制进短边、关闭系统栏适配，
     * 再把系统栏隐掉，游戏 surface 才会铺到屏幕边缘；面板自己的安全区由
     * [reportPanelMetrics] 读到的 insets 另行避让，不受影响。
     */
    private fun applyFullscreenSurface() {
        window.statusBarColor = Color.TRANSPARENT
        window.navigationBarColor = Color.TRANSPARENT
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            window.attributes = window.attributes.apply {
                layoutInDisplayCutoutMode =
                    WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
            }
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            window.isStatusBarContrastEnforced = false
            window.isNavigationBarContrastEnforced = false
        }
    }

    /**
     * 隐掉系统栏，让游戏表面真正铺满屏幕。
     *
     * **必须**在 `super.onCreate(null)` 之后调用：`window.insetsController` 与
     * `window.decorView` 都依赖父类创建的 DecorView，在父类初始化之前访问会抛
     * `NullPointerException: … getWindowInsetsController() on a null object reference`，
     * 游戏会在进入 `super.onCreate` 之前就 `launch_failed`。
     */
    private fun applyImmersiveBars() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            window.setDecorFitsSystemWindows(false)
            window.insetsController?.let { controller ->
                controller.systemBarsBehavior =
                    android.view.WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
                controller.hide(WindowInsets.Type.statusBars() or WindowInsets.Type.navigationBars())
            }
        }
        @Suppress("DEPRECATION")
        window.decorView.systemUiVisibility =
            View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY or
                View.SYSTEM_UI_FLAG_FULLSCREEN or
                View.SYSTEM_UI_FLAG_HIDE_NAVIGATION or
                View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN or
                View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION or
                View.SYSTEM_UI_FLAG_LAYOUT_STABLE
    }

    private fun failLaunch(error: Throwable): Nothing {
        CopperGameRuntimePreparer.logFailure("游戏 Activity 初始化", error)
        trace().error("父类 onCreate 失败", error.message ?: error.javaClass.simpleName)
        CopperGameExitRecord.report(applicationContext, runtime.instance.name, CopperGameExitRecord.Reason.LAUNCH_FAILED)
        finish()
        CopperGameProcess.retire(this)
    }

    private fun trace(): CopperGameTrace = CopperGameTrace.ensure(intent)

    private fun resolveFromExtra(key: String, fallback: File?): File {
        val path = intent?.getStringExtra(key)
        val dir = if (!path.isNullOrBlank()) File(path) else fallback ?: super.getFilesDir()
        if (!dir.exists()) dir.mkdirs()
        return dir
    }

    // ------------------------------------------------------------ 游戏内模组面板

    /**
     * 面板与游戏共用同一个 EGL 表面，初始化只安装呈现钩子，不创建 View。
     * 失败时游戏照常运行，只是没有面板。
     */
    private fun initializePanelBridge() {
        if (!CopperPanelBridge.initialize(this, runtime.instance)) {
            CopperGameLifecycleLog.record(this, "panel-unavailable")
            return
        }
        panelAvailable = true
        CopperPanelBridge.attachActivity(this)
        if (!CopperPanelBridge.isHookReady()) {
            CopperGameLifecycleLog.record(this, "panel-egl-hook-unavailable")
        }
    }

    private fun configurePanelView() {
        if (!panelAvailable) return
        CopperPanelBridge.setDensity(resources.displayMetrics.density)
        reportPanelTheme()
        val decor = window.decorView
        decor.addOnLayoutChangeListener { _, left, top, right, bottom, oldLeft, oldTop, oldRight, oldBottom ->
            if (right - left != oldRight - oldLeft || bottom - top != oldBottom - oldTop) {
                reportPanelMetrics()
            }
        }
        decor.post { reportPanelMetrics() }
        CopperGameLifecycleLog.record(this, "panel-ready")
    }

    private fun reportPanelMetrics() {
        if (!panelAvailable) return
        val decor = window.decorView
        val width = decor.width
        val height = decor.height
        if (width > 0 && height > 0) {
            CopperPanelBridge.setViewSize(width, height)
        }
        CopperPanelBridge.setDensity(resources.displayMetrics.density)
        val insets = decor.rootWindowInsets ?: return
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            val bars = insets.getInsets(WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout())
            CopperPanelBridge.setInsets(
                bars.left.toFloat(),
                bars.top.toFloat(),
                bars.right.toFloat(),
                bars.bottom.toFloat(),
            )
        } else {
            @Suppress("DEPRECATION")
            CopperPanelBridge.setInsets(
                insets.systemWindowInsetLeft.toFloat(),
                insets.systemWindowInsetTop.toFloat(),
                insets.systemWindowInsetRight.toFloat(),
                insets.systemWindowInsetBottom.toFloat(),
            )
        }
    }

    private fun reportPanelTheme() {
        val mode = resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK
        CopperPanelBridge.setSystemDark(mode == Configuration.UI_MODE_NIGHT_YES)
    }

    private fun isImeVisible(): Boolean {
        val insets = window.decorView.rootWindowInsets ?: return false
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            insets.isVisible(WindowInsets.Type.ime())
        } else {
            @Suppress("DEPRECATION")
            insets.systemWindowInsetBottom > 0
        }
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        reportPanelTheme()
        window.decorView.post { reportPanelMetrics() }
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus) {
            // 部分设备在授权或切回前台后会重建系统栏，重新铺一次刘海区域。
            applyFullscreenSurface()
            applyImmersiveBars()
            reportPanelMetrics()
        }
    }

    // ---- 输入转发：面板 -> 模组 -> 游戏

    override fun dispatchTouchEvent(event: MotionEvent): Boolean {
        if (!panelAvailable) {
            return super.dispatchTouchEvent(event)
        }
        val action = event.actionMasked
        fun dispatchPointer(index: Int): Boolean {
            val pointerId = event.getPointerId(index)
            val x = event.getX(index)
            val y = event.getY(index)
            if (CopperPanelBridge.shouldConsumeTouch(action, pointerId, x, y)) {
                CopperPanelBridge.touch(action, pointerId, x, y)
                return true
            }
            return CopperPanelBridge.dispatchTouchToMods(action, pointerId, x, y)
        }
        if (action == MotionEvent.ACTION_MOVE || action == MotionEvent.ACTION_CANCEL) {
            var consumed = false
            for (index in 0 until event.pointerCount) {
                if (dispatchPointer(index)) consumed = true
            }
            if (consumed) return true
        } else if (event.actionIndex < event.pointerCount && dispatchPointer(event.actionIndex)) {
            return true
        }
        return super.dispatchTouchEvent(event)
    }

    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        if (!panelAvailable) {
            return super.dispatchKeyEvent(event)
        }
        // The menu key is a bare letter by default. While the game itself is
        // showing a keyboard (chat, sign editing, ...) the panel must not steal
        // it, or the player could never type that letter.
        if (!CopperPanelBridge.isOpen() && !CopperPanelBridge.shouldConsumeText() && isImeVisible()) {
            return super.dispatchKeyEvent(event)
        }
        val down = event.action == KeyEvent.ACTION_DOWN
        if (CopperPanelBridge.shouldConsumeText() && down && event.unicodeChar != 0 &&
            !event.isCtrlPressed && !event.isAltPressed
        ) {
            CopperPanelBridge.text(String(Character.toChars(event.unicodeChar)))
            return true
        }
        if (CopperPanelBridge.shouldConsumeKey(event.keyCode, down)) {
            CopperPanelBridge.key(event.keyCode, event.unicodeChar, down)
            return true
        }
        if (CopperPanelBridge.dispatchKeyToMods(event.keyCode, event.unicodeChar, down)) {
            return true
        }
        return super.dispatchKeyEvent(event)
    }

    override fun dispatchGenericMotionEvent(event: MotionEvent): Boolean {
        if (panelAvailable && (event.source and InputDevice.SOURCE_MOUSE) == InputDevice.SOURCE_MOUSE) {
            when (event.actionMasked) {
                MotionEvent.ACTION_BUTTON_PRESS -> {
                    if (CopperPanelBridge.dispatchMouseToMods(event.actionButton, true)) return true
                }
                MotionEvent.ACTION_BUTTON_RELEASE -> {
                    if (CopperPanelBridge.dispatchMouseToMods(event.actionButton, false)) return true
                }
            }
        }
        return super.dispatchGenericMotionEvent(event)
    }

    override fun onBackPressed() {
        if (panelAvailable && CopperPanelBridge.isOpen()) {
            CopperPanelBridge.requestClose()
            return
        }
        @Suppress("DEPRECATION")
        super.onBackPressed()
    }

    // ---- 软键盘与文档选择器（由面板通过反射调用）

    /** 面板文本框聚焦时弹出软键盘。必须切回主线程，View API 不能在渲染线程调用。 */
    fun showSoftKeyboard() {
        runOnUiThread {
            val edit = ensurePanelInput()
            edit.requestFocus()
            val manager = getSystemService(InputMethodManager::class.java)
            manager?.showSoftInput(edit, InputMethodManager.SHOW_IMPLICIT)
        }
    }

    fun hideSoftKeyboard() {
        runOnUiThread {
            val edit = panelInput ?: return@runOnUiThread
            val manager = getSystemService(InputMethodManager::class.java)
            manager?.hideSoftInputFromWindow(edit.windowToken, 0)
            edit.clearFocus()
        }
    }

    private fun ensurePanelInput(): EditText {
        panelInput?.let { return it }
        val edit = PanelEditText(this).apply {
            alpha = 0f
            isFocusable = true
            isFocusableInTouchMode = true
            isCursorVisible = false
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_MULTI_LINE or
                InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
            setSingleLine(false)
        }
        (window.decorView as? ViewGroup)?.addView(edit, ViewGroup.LayoutParams(1, 1))
        panelInput = edit
        return edit
    }

    /** 模组请求打开文档时由 `pl::input` 通过反射调用。 */
    fun openPreloaderDocumentPicker(mimeType: String) {
        runOnUiThread {
            val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
                addCategory(Intent.CATEGORY_OPENABLE)
                type = if (mimeType.isBlank()) "*/*" else mimeType
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION)
            }
            try {
                startActivityForResult(Intent.createChooser(intent, "选择文件"), REQUEST_PANEL_DOCUMENT)
            } catch (error: Throwable) {
                CopperPanelBridge.dispatchDocumentResult(false, "", "", error.message ?: "无法打开文件选择器")
            }
        }
    }

    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        if (requestCode == REQUEST_PANEL_DOCUMENT) {
            handlePanelDocumentResult(resultCode, data)
            return
        }
        super.onActivityResult(requestCode, resultCode, data)
    }

    private fun handlePanelDocumentResult(resultCode: Int, data: Intent?) {
        val uri = data?.data
        if (resultCode != RESULT_OK || uri == null) {
            CopperPanelBridge.dispatchDocumentResult(false, "", "", "已取消")
            return
        }
        Thread {
            try {
                val displayName = queryDisplayName(uri) ?: "document"
                val directory = File(cacheDir, "panel-documents").apply { mkdirs() }
                val safeName = displayName.replace(Regex("[^\\p{L}\\p{N}._-]"), "_").ifBlank { "document" }
                val target = File(directory, System.currentTimeMillis().toString() + "-" + safeName)
                contentResolver.openInputStream(uri)?.use { input ->
                    target.outputStream().use { output -> input.copyTo(output) }
                } ?: throw IllegalStateException("无法读取所选文件")
                CopperPanelBridge.dispatchDocumentResult(true, target.absolutePath, displayName, "")
            } catch (error: Throwable) {
                CopperPanelBridge.dispatchDocumentResult(false, "", "", error.message ?: "读取文件失败")
            }
        }.start()
    }

    private fun queryDisplayName(uri: Uri): String? {
        contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { cursor ->
            if (cursor.moveToFirst()) {
                return cursor.getString(0)
            }
        }
        return null
    }

    // ------------------------------------------------------------ Mojang 契约

    override fun getAssets(): AssetManager {
        return if (::runtime.isInitialized) runtime.manager.getAssets() else super.getAssets()
    }

    override fun getFilesDir(): File = resolveFromExtra(CopperGameRuntimePreparer.EXTRA_FILES_DIR, super.getFilesDir())

    override fun getDataDir(): File = resolveFromExtra(CopperGameRuntimePreparer.EXTRA_DATA_DIR, super.getDataDir())

    override fun getCacheDir(): File = resolveFromExtra(CopperGameRuntimePreparer.EXTRA_CACHE_DIR, super.getCacheDir())

    override fun getExternalFilesDir(type: String?): File? {
        val base = resolveFromExtra(
            CopperGameRuntimePreparer.EXTRA_EXTERNAL_FILES_DIR,
            super.getExternalFilesDir(null)
        )
        return if (type.isNullOrEmpty()) base else File(base, type).also { it.mkdirs() }
    }

    override fun getDatabasePath(name: String): File {
        val dir = File(getDataDir(), "databases")
        if (!dir.exists()) dir.mkdirs()
        return File(dir, name)
    }

    override fun getInternalStoragePath(): String = getFilesDir().absolutePath

    override fun getExternalStoragePath(): String = (getExternalFilesDir(null) ?: getFilesDir()).absolutePath

    override fun onNewIntent(intent: Intent) {
        // Mojang processes callbacks using the incoming Intent; retain instance storage extras.
        super.onNewIntent(Intent(intent).replaceExtras(Bundle(this.intent.extras).apply {
            intent.getStringExtra("intent_cmd")?.let { putString("intent_cmd", it) }
        }))
    }

    override fun onResume() {
        super.onResume()
        trace().mark("游戏 Activity onResume")
        CopperGameLifecycleLog.record(this, "game-activity-resume")
    }

    override fun onPause() {
        CopperGameLifecycleLog.record(this, "game-activity-pause")
        super.onPause()
    }

    override fun onStop() {
        CopperGameLifecycleLog.record(this, "game-activity-stop")
        super.onStop()
    }

    override fun onDestroy() {
        InbuiltOverlayManager.detach(this)
        CopperGameVoiceBridge.detach(this)
        // 撤掉回前台钩子：本次 Activity 结束，但会话可能还要被重建的实例继续使用。
        GameRedirectBridge.unregister(redirectHandler)
        if (panelAvailable) {
            CopperPanelBridge.clearDocumentRequest()
        }
        CopperPanelBridge.detachActivity()
        val finishing = isFinishing && !isChangingConfigurations
        CopperGameSession.activityDestroyed()
        CopperGameLifecycleLog.record(
            this,
            "game-activity-destroy",
            "finishing=$isFinishing changingConfigurations=$isChangingConfigurations",
        )
        try {
            // Keep assets and storage mappings available until native teardown completes.
            super.onDestroy()
        } finally {
            runCatching { sessionLease?.close() }
            sessionLease = null
            if (finishing) {
                if (panelAvailable) {
                    CopperPanelBridge.shutdown()
                }
                CopperGameForegroundService.stop(this)
                val instanceName = if (::runtime.isInitialized) runtime.instance.name else "unknown"
                CopperGameExitRecord.report(applicationContext, instanceName, CopperGameExitRecord.Reason.NORMAL)
                trace().milestone("游戏 Activity 结束，释放独立宿主进程")
                CopperGameLifecycleLog.record(this, "game-process-retire", "instance=$instanceName")
                CopperGameProcess.retire(this)
            } else {
                // 系统销毁（内存回收 / 配置变化）：进程与前台服务必须保留。否则授权回调
                // 会落到没有原生运行时的冷进程，重建的 Activity 也拿不到会话。
                trace().milestone("游戏 Activity 被系统销毁，保留 :game 进程与前台服务等待重建")
                CopperGameLifecycleLog.record(this, "game-process-kept")
            }
        }
    }

    /**
     * 把游戏任务带回前台。
     *
     * 优先用 `moveTaskToFront`：不会重建 Activity，也就不会触发 `onCreate` 的交接认领。
     * 任务不存在时（Activity 已被系统销毁）用当前令牌重新启动，交接认领负责判断
     * 是否允许复用同一会话。
     */
    private fun bringToFront() {
        try {
            val manager = getSystemService(ActivityManager::class.java) ?: return
            // 任务根是先启动的 CopperGamePrepareActivity；prepare 结束后根会换成游戏
            // Activity，但 RecentTaskInfo.baseIntent 仍记录最初的启动意图，所以两个
            // 组件都要匹配，否则找不到游戏任务。
            val gameComponents = setOf(
                ComponentName(this, CopperGamePrepareActivity::class.java),
                ComponentName(this, CopperGameActivity::class.java),
            )
            for (task in manager.appTasks) {
                val component = task.taskInfo?.baseIntent?.component ?: continue
                if (component in gameComponents) {
                    task.moveToFront()
                    CopperGameLifecycleLog.record(this, "game-task-front")
                    return
                }
            }
            val token = CopperGameSession.activeToken()
            if (token == null) {
                trace().warning("回到游戏任务失败：未找到游戏任务且没有可用交接令牌")
                CopperGameLifecycleLog.record(this, "game-task-front-failed", "no-task-no-token")
                return
            }
            CopperGameLifecycleLog.record(this, "game-task-relaunch", "token-present")
            // 用 applicationContext：回调可能发生在 Activity 已销毁之后，绑定已失效的
            // Activity 上下文去 startActivity 不可靠。
            startActivity(
                Intent(applicationContext, CopperGameActivity::class.java)
                    .putExtra(CopperGameSession.EXTRA_HANDOFF, token)
                    .addFlags(
                        Intent.FLAG_ACTIVITY_NEW_TASK or
                            Intent.FLAG_ACTIVITY_REORDER_TO_FRONT or
                            Intent.FLAG_ACTIVITY_SINGLE_TOP,
                    ),
            )
        } catch (error: Throwable) {
            trace().warning("回到游戏任务失败: ${error.message}")
            CopperGameLifecycleLog.record(this, "game-task-front-error", error.javaClass.simpleName)
        }
    }

    private companion object {
        const val REQUEST_PANEL_DOCUMENT = 0x50C0
    }
}

/**
 * 隐藏的输入代理：面板文本框聚焦时由它接收 IME 文本，View 本身不可见且不参与布局。
 */
private class PanelEditText(context: Context) : EditText(context) {
    override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection? {
        val base = super.onCreateInputConnection(outAttrs) ?: return null
        outAttrs.imeOptions = outAttrs.imeOptions or
            EditorInfo.IME_FLAG_NO_FULLSCREEN or
            EditorInfo.IME_FLAG_NO_EXTRACT_UI
        return PanelInputConnection(base)
    }
}

private class PanelInputConnection(base: InputConnection) : InputConnectionWrapper(base, false) {
    override fun commitText(text: CharSequence?, newCursorPosition: Int): Boolean {
        val value = text?.toString().orEmpty()
        if (value.isNotEmpty()) {
            if (CopperPanelBridge.shouldConsumeText()) {
                CopperPanelBridge.text(value)
            } else {
                CopperPanelBridge.dispatchTextToMods(value)
            }
        }
        return true
    }

    override fun setComposingText(text: CharSequence?, newCursorPosition: Int): Boolean = true

    override fun finishComposingText(): Boolean = true

    override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean {
        repeat(beforeLength) { CopperPanelBridge.keyTap(KeyEvent.KEYCODE_DEL) }
        repeat(afterLength) { CopperPanelBridge.keyTap(KeyEvent.KEYCODE_FORWARD_DEL) }
        return true
    }

    override fun sendKeyEvent(event: KeyEvent?): Boolean {
        if (event == null) return true
        val down = event.action == KeyEvent.ACTION_DOWN
        if (CopperPanelBridge.shouldConsumeKey(event.keyCode, down)) {
            CopperPanelBridge.key(event.keyCode, event.unicodeChar, down)
            return true
        }
        return CopperPanelBridge.dispatchKeyToMods(event.keyCode, event.unicodeChar, down)
    }
}
