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
