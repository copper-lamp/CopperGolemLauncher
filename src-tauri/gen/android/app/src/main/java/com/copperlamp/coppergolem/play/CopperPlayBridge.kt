package com.copperlamp.coppergolem.play

import android.app.ActivityManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInfo
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.content.res.Resources
import android.opengl.EGL14
import android.opengl.EGLConfig
import android.opengl.EGLContext
import android.opengl.EGLDisplay
import android.opengl.EGLSurface
import android.opengl.GLES20
import android.os.Build
import android.util.DisplayMetrics
import android.util.Log
import android.view.WindowManager
import org.json.JSONArray
import org.json.JSONObject
import java.util.Collections
import java.util.Locale
import java.util.TimeZone
import java.util.TreeSet

/**
 * Android 侧 Google Play 桥。
 *
 * 职责只有两个，且都不含业务逻辑：
 * 1. 把本机 Build / 屏幕 / GLES / 系统特性整理成 Play 需要的设备描述 JSON；
 * 2. 启动 Google 登录页 Activity。协议与令牌交换全部在 Rust 内核完成。
 *
 * Rust 无法从原生线程 `FindClass` 应用类（会走系统 ClassLoader），所以类加载时
 * 主动把对象交给 Rust；符号名是跨语言契约，改名必须同步 `play/host.rs`。
 */
object CopperPlayBridge {
    private const val TAG = "CopperPlayBridge"
    private const val EXTRA_REQUEST_ID = "requestId"

    /** 未安装 Play 服务 / 商店时的兜底版本，与 Play 客户端的设备注册惯例一致。 */
    private const val FALLBACK_GMS_VERSION = 251333035L
    private const val FALLBACK_VENDING_VERSION = 84582130L
    private const val FALLBACK_VENDING_VERSION_NAME = "45.8.21-31 [0] [PR] 747433787"

    /** 启动器只能运行 arm64-v8a 的原生库，因此始终索取该 ABI 的包。 */
    private const val TARGET_ABI = "arm64-v8a"

    @Volatile
    private var appContext: Context? = null

    @Volatile
    private var cachedProfile: String? = null

    @JvmStatic
    private external fun nativeRegisterBridge(bridge: Class<*>)

    init {
        try {
            nativeRegisterBridge(CopperPlayBridge::class.java)
        } catch (error: UnsatisfiedLinkError) {
            Log.e(TAG, "原生库未加载，Google Play 桥不可用: ${error.message}")
        }
    }

    /** 由 `CopperCoreApplication.onCreate` 调用，早于任何 Play 请求。 */
    @JvmStatic
    fun initialize(context: Context) {
        appContext = context.applicationContext
    }

    /** Rust 就绪探针。 */
    @JvmStatic
    fun isReady(): Boolean = appContext != null

    /**
     * 设备描述 JSON。
     *
     * 字段名与 Rust `DeviceProfile` 的 camelCase 反序列化一一对应；新增字段必须
     * 两侧同时改，否则 Serde 会直接拒绝整份描述。
     */
    @JvmStatic
    fun deviceProfile(): String {
        cachedProfile?.let { return it }
        synchronized(this) {
            cachedProfile?.let { return it }
            val context = appContext ?: throw IllegalStateException("Play 桥未初始化")
            val profile = buildProfile(context).toString()
            cachedProfile = profile
            return profile
        }
    }

