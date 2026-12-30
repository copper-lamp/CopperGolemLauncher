package com.copperlamp.coppergolem.game

import android.app.Activity
import java.io.File

/**
 * JNI surface for the in-game mod panel.
 *
 * The panel itself lives in the preloader shared object (`panel/`), so the
 * library must be loaded before any entry point is used. All methods are safe to
 * call from the game render thread: they only touch atomics or thread-safe
 * queues inside `OverlayHost`.
 *
 * Input follows a three-step contract with [CopperGameActivity]:
 * 1. ask [shouldConsumeTouch] / [shouldConsumeKey] / [shouldConsumeText];
 * 2. if the panel wants it, push it with [touch] / [key] / [text];
 * 3. otherwise hand it to the mod bridge with `dispatch*ToMods`, and only then
 *    to the game itself.
 */
object CopperPanelBridge {
    @Volatile
    private var initialized = false

    @Volatile
    private var hookReady = false

    /**
     * Loads the preloader and installs the EGL hook.
     *
     * Returns true when the native bridge is usable. A failed hook only disables
     * the visual panel; mod input forwarding keeps working because it does not
     * depend on the overlay.
     */
    @Synchronized
    fun initialize(activity: Activity, instance: CopperGameInstance): Boolean {
        if (initialized) return true
        if (!CopperPreloaderBridge.ensureLoaded()) {
            return false
        }
        hookReady = try {
            val (showEntry, resetId) = instance.panelOptions()
            nativeInitialize(activity.filesDir.absolutePath, activity,
                File(instance.root, "copper_panel").absolutePath, resetId, showEntry)
        } catch (error: Throwable) {
            initialized = false
            return false
        }
        initialized = true
        return true
    }

    /** Whether the overlay itself can render (the EGL hook is installed). */
    fun isHookReady(): Boolean = initialized && hookReady

    @Synchronized
    fun shutdown() {
        if (!initialized) return
        initialized = false
        hookReady = false
        try {
            nativeShutdown()
        } catch (_: Throwable) {
            // The process is going away; a failed teardown is not actionable.
        }
    }

    fun attachActivity(activity: Activity) {
        if (initialized || CopperPreloaderBridge.isLoaded()) nativeAttachActivity(activity)
    }

    fun detachActivity() {
        if (initialized || CopperPreloaderBridge.isLoaded()) nativeDetachActivity()
    }

    fun setViewSize(width: Int, height: Int) {
        if (initialized) nativeSetViewSize(width, height)
    }

    fun setDensity(density: Float) {
        if (initialized) nativeSetDensity(density)
    }

    fun setInsets(left: Float, top: Float, right: Float, bottom: Float) {
        if (initialized) nativeSetInsets(left, top, right, bottom)
    }

    fun setSystemDark(dark: Boolean) {
        if (initialized) nativeSetSystemDark(dark)
    }

    fun requestOpen() {
        if (initialized) nativeRequestOpen()
    }

    fun requestClose() {
        if (initialized) nativeRequestClose()
    }

    fun requestToggle() {
        if (initialized) nativeRequestToggle()
    }

    fun isOpen(): Boolean = initialized && nativeIsOpen()

    fun compatButtons(): Array<String> = if (initialized) nativeCompatButtons() else emptyArray()

    fun compatPosition(buttonId: String): IntArray? = if (initialized) nativeCompatPosition(buttonId) else null

    fun compatEditorActive(): Boolean = initialized && nativeCompatEditorActive()

    fun compatModuleEnabled(moduleId: String, fallback: Boolean): Boolean =
        if (initialized) nativeCompatModuleEnabled(moduleId, fallback) else fallback

    fun compatButtonCommand(id: String, command: Int, x: Int, y: Int, value: Float) {
        if (CopperPreloaderBridge.isLoaded()) nativeCompatButtonCommand(id, command, x, y, value)
    }

    // ---- input ---------------------------------------------------------

    fun shouldConsumeTouch(action: Int, pointerId: Int, x: Float, y: Float): Boolean =
        initialized && nativeShouldConsumeTouch(action, pointerId, x, y)

    fun touch(action: Int, pointerId: Int, x: Float, y: Float) {
        if (initialized) nativeTouch(action, pointerId, x, y)
    }

    fun shouldConsumeKey(keyCode: Int, down: Boolean): Boolean =
        initialized && nativeShouldConsumeKey(keyCode, down)

