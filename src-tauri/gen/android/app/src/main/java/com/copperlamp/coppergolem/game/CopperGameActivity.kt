package com.copperlamp.coppergolem.game

import android.app.ActivityManager
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.res.AssetManager
import android.graphics.Color
import android.graphics.drawable.ColorDrawable
import android.os.Bundle
import com.microsoft.xal.browser.GameRedirectBridge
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

    /** XAL 授权结束后由 [GameRedirectBridge] 调用，把游戏任务带回前台。 */
    private val redirectHandler = GameRedirectBridge.Handler { bringToFront() }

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
        // 撤掉回前台钩子：本次 Activity 结束，但会话可能还要被重建的实例继续使用。
        GameRedirectBridge.unregister(redirectHandler)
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
            if (finishing) {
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
}