    /** 打开 Google 登录页；返回是否成功发出 Intent。 */
    @JvmStatic
    fun startSignIn(requestId: String): Boolean {
        val context = appContext ?: return false
        return try {
            val intent = Intent(context, CopperGoogleSignInActivity::class.java).apply {
                putExtra(EXTRA_REQUEST_ID, requestId)
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            context.startActivity(intent)
            true
        } catch (error: Throwable) {
            Log.e(TAG, "无法打开 Google 登录页: ${error.message}", error)
            false
        }
    }

    private fun buildProfile(context: Context): JSONObject {
        val packageManager = context.packageManager
        val gmsVersion = installedVersion(packageManager, "com.google.android.gms")
            ?: FALLBACK_GMS_VERSION
        val vending = packageInfo(packageManager, "com.android.vending")
        val vendingVersion = vending?.longVersionCode ?: FALLBACK_VENDING_VERSION
        val vendingName = vending?.versionName ?: FALLBACK_VENDING_VERSION_NAME

        val configuration = context.resources.configuration
        val metrics = DisplayMetrics()
        val windowManager = context.getSystemService(WindowManager::class.java)
        if (windowManager != null) {
            @Suppress("DEPRECATION")
            windowManager.defaultDisplay.getRealMetrics(metrics)
        } else {
            metrics.setTo(context.resources.displayMetrics)
        }

        val activityManager = context.getSystemService(ActivityManager::class.java)
        val glEsVersion = activityManager?.deviceConfigurationInfo?.reqGlEsVersion?.toLong() ?: 0x30002L
        val memoryInfo = ActivityManager.MemoryInfo()
        activityManager?.getMemoryInfo(memoryInfo)
        val totalMemory = if (memoryInfo.totalMem > 0) memoryInfo.totalMem else 8L * 1024 * 1024 * 1024

        val features = TreeSet<String>()
        packageManager.systemAvailableFeatures?.filterNotNull()?.forEach { info ->
            info.name?.let(features::add)
        }

        val sharedLibraries = packageManager.systemSharedLibraryNames
            ?.sorted()
            ?: Collections.emptyList()

        val locales = TreeSet<String>()
        Resources.getSystem().assets.locales?.forEach { name ->
            if (!name.isNullOrEmpty()) locales.add(name.replace('-', '_'))
        }
        if (locales.isEmpty()) locales.add("en_US")

        val glExtensions = readGlExtensions().ifEmpty {
            listOf("GL_OES_compressed_ETC1_RGB8_texture")
        }

        val locale = Locale.getDefault()
        val language = locale.language.ifEmpty { "en" }.lowercase(Locale.ROOT)
        val country = locale.country.ifEmpty { "us" }.lowercase(Locale.ROOT)

        return JSONObject().apply {
            put("fingerprint", Build.FINGERPRINT)
            put("hardware", Build.HARDWARE)
            put("brand", Build.BRAND)
            put("radio", valueOr(Build.getRadioVersion(), "unknown"))
            put("bootloader", Build.BOOTLOADER)
            put("device", Build.DEVICE)
            put("model", Build.MODEL)
            put("manufacturer", Build.MANUFACTURER)
            put("product", Build.PRODUCT)
            put("buildId", Build.ID)
            put("release", Build.VERSION.RELEASE)
            put("sdk", Build.VERSION.SDK_INT)
            put("gmsVersion", gmsVersion)
            put("vendingVersion", vendingVersion)
            put("vendingVersionName", vendingName)
            put("touchScreen", configuration.touchscreen)
            put("keyboard", configuration.keyboard)
            put("navigation", configuration.navigation)
            put("screenLayout", configuration.screenLayout and Configuration.SCREENLAYOUT_SIZE_MASK)
            put("density", metrics.densityDpi)
            put("screenWidth", minOf(metrics.widthPixels, metrics.heightPixels))
            put("screenHeight", maxOf(metrics.widthPixels, metrics.heightPixels))
            put("glEsVersion", glEsVersion)
            put("totalMemory", totalMemory)
            put("lowRam", activityManager?.isLowRamDevice ?: false)
            put("features", JSONArray(features.toList()))
            put("sharedLibraries", JSONArray(sharedLibraries))
            put("locales", JSONArray(locales.toList()))
            put("glExtensions", JSONArray(glExtensions))
            put("languageTag", locale.toLanguageTag())
            put("locale", locale.toString())
            put("languageCode", language)
            put("countryCode", country)
            put("timeZone", TimeZone.getDefault().id)
            put("targetAbi", TARGET_ABI)
        }
    }

    private fun valueOr(value: String?, fallback: String): String =
        if (value.isNullOrEmpty()) fallback else value

    private fun packageInfo(packageManager: PackageManager, name: String): PackageInfo? = try {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            packageManager.getPackageInfo(name, PackageManager.PackageInfoFlags.of(0))
        } else {
            @Suppress("DEPRECATION")
            packageManager.getPackageInfo(name, 0)
        }
    } catch (error: PackageManager.NameNotFoundException) {
        null
    }

    private fun installedVersion(packageManager: PackageManager, name: String): Long? =
        packageInfo(packageManager, name)?.longVersionCode

    /** 用离屏上下文读取本机 GLES 扩展；失败时返回空列表。 */
    private fun readGlExtensions(): List<String> {
        var display = EGL14.EGL_NO_DISPLAY
        var context = EGL14.EGL_NO_CONTEXT
        var surface = EGL14.EGL_NO_SURFACE
        try {
            display = EGL14.eglGetDisplay(EGL14.EGL_DEFAULT_DISPLAY)
            if (display == EGL14.EGL_NO_DISPLAY) return emptyList()
            val version = IntArray(2)
            if (!EGL14.eglInitialize(display, version, 0, version, 1)) return emptyList()
            val attributes = intArrayOf(
                EGL14.EGL_RENDERABLE_TYPE, EGL14.EGL_OPENGL_ES2_BIT,
                EGL14.EGL_SURFACE_TYPE, EGL14.EGL_PBUFFER_BIT,
                EGL14.EGL_NONE
            )
            val configs = arrayOfNulls<EGLConfig>(1)
            val count = IntArray(1)
            if (!EGL14.eglChooseConfig(display, attributes, 0, configs, 0, 1, count, 0) || count[0] == 0) {
                return emptyList()
            }
            context = EGL14.eglCreateContext(
                display, configs[0], EGL14.EGL_NO_CONTEXT,
                intArrayOf(EGL14.EGL_CONTEXT_CLIENT_VERSION, 2, EGL14.EGL_NONE), 0
            )
            if (context == EGL14.EGL_NO_CONTEXT) return emptyList()
            surface = EGL14.eglCreatePbufferSurface(
                display, configs[0],
                intArrayOf(EGL14.EGL_WIDTH, 1, EGL14.EGL_HEIGHT, 1, EGL14.EGL_NONE), 0
            )
            if (surface == EGL14.EGL_NO_SURFACE) return emptyList()
            if (!EGL14.eglMakeCurrent(display, surface, surface, context)) return emptyList()
            val extensions = GLES20.glGetString(GLES20.GL_EXTENSIONS) ?: return emptyList()
            return extensions.split(' ')
                .map { it.trim() }
                .filter { it.isNotEmpty() }
                .distinct()
                .sorted()
        } catch (error: Throwable) {
            Log.w(TAG, "读取 GLES 扩展失败: ${error.message}")
            return emptyList()
        } finally {
            if (display != EGL14.EGL_NO_DISPLAY) {
                EGL14.eglMakeCurrent(
                    display, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_CONTEXT
                )
                if (surface != EGL14.EGL_NO_SURFACE) EGL14.eglDestroySurface(display, surface)
                if (context != EGL14.EGL_NO_CONTEXT) EGL14.eglDestroyContext(display, context)
                EGL14.eglTerminate(display)
            }
        }
    }
}
