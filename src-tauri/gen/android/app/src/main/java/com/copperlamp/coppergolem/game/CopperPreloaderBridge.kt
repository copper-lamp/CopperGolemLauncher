package com.copperlamp.coppergolem.game

import android.util.Log
import java.io.File

/**
 * JNI surface for the in-process Android preloader.
 *
 * The native library is loaded once per `:game` process. All entry points are
 * called from the preparation thread after the Minecraft native libraries are
 * mapped, mirroring the order the preloader expects:
 * configure rules -> load each mod library -> enable loaded mods.
 */
object CopperPreloaderBridge {
    private const val LIBRARY_NAME = "preloader"
    private const val TAG = "CopperPreloader"

    @Volatile
    private var loaded = false

    /**
     * 本进程真正装入 preloader 并登记成功的原生模组数量。
     *
     * [enableLoadedMods] 不只启用模组，还会给游戏引擎装运行时钩子（见
     * `nativeEnableLoadedMods` → `pl::runtime::InitGameHooks`）。没有模组的
     * 纯原版实例不该被装上这些钩子，所以由调用方用 [hasLoadedMods] 判断是否
     * 真的需要启用，避免对空实例强行初始化钩子。
     */
    @Volatile
    private var loadedModCount = 0

    /** 是否有原生模组已装入本进程（决定是否需要启用模组与游戏钩子）。 */
    fun hasLoadedMods(): Boolean = loadedModCount > 0

    /** Whether the preloader could be loaded in this process. */
    @Synchronized
    fun ensureLoaded(): Boolean {
        if (loaded) return true
        loaded = try {
            System.loadLibrary(LIBRARY_NAME)
            true
        } catch (error: Throwable) {
            false
        }
        return loaded
    }

    fun isLoaded(): Boolean = loaded

    fun configureSignatureRules(rulesPath: String, minecraftVersion: String) {
        check(ensureLoaded()) { "原生模组加载器未加载" }
        nativeConfigureSignatureRules(rulesPath, minecraftVersion)
    }

    /**
     * 把本进程身份改写成 [target]（LeviLauncher 的包名）。
     *
     * 部分 Levi 模组会校验启动器包名/进程名，不匹配就拒绝加载或注册。必须在
     * **任何模组 dlopen 之前**调用；只影响当前 `:game` 进程，启动器主进程不受影响。
     * 返回原生侧报告的生效位：bit0 cmdline、bit1 progname/comm、bit2 已是目标名。
     */
    fun spoofProcessIdentity(target: String): Int {
        if (!ensureLoaded()) return -1
        return try {
            nativeSpoofProcessIdentity(target)
        } catch (error: Throwable) {
            -1
        }
    }

    /** 读回 cmdline 与 comm，用于确认伪装是否真的生效。 */
    fun readProcessIdentity(): String {
        if (!loaded) return "preloader-not-loaded"
        return try {
            nativeReadProcessIdentity()
        } catch (error: Throwable) {
            "read-failed: " + error.javaClass.simpleName
        }
    }

    /**
     * 加载单个模组库。
     *
     * 注意：模组会在 PLMod_Load 里用 FindClass 反射查找 LL 的 Java 类（例如
     * ExternalButtonOverlay）。找不到时 ClassNotFoundException 会留在 JNI 上，
     * CheckJNI 随即 abort 整个 :game 进程——这是 native 侧无法回滚的。
     * 所以这里把整个调用包进 try：异常在这里被吃掉，进程不会因为某个模组
     * 缺类而崩，只是该模组加载失败。
     */
    fun loadMod(libraryPath: String, modRootPath: String): Boolean {
        check(ensureLoaded()) { "原生模组加载器未加载" }
        return try {
            val accepted = nativeLoadMod(libraryPath, modRootPath)
            if (accepted) {
                loadedModCount += 1
            }
            accepted
        } catch (error: Throwable) {
            Log.w(TAG, "loadMod rejected ${File(libraryPath).name}: ${error.javaClass.simpleName}")
            false
        }
    }

    fun enableLoadedMods() {
        check(ensureLoaded()) { "原生模组加载器未加载" }
        nativeEnableLoadedMods()
    }

    /** Best-effort teardown; never force-loads the library just to unload. */
    fun disableAndUnloadLoadedMods() {
        if (loaded) {
            nativeDisableAndUnloadLoadedMods()
        }
    }

    @JvmStatic
    private external fun nativeSpoofProcessIdentity(targetName: String?): Int

    @JvmStatic
    private external fun nativeReadProcessIdentity(): String

    @JvmStatic
    private external fun nativeLoadMod(libraryPath: String, modRootPath: String?): Boolean

    @JvmStatic
    private external fun nativeEnableLoadedMods()

    @JvmStatic
    private external fun nativeDisableAndUnloadLoadedMods()

    @JvmStatic
    private external fun nativeConfigureSignatureRules(
        rulesPath: String?,
        minecraftVersion: String?
    )
}
