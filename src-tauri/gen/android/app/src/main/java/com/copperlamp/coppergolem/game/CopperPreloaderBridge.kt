package com.copperlamp.coppergolem.game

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

    @Volatile
    private var loaded = false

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

    fun loadMod(libraryPath: String, modRootPath: String): Boolean {
        check(ensureLoaded()) { "原生模组加载器未加载" }
        return nativeLoadMod(libraryPath, modRootPath)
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