    fun key(keyCode: Int, unicode: Int, down: Boolean) {
        if (initialized) nativeKey(keyCode, unicode, down)
    }

    /** Sends a full press + release for virtual key input (IME backspace). */
    fun keyTap(keyCode: Int) {
        if (!initialized) return
        nativeKey(keyCode, 0, true)
        nativeKey(keyCode, 0, false)
    }

    fun shouldConsumeText(): Boolean = initialized && nativeShouldConsumeText()

    fun text(value: String) {
        if (initialized) nativeText(value)
    }

    // ---- forwarding to mods -------------------------------------------

    fun dispatchTouchToMods(action: Int, pointerId: Int, x: Float, y: Float): Boolean =
        initialized && nativeDispatchTouchToMods(action, pointerId, x, y)

    fun dispatchKeyToMods(keyCode: Int, unicode: Int, down: Boolean): Boolean =
        initialized && nativeDispatchKeyToMods(keyCode, unicode, down)

    fun dispatchTextToMods(value: String): Boolean =
        initialized && nativeDispatchTextToMods(value)

    fun dispatchMouseToMods(button: Int, down: Boolean): Boolean =
        initialized && nativeDispatchMouseToMods(button, down)

    fun dispatchDocumentResult(success: Boolean, path: String, displayName: String, error: String) {
        if (initialized) nativeDispatchDocumentResult(success, path, displayName, error)
    }

    fun clearDocumentRequest() {
        if (initialized) nativeClearDocumentRequest()
    }

    // ---- native --------------------------------------------------------

    @JvmStatic
    private external fun nativeInitialize(filesDir: String, activity: Activity,
        panelDirectory: String, resetId: String, showFloatingEntry: Boolean): Boolean

    @JvmStatic
    private external fun nativeShutdown()

    @JvmStatic
    private external fun nativeAttachActivity(activity: Activity)

    @JvmStatic
    private external fun nativeDetachActivity()

    @JvmStatic
    private external fun nativeSetViewSize(width: Int, height: Int)

    @JvmStatic
    private external fun nativeSetDensity(density: Float)

    @JvmStatic
    private external fun nativeSetInsets(left: Float, top: Float, right: Float, bottom: Float)

    @JvmStatic
    private external fun nativeSetSystemDark(dark: Boolean)

    @JvmStatic
    private external fun nativeRequestOpen()

    @JvmStatic
    private external fun nativeRequestClose()

    @JvmStatic
    private external fun nativeRequestToggle()

    @JvmStatic
    private external fun nativeIsOpen(): Boolean
    private external fun nativeCompatButtons(): Array<String>
    private external fun nativeCompatPosition(buttonId: String): IntArray?
    private external fun nativeCompatEditorActive(): Boolean
    private external fun nativeCompatModuleEnabled(moduleId: String, fallback: Boolean): Boolean
    private external fun nativeCompatButtonCommand(id: String, command: Int, x: Int, y: Int, value: Float)

    @JvmStatic
    private external fun nativeShouldConsumeTouch(action: Int, pointerId: Int, x: Float, y: Float): Boolean

    @JvmStatic
    private external fun nativeTouch(action: Int, pointerId: Int, x: Float, y: Float)

    @JvmStatic
    private external fun nativeShouldConsumeKey(keyCode: Int, down: Boolean): Boolean

    @JvmStatic
    private external fun nativeKey(keyCode: Int, unicode: Int, down: Boolean)

    @JvmStatic
    private external fun nativeShouldConsumeText(): Boolean

    @JvmStatic
    private external fun nativeText(value: String)

    @JvmStatic
    private external fun nativeDispatchTouchToMods(action: Int, pointerId: Int, x: Float, y: Float): Boolean

    @JvmStatic
    private external fun nativeDispatchKeyToMods(keyCode: Int, unicode: Int, down: Boolean): Boolean

    @JvmStatic
    private external fun nativeDispatchTextToMods(value: String): Boolean

    @JvmStatic
    private external fun nativeDispatchMouseToMods(button: Int, down: Boolean): Boolean

    @JvmStatic
    private external fun nativeDispatchDocumentResult(
        success: Boolean,
        path: String,
        displayName: String,
        error: String,
    )

    @JvmStatic
    private external fun nativeClearDocumentRequest()
}
