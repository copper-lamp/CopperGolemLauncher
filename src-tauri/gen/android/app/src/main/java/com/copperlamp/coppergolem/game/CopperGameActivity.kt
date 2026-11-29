package com.copperlamp.coppergolem.game

import android.content.Context
import android.content.Intent
import android.content.res.AssetManager
import android.graphics.Color
import android.graphics.drawable.ColorDrawable
import android.os.Bundle
import com.mojang.minecraftpe.MainActivity
import java.io.File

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

    override fun onCreate(savedInstanceState: Bundle?) {
        val trace = trace()
        trace.mark("游戏 Activity onCreate 进入")
        val prepared = CopperGameSession.claim(intent.getStringExtra(CopperGameSession.EXTRA_HANDOFF))
        if (prepared == null) {
            trace.warning("游戏交接已失效，关闭旧 Activity，不恢复原生运行时")
            finish()
            CopperGameProcess.retire(this)
        }
        runtime = prepared
        try {
            window.setBackgroundDrawable(ColorDrawable(Color.BLACK))
            trace.mark("开始游戏父类初始化")
            super.onCreate(null)
            trace.milestone("父类 onCreate 完成，游戏运行时已启动")
        } catch (error: Exception) {
            failLaunch(error)
        } catch (error: LinkageError) {
            failLaunch(error)
        }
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
    }

    override fun onDestroy() {
        val reason = if (isFinishing && !isChangingConfigurations) {
            CopperGameExitRecord.Reason.NORMAL
        } else {
            CopperGameExitRecord.Reason.DESTROYED
        }
        try {
            // Keep assets and storage mappings available until native teardown completes.
            super.onDestroy()
        } finally {
            CopperGameExitRecord.report(applicationContext, runtime.instance.name, reason)
            trace().milestone("游戏 Activity onDestroy，释放独立宿主进程")
            CopperGameProcess.retire(this)
        }
    }
}
