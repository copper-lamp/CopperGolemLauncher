package com.copperlamp.coppergolem.game

import android.content.Context
import android.content.Intent
import android.content.pm.PackageInfo
import android.content.pm.PackageManager
import android.os.Build
import org.json.JSONObject
import java.io.File
import java.io.IOException

/**
 * 一个已导入的 MCBE 实例。所有启动链路（准备、加载、退出）都只通过
 * [name] 与 Rust 侧 `<filesDir>/data/versions/<name>` 约定定位磁盘文件，
 * 绝不接受来自 Intent 的绝对路径，避免路径逃逸。
 */
data class CopperGameInstance(
    val name: String,
    /**
     * Minecraft 版本号，例如 `1.21.130.20`；决定原生库加载顺序。
     *
     * 从实例的 base APK Manifest 读取。Intent 里同名参数只当
     * 诊断提示：深链是 `exported="true"` 的，任何应用都能构造一个假的版本号，
     * 按它选原生库加载顺序等于把启动策略交给外部应用。
     */
    val versionCode: String,
    val packageName: String,
    val root: File,
    val baseApk: File,
    val splitApks: List<File>
) {
    fun gameFilesDir(): File = CopperGameLayout.gameFilesDir(root)

    fun gameDataDir(): File = CopperGameLayout.gameDataDir(root)

    fun gameCacheDir(): File = CopperGameLayout.gameCacheDir(root)

    /**
     * Load enabled Android preload-native modules from this trusted instance.
     *
     * Order: load the preloader shared object, configure signature rules, copy
     * every module shared object into an immutable instance cache, load each
     * one, then let the preloader enable the modules. When [enabled] is false or
     * the instance has no native modules this is a no-op, so the launcher can
     * still start a game without the preloader inside the APK.
     */
    fun loadEnabledNativeModules(
        listener: CopperGameRuntimePreparer.ProgressListener,
        enabled: Boolean,
        signatureRules: (String) -> String
    ) {
        val modsDir = File(root, "mods")
        if (!modsDir.exists()) return
        requireNotSymlink(modsDir, "实例 mods 路径")
        require(modsDir.isDirectory) { "实例 mods 路径不是目录" }
        val modules = modsDir.listFiles() ?: throw IOException("无法读取实例 mods 目录")
        val nativeModules = modules
            .sortedBy { it.name }
            .mapNotNull { moduleDir -> readNativeModule(moduleDir) }
        if (nativeModules.isEmpty()) return
        if (!enabled) {
            listener.onLog("原生模组加载已关闭，跳过 ${nativeModules.size} 个模组")
            return
        }
        check(CopperPreloaderBridge.ensureLoaded()) {
            "缺少原生模组加载器（Preloader），无法加载已启用的原生模组。请重新安装包含该组件的启动器，或在设置中关闭原生模组。"
        }
        val rulesPath = signatureRules(versionCode)
        CopperPreloaderBridge.configureSignatureRules(rulesPath, versionCode)
        listener.onLog("Preloader 已就绪，开始加载 ${nativeModules.size} 个原生模组")

        val cacheRoot = File(root, "cache/native-mods")
        for (module in nativeModules) {
            val cachedLibrary = stageModuleLibrary(module, cacheRoot)
            listener.onLog("加载原生模组: ${module.dir.name}/${module.entry}")
            System.load(cachedLibrary.absolutePath)
            check(CopperPreloaderBridge.loadMod(cachedLibrary.absolutePath, module.dir.absolutePath)) {
                "原生模组 ${module.dir.name} 加载失败"
            }
        }
        CopperPreloaderBridge.enableLoadedMods()
        listener.onLog("原生模组已启用")
    }

    private data class NativeModule(
        val dir: File,
        val entry: String
    )

    private fun readNativeModule(moduleDir: File): NativeModule? {
        if (!moduleDir.exists()) return null
        requireNotSymlink(moduleDir, "模组目录 ${moduleDir.name}")
        if (!moduleDir.isDirectory) return null
        val manifestFile = File(moduleDir, "manifest.json")
        if (!manifestFile.exists()) return null
        require(manifestFile.isFile) { "模组 ${moduleDir.name} 的 manifest.json 不是文件" }
        val manifest = try {
            JSONObject(manifestFile.readText())
        } catch (error: Exception) {
            throw IllegalStateException("模组 ${moduleDir.name} 的 manifest.json 无效: ${error.message}", error)
        }
        if (manifest.optString("type") != "preload-native") return null
        val entry = manifest.optString("entry").trim()
        require(entry.isNotEmpty() && entry.endsWith(".so", ignoreCase = true)) {
            "模组 ${moduleDir.name} 的 entry 必须是 .so 文件"
        }
        val canonicalModule = moduleDir.canonicalFile
        var cursor = canonicalModule
        for (part in entry.replace('\\', '/').split('/')) {
            cursor = File(cursor, part)
            requireNotSymlink(cursor, "模组 entry")
        }
        val canonicalEntry = File(canonicalModule, entry).canonicalFile
        val modulePath = canonicalModule.path + File.separator
        require(canonicalEntry.path.startsWith(modulePath) && canonicalEntry.isFile) {
            "模组 ${moduleDir.name} 的 entry 非法或不在模组目录内: $entry"
        }
        return NativeModule(canonicalModule, entry)
    }

    /**
     * Copy the module shared objects into `<instance>/cache/native-mods` before
     * loading. Loading from the user-writable mod directory would let anything
     * that can write there swap the library under a running process; the cache
     * copy is made read-only and rebuilt for every launch.
     */
    private fun stageModuleLibrary(module: NativeModule, cacheRoot: File): File {
        val targetDir = File(cacheRoot, module.dir.name)
        if (targetDir.exists()) {
            targetDir.deleteRecursively()
        }
        check(targetDir.mkdirs()) { "无法创建原生模组缓存目录: ${targetDir.absolutePath}" }
        copySharedObjects(module.dir, module.dir, targetDir)
        val entryName = module.entry.replace('\\', '/')
        val cachedEntry = File(targetDir, entryName)
        require(cachedEntry.isFile && cachedEntry.length() > 0L) {
            "原生模组 ${module.dir.name} 的入口文件未复制成功"
        }
        return cachedEntry
    }

    private fun copySharedObjects(moduleDir: File, current: File, targetDir: File) {
        val children = current.listFiles() ?: throw IOException("无法读取模组目录: ${current.absolutePath}")
        for (child in children) {
            requireNotSymlink(child, "模组文件 ${child.name}")
            if (child.isDirectory) {
                copySharedObjects(moduleDir, child, targetDir)
                continue
            }
            if (!child.isFile || !child.name.endsWith(".so", ignoreCase = true)) continue
            val relative = child.relativeTo(moduleDir)
            val target = File(targetDir, relative.path)
            target.parentFile?.mkdirs()
            child.copyTo(target, overwrite = true)
            target.setReadOnly()
        }
    }

    private fun requireNotSymlink(file: File, label: String) {
        val mode = android.system.Os.lstat(file.absolutePath).st_mode
        require((mode and android.system.OsConstants.S_IFMT) != android.system.OsConstants.S_IFLNK) {
            "$label 不能是符号链接"
        }
    }

    companion object {
        const val EXTRA_INSTANCE = "com.copperlamp.coppergolem.extra.INSTANCE"

        /**
         * 调用方给的版本号**提示**（深链 query 中的 `version_name`）。
         *
         * 只用于和 `version.json` 交叉比对、发现调用链传错参数，不参与任何
         * 决策：安卓侧不再有「Intent extra 优先」这条路径。
         */
        const val EXTRA_VERSION_HINT = "com.copperlamp.coppergolem.extra.VERSION_HINT"

        const val EXTRA_PACKAGE = "com.copperlamp.coppergolem.extra.PACKAGE"

        /** Whether the launcher should load enabled preload-native modules. */
        const val EXTRA_NATIVE_MODS = "com.copperlamp.coppergolem.extra.NATIVE_MODS"

        /**
         * 从 Intent 解析实例并校验磁盘布局。
         *
         * 校验失败一律抛出，让上层把准备失败原样显示给用户，而不是带着
         * 半成品目录进入 Mojang 的 native 初始化。
         *
         * 实例目录按**精确名优先**定位（见 [CopperGameLayout.resolveInstanceDir]），
         * 版本号来自验证过包名的 base APK。
         */
        fun fromIntent(context: Context, intent: Intent): CopperGameInstance {
            val rawName = intent.getStringExtra(EXTRA_INSTANCE)
                ?: throw IllegalArgumentException("缺少实例名")
            require(rawName.isNotBlank()) { "实例名为空" }

            val root = CopperGameLayout.resolveInstanceDir(context, rawName)
            val name = root.name

            val baseApk = CopperGameLayout.baseApk(root)
            require(baseApk.isFile) { "实例缺少 ${CopperGameLayout.BASE_APK}" }
            require(baseApk.length() > 0L) { "${CopperGameLayout.BASE_APK} 为空" }

            val archive = verifyPackage(context, baseApk)
            val version = archive.versionName.orEmpty().trim()
            require(version.any { it in '1'..'9' }) { "APK 未提供有效的 Minecraft 版本号: $version" }
            val hint = intent.getStringExtra(EXTRA_VERSION_HINT).orEmpty().trim()
            if (hint.isNotEmpty() && hint != version) {
                // 不当作错误：调用方（深链 / 事件）传的值本来就不可信，权威值在
                // version.json。留痕是为了在真机 logcat 里一眼看出是谁传错了。
                CopperGameTrace.ensure(intent).warning(
                    "调用方给的版本号 $hint 与 APK 的 $version 不一致，已按 APK 执行"
                )
            }

            return CopperGameInstance(
                name = name,
                versionCode = version,
                packageName = archive.packageName,
                root = root,
                baseApk = baseApk,
                splitApks = CopperGameLayout.splitApks(root)
            )
        }

        /**
         * 读取 `<实例目录>/version.json` 里的安卓元数据。
         *
         * Rust 侧 `game_download_import_apk` 在导入后会做同样的自检，缺字段
         * 时导入直接失败；这里再校验一次是因为文件可能在导入之后被人为改动，
         * 而缺版本号会让原生库加载顺序静默退化。
         */
        fun readVersionMeta(root: File, name: String): VersionFileMeta {
            val file = File(root, CopperGameLayout.VERSION_JSON)
            require(file.isFile) { "实例 `$name` 缺少 ${CopperGameLayout.VERSION_JSON}" }
            val raw = try {
                file.readText()
            } catch (error: Exception) {
                throw IllegalStateException(
                    "实例 `$name` 的 ${CopperGameLayout.VERSION_JSON} 读取失败: ${error.message}"
                )
            }
            val json = try {
                JSONObject(raw)
            } catch (error: Exception) {
                throw IllegalStateException(
                    "实例 `$name` 的 ${CopperGameLayout.VERSION_JSON} 不是合法 JSON: ${error.message}"
                )
            }
            val android = json.optJSONObject("android")
                ?: throw IllegalStateException("实例 `$name` 缺少安卓元数据，无法作为安卓实例启动")

            val versionName = android.optString("versionName").trim()
            require(versionName.isNotEmpty()) {
                "实例 `$name` 缺少版本号，无法确定原生库加载顺序"
            }
            val packageName = android.optString("packageName").trim()
            return VersionFileMeta(
                name = json.optString("name").trim(),
                versionName = versionName,
                packageName = packageName,
                packageDir = android.optString("packageDir").trim(),
                libCacheDir = android.optString("libCacheDir").trim()
            )
        }

        /**
         * 用 `PackageManager` 校验 base APK 确实是 MCBE。
         *
         * 导入时 Rust 已做 ZIP 结构校验，这里补的是包名维度的最终确认：
         * 错误的 base APK 会让 `System.load("libminecraftpe.so")` 之后在
         * native 层以极难定位的方式崩溃。
         */
        private fun verifyPackage(context: Context, baseApk: File): PackageInfo {
            val flags = PackageManager.GET_META_DATA or
                PackageManager.MATCH_UNINSTALLED_PACKAGES
            val info = context.packageManager
                .getPackageArchiveInfo(baseApk.absolutePath, flags)
                ?: throw IllegalStateException("无法解析 ${baseApk.name} 的 AndroidManifest")
            require(info.packageName == CopperGameLayout.MC_PACKAGE) {
                "包名不是 ${CopperGameLayout.MC_PACKAGE}: ${info.packageName}"
            }
            info.applicationInfo?.let { appInfo ->
                appInfo.sourceDir = baseApk.absolutePath
                appInfo.publicSourceDir = baseApk.absolutePath
            }
            return info
        }

        /** 读取导入 APK 的 `versionName`（Minecraft 用的 `1.21.x.y` 形式）。 */
        fun readApkVersionName(context: Context, apk: File): String =
            try {
                context.packageManager
                    .getPackageArchiveInfo(apk.absolutePath, 0)
                    ?.versionName
                    .orEmpty()
            } catch (_: PackageManager.NameNotFoundException) {
                ""
            }

        fun longVersionCode(info: PackageInfo): Long =
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) info.longVersionCode
            else info.versionCode.toLong()
    }
}

/** `version.json` 中安卓侧真正被消费的字段。 */
data class VersionFileMeta(
    val name: String,
    val versionName: String,
    val packageName: String,
    val packageDir: String,
    val libCacheDir: String
)
