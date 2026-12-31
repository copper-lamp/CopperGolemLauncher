package com.copperlamp.coppergolem.game

import android.content.Context
import android.content.Intent
import android.content.pm.PackageInfo
import android.content.pm.PackageManager
import android.os.Build
import android.util.Log
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.IOException
import java.security.MessageDigest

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

    fun panelOptions(): Pair<Boolean, String> {
        // These presentation settings are optional; a malformed value cannot stop launch.
        val android = runCatching {
            JSONObject(File(root, CopperGameLayout.VERSION_JSON).readText()).optJSONObject("android")
        }.getOrNull()
        return (android?.optBoolean("showModPanel", true) ?: true) to
            android?.optString("modPanelResetId").orEmpty()
    }

    fun gameDataDir(): File = CopperGameLayout.gameDataDir(root)

    fun gameCacheDir(): File = CopperGameLayout.gameCacheDir(root)

    /**
     * Load enabled Android preload-native modules from this trusted instance.
     *
     * Order: load the preloader shared object, configure signature rules, copy
     * every module shared object into the app-private code cache, then load each
     * one for the preloader to enable later. When [enabled] is false or
     * the instance has no native modules this is a no-op, so the launcher can
     * still start a game without the preloader inside the APK.
     */
    fun loadEnabledNativeModules(
        context: Context,
        listener: CopperGameRuntimePreparer.ProgressListener,
        enabled: Boolean,
        signatureRules: (String) -> String
    ): List<File> {
        if (!enabled) {
            Log.i("CopperNativeMods", "scan version=$versionCode enabled=false")
            return emptyList()
        }
        val modsDir = File(root, "mods")
        if (!modsDir.exists()) {
            Log.i("CopperNativeMods", "scan version=$versionCode missingModsDirectory")
            return emptyList()
        }
        requireNotSymlink(modsDir, "实例 mods 路径")
        require(modsDir.isDirectory) { "实例 mods 路径不是目录" }
        val modules = modsDir.listFiles() ?: throw IOException("无法读取实例 mods 目录")
        val nativeModules = modules
            .sortedBy { it.name }
            .mapNotNull { moduleDir ->
                try {
                    readNativeModule(moduleDir)
                } catch (error: Exception) {
                    Log.w("CopperNativeMods", "scan module=${moduleDir.name}", error)
                    listener.onLog("模组 ${moduleDir.name} 清单或目录无效，已跳过: ${error.message}")
                    null
                }
            }
        Log.i("CopperNativeMods", "scan version=$versionCode enabled=$enabled entries=${modules.size} candidates=${nativeModules.size}")
        if (nativeModules.isEmpty()) return emptyList()

        // A module may target a specific Minecraft build range. Incompatible
        // entries are skipped (never loaded) and reported in the prepare log so
        // the user can see why a mod did not appear in the panel.
        val (compatible, incompatible) = nativeModules.partition { module ->
            module.minecraftVersions.isBlank() || MinecraftVersionSpec.matches(versionCode, module.minecraftVersions)
        }
        Log.i("CopperNativeMods", "compatibility version=$versionCode compatible=${compatible.size} skipped=${incompatible.size}")
        for (module in incompatible) {
            listener.onLog(
                "跳过不兼容模组 ${module.dir.name}: 需要 Minecraft ${module.minecraftVersions}，当前 $versionCode"
            )
        }
        if (compatible.isEmpty()) {
            listener.onLog("没有与 Minecraft $versionCode 兼容的原生模组")
            return emptyList()
        }
        check(CopperPreloaderBridge.ensureLoaded()) {
            "缺少原生模组加载器（Preloader），无法加载已启用的原生模组。请重新安装包含该组件的启动器，或在设置中关闭原生模组。"
        }
        // 部分 Levi 模组校验启动器包名/进程名，不匹配就拒绝加载或注册。
        // 在第一个模组 dlopen 之前把**本进程**身份改成 LeviLauncher：
        // prctl(PR_SET_MM) 与 __progname 都是进程私有状态，启动器主进程不受影响。
        // 注意副作用：此后 adb ps 里看到的是 org.levimc.launcher，不再是我们包名。
        val spoofBits = CopperPreloaderBridge.spoofProcessIdentity(LEVI_PROCESS_NAME)
        Log.i(
            "CopperNativeMods",
            "identity spoof bits=$spoofBits (${CopperPreloaderBridge.readProcessIdentity()})",
        )

        val rulesPath = signatureRules(versionCode)
        CopperPreloaderBridge.configureSignatureRules(rulesPath, versionCode)
        listener.onLog("Preloader 已就绪，开始加载 ${compatible.size} 个原生模组")

        // Instances may live on shared storage outside the linker namespace.
        // Use the canonical path, not the instance name, to isolate executable copies.
        val instanceKey = MessageDigest.getInstance("SHA-256")
            .digest(root.canonicalPath.toByteArray(Charsets.UTF_8))
            .joinToString("") { "%02x".format(it) }
        val libraryCache = File(context.applicationContext.codeCacheDir, "native-mods/$instanceKey")
        val resourceCache = File(root, "cache/native-mods")
        var runtimePrepared = false
        val acceptedDirs = mutableListOf<File>()
        for ((index, module) in compatible.withIndex()) {
            listener.onLog("加载原生模组: ${module.dir.name}/${module.entry}")
            try {
                val cachedLibrary = stageModuleLibrary(module, libraryCache)
                if (!runtimePrepared) {
                    CopperPreloaderBridge.prepareRuntime()
                    runtimePrepared = true
                }
                System.load(cachedLibrary.absolutePath)
                // Preloader 在 load 阶段绑定目录名作为所有者；enable 之后才知道
                // 模块是否注册成功，不能用已接受的 dlopen 路径重试其回调。
                var accepted = false
                for (candidate in moduleRootCandidates(module)) {
                    val modRoot = moduleRootForPreloader(module, candidate, resourceCache)
                    if (CopperPreloaderBridge.loadMod(cachedLibrary.absolutePath, modRoot.absolutePath)) {
                        accepted = true
                        Log.i("CopperNativeMods", "loaded ${module.dir.name} as $candidate")
                        break
                    }
                }
                if (accepted) {
                    acceptedDirs.add(module.dir)
                } else {
                    Log.w("CopperNativeMods", "load index=$index rejectedByPreloader")
                    listener.onLog("模组 ${module.dir.name} 加载失败，已跳过")
                }
            } catch (error: Throwable) {
                Log.w("CopperNativeMods", "load index=$index module=${module.dir.name}", error)
                listener.onLog("模组 ${module.dir.name} 加载异常，已跳过: ${error.message}")
            }
        }
        // 模组启用留到 CopperGameActivity，届时桥接层已绑定游戏 Activity。
        val loaded = acceptedDirs.size
        Log.i("CopperNativeMods", "handoff version=$versionCode accepted=$loaded candidates=${compatible.size}")
        if (loaded > 0) {
            listener.onLog("已加载 $loaded/${compatible.size} 个原生模组，进入游戏后启用")
        } else {
            listener.onLog("没有原生模组加载成功")
        }
        return acceptedDirs
    }

    private data class NativeModule(
        val dir: File,
        val entry: String,
        /** Raw `minecraft_versions` declaration, empty when the mod is universal. */
        val minecraftVersions: String,
        /**
         * 清单里的 `name`。preloader 把**目录名**当模组 ID，而模组在运行时
         * 用这个 name 注册 HUD 模块/按键；两者不一致（LeviCursor vs levicursor）
         * 会被判为「不属于该模组」并整块丢弃，用户看到的就是一个按键都没有。
         */
        val manifestName: String
    )

    private fun readNativeModule(moduleDir: File): NativeModule? {
        if (!moduleDir.exists()) return null
        requireNotSymlink(moduleDir, "模组目录 ${moduleDir.name}")
        if (!moduleDir.isDirectory) return null
        val manifestFile = File(moduleDir, "manifest.json")
        if (!manifestFile.exists()) return null
        requireNotSymlink(manifestFile, "模组 manifest.json")
        require(manifestFile.isFile) { "模组 ${moduleDir.name} 的 manifest.json 不是文件" }
        val manifest = try {
            JSONObject(manifestFile.readText())
        } catch (error: Exception) {
            throw IllegalStateException("模组 ${moduleDir.name} 的 manifest.json 无效: ${error.message}", error)
        }
        if (manifest.optString("type") != "preload-native") return null
        val entry = manifest.optString("entry").trim().replace('\\', '/')
        require(entry.isNotEmpty() && entry.endsWith(".so", ignoreCase = true)) {
            "模组 ${moduleDir.name} 的 entry 必须是 .so 文件"
        }
        val minecraftVersions = readMinecraftVersions(manifest)
        val canonicalModule = moduleDir.canonicalFile
        var cursor = canonicalModule
        for (part in entry.split('/')) {
            require(part.isNotEmpty() && part != "." && part != "..") { "模组 entry 路径包含非法段" }
            cursor = File(cursor, part)
            requireNotSymlink(cursor, "模组 entry")
        }
        val canonicalEntry = File(canonicalModule, entry).canonicalFile
        val modulePath = canonicalModule.path + File.separator
        require(canonicalEntry.path.startsWith(modulePath) && canonicalEntry.isFile) {
            "模组 ${moduleDir.name} 的 entry 非法或不在模组目录内: $entry"
        }
        val manifestName = manifest.optString("name").trim()
        return NativeModule(canonicalModule, entry, minecraftVersions, manifestName)
    }

    /**
     * Reads `minecraft_versions`, accepting either a single string or an array.
     * Array entries are joined with commas, which [MinecraftVersionSpec] treats
     * as alternatives.
     */
    private fun readMinecraftVersions(manifest: JSONObject): String {
        val value = manifest.opt("minecraft_versions") ?: return ""
        return when (value) {
            is JSONArray -> (0 until value.length())
                .mapNotNull { index -> value.optString(index, "").trim().takeIf { it.isNotEmpty() } }
                .joinToString(",")
            is String -> value.trim()
            JSONObject.NULL -> ""
            else -> value.toString().trim()
        }
    }

    /**
     * Copy the module shared objects into the internal code cache before
     * loading. Loading from the user-writable mod directory would let anything
     * that can write there swap the library under a running process; the cache
     * copy is made read-only and rebuilt for every launch.
     */
    private fun stageModuleLibrary(module: NativeModule, cacheRoot: File): File {
        val targetDir = File(cacheRoot, module.dir.name)
        check(!targetDir.exists() || targetDir.deleteRecursively()) {
            "无法清理原生模组缓存目录: ${targetDir.absolutePath}"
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

    /**
     * 市场目录是安装标识，包内 name 是与 Levi 安装目录一致的首选。
     * 无有效包名或首选在加载阶段被拒绝时，回退到安装目录名。
     */
    private fun moduleRootCandidates(module: NativeModule): List<String> {
        val raw = module.manifestName.ifEmpty { module.dir.name }
        return listOf(raw.trim(), module.dir.name).distinct().filter {
            it.isNotEmpty() && it != "." && it != ".." && it.none { ch -> ch == '/' || ch == '\\' || ch.isISOControl() }
        }
    }
    /**
     * 给 preloader 用的模组根目录：目录名必须是模组自报的 `name`。
     *
     * 市场按 `owner-repo` 命名目录，模组内部却用清单 `name` 注册模块与按键；
     * preloader 拿目录名当 modId 严格比对，不一致就把整块注册丢弃。这里复制
     * 一份清单与入口到 `name` 目录下，保证两边一致；名字已经相同就直接用原目录。
     */
    private fun moduleRootForPreloader(module: NativeModule, wanted: String, cacheRoot: File): File {
        if (wanted == module.dir.name) return module.dir
        val root = listOf(cacheRoot.parentFile!!, cacheRoot, File(cacheRoot, "roots"),
            File(cacheRoot, "roots/${module.dir.name}"), File(cacheRoot, "roots/${module.dir.name}/$wanted"))
            .onEach { directory ->
                check(directory.isDirectory || directory.mkdir()) { "无法创建原生模组目录: ${directory.absolutePath}" }
                requireNotSymlink(directory, "模组别名目录")
            }.last()
        for (child in root.listFiles() ?: throw IOException("无法读取模组别名目录")) {
            requireNotSymlink(child, "模组别名文件")
            if (child.name != "config" && child.name != "data") {
                check(child.deleteRecursively()) { "无法刷新模组别名文件: ${child.name}" }
            }
        }
        copyModuleTree(module.dir, module.dir, root)
        return root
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
            check(target.setReadOnly()) { "无法将原生模组缓存设为只读: ${target.absolutePath}" }
        }
    }

    /** 复制模组目录的全部普通文件（含清单、图标、资源），保留相对路径。 */
    private fun copyModuleTree(moduleDir: File, current: File, targetDir: File) {
        val children = current.listFiles() ?: throw IOException("无法读取模组目录: ${current.absolutePath}")
        for (child in children) {
            requireNotSymlink(child, "模组文件 ${child.name}")
            val relative = child.relativeTo(moduleDir)
            val target = File(targetDir, relative.path)
            if (target.exists()) requireNotSymlink(target, "模组别名目标")
            if (child.isDirectory) {
                copyModuleTree(moduleDir, child, targetDir)
                continue
            }
            if (!child.isFile) continue
            if (target.exists()) {
                if (relative.path.substringBefore(File.separator).let { it == "config" || it == "data" }) continue
            }
            target.parentFile?.mkdirs()
            child.copyTo(target, overwrite = true)
        }
    }

    private fun requireNotSymlink(file: File, label: String) {
        val mode = android.system.Os.lstat(file.absolutePath).st_mode
        require((mode and android.system.OsConstants.S_IFMT) != android.system.OsConstants.S_IFLNK) {
            "$label 不能是符号链接"
        }
    }

    companion object {
        /** 模组包名校验认的启动器进程名；只在 :game 进程内生效。 */
        const val LEVI_PROCESS_NAME = "org.levimc.launcher"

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
        internal const val EXTRA_INSTANCE_DIR = "com.copperlamp.coppergolem.extra.INSTANCE_DIR"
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

            val root = intent.getStringExtra(EXTRA_INSTANCE_DIR)?.let { path ->
                File(path).also { require(it.isAbsolute && it.name == rawName && it.isDirectory) { "实例目录不可用: $rawName" } }
            } ?: CopperGameLayout.resolveInstanceDir(context, rawName)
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

/**
 * Minecraft version matcher for `minecraft_versions` in a preload-native mod
 * manifest.
 *
 * Supported syntax:
 * - comparators: `>=1.21.0`, `>`, `<=`, `<`, `=`, `==`;
 * - wildcards: `1.21.x`, `1.21.*` (prefix match);
 * - alternatives separated by `,` or `;`;
 * - conjunctions separated by whitespace, e.g. `>=1.21.0 <1.22.0`.
 *
 * A blank spec means "universal". Missing components count as zero, so
 * `1.21` equals `1.21.0`.
 */
private object MinecraftVersionSpec {
    fun matches(current: String, spec: String): Boolean {
        if (spec.isBlank()) return true
        val alternatives = spec.split(',', ';').map { it.trim() }.filter { it.isNotEmpty() }
        if (alternatives.isEmpty()) return true
        return alternatives.any { alternative ->
            alternative.split(Regex("\\s+")).filter { it.isNotEmpty() }.all { term -> matchesTerm(current, term) }
        }
    }

    private fun matchesTerm(current: String, term: String): Boolean {
        val match = Regex("^(>=|<=|>|<|==|=)?\\s*(.+)$").find(term.trim()) ?: return false
        val operator = match.groupValues[1]
        val raw = match.groupValues[2].trim()
        if (raw.isEmpty()) return false
        if (raw.contains('*') || raw.contains('x', ignoreCase = true)) {
            return matchesWildcard(current, raw)
        }
        val target = parseVersion(raw) ?: return false
        val actual = parseVersion(current) ?: return false
        val comparison = compare(actual, target)
        return when (operator) {
            ">=" -> comparison >= 0
            "<=" -> comparison <= 0
            ">" -> comparison > 0
            "<" -> comparison < 0
            else -> comparison == 0
        }
    }

    private fun matchesWildcard(current: String, raw: String): Boolean {
        if (raw.length > 128 || current.length > 128) return false
        if (current.isEmpty() || current.split('.').any { part ->
                part.isEmpty() || part.any { it !in '0'..'9' }
            }) return false

        var reachable = BooleanArray(current.length + 1)
        reachable[0] = true
        for ((index, ch) in raw.withIndex()) {
            val next = BooleanArray(current.length + 1)
            val wholeX = ch.equals('x', ignoreCase = true) &&
                (index == 0 || raw[index - 1] == '.') &&
                (index == raw.lastIndex || raw[index + 1] == '.')
            when {
                ch == '*' -> for (i in next.indices) {
                    next[i] = reachable[i] || (i > 0 && next[i - 1])
                }
                ch.equals('x', ignoreCase = true) -> for (i in 1..current.length) {
                    next[i] = current[i - 1] in '0'..'9' &&
                        (reachable[i - 1] || (wholeX && next[i - 1]))
                }
                else -> for (i in 1..current.length) {
                    next[i] = reachable[i - 1] && current[i - 1] == ch
                }
            }
            reachable = next
        }
        if (reachable[current.length]) return true
        // The existing shorthand 1.26.x also matches additional version components.
        val tail = raw.substringAfterLast('.')
        return tail.equals("x", ignoreCase = true) &&
            current.indices.any { current[it] == '.' && reachable[it] }
    }

    private fun parseVersion(value: String): List<Int>? {
        val core = value.trim().substringBefore('-').substringBefore('+')
        if (core.isEmpty()) return null
        return core.split('.').map { part -> part.trim().toIntOrNull() ?: return null }
    }

    private fun compare(left: List<Int>, right: List<Int>): Int {
        val size = maxOf(left.size, right.size)
        for (index in 0 until size) {
            val a = left.getOrElse(index) { 0 }
            val b = right.getOrElse(index) { 0 }
            if (a != b) return a.compareTo(b)
        }
        return 0
    }
}
