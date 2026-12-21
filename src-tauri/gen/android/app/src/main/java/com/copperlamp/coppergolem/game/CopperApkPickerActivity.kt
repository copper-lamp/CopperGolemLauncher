package com.copperlamp.coppergolem.game

import android.app.Activity
import com.copperlamp.coppergolem.AndroidStorageRoot
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.drawable.BitmapDrawable
import android.graphics.drawable.Drawable
import android.util.Base64
import android.net.Uri
import android.os.Bundle
import android.provider.OpenableColumns
import android.util.Log
import org.json.JSONObject
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.util.zip.ZipFile
import java.util.concurrent.Executors

/**
 * SAF 导入暂存：把系统文件选择器返回的 `content://` 流写入导入事务目录。
 *
 * 为什么不直接用 `tauri-plugin-dialog`：
 * 该插件在 Android 上只回传 `content://` URI，既不落盘、也无法让 Rust
 * 侧读取——内核拿到的字符串不是文件系统路径。这里由宿主自己完成
 * 「选择 → 流式写入事务目录 → 写回结果文件」三步，Rust 侧只按
 * `android_apk_pick_result` 取结果文件中的绝对路径。
 *
 * 结果文件即文件信箱（与退出记录同构）：
 * `<dataDir>/copper-android-bridge/apk-pick/<requestId>/apk_pick_result.json` = `{ requestId, path, displayName, error }`。
 * 键名与 Rust 侧 `platform::android::ApkPickResult` 的 camelCase 序列化一一对应，
 * 改键名必须两侧同步。
 *
 * 事务目录由内核登记，在导入完成后整体落位或回滚。
 */
class CopperApkPickerActivity : Activity() {
    private var requestId: String = ""
    private var resolved = false

    /** 写入门闩：`compareAndSet(false, true)` 返回 true 表示已有一次在途，丢弃重复投递。 */
    private val writing = java.util.concurrent.atomic.AtomicBoolean(false)

    /** 单线程执行器：写入串行，且不占主线程。 */
    private val executor = Executors.newSingleThreadExecutor { runnable ->
        Thread(runnable, "copper-apk-import").apply { isDaemon = true }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        requestId = intent.getStringExtra(EXTRA_REQUEST_ID).orEmpty()
        if (!UUID_REGEX.matches(requestId)) {
            publishError("缺少请求 ID")
            return
        }
        val picker = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            // SAF providers can label APKs as ZIP, generic binary, or a vendor MIME.
            // Validate the selected archive ourselves instead of filtering on metadata.
            type = "*/*"
        }
        try {
            startActivityForResult(picker, REQUEST_PICK)
        } catch (error: Throwable) {
            publishError("无法打开系统文件选择器: ${error.message ?: error.javaClass.simpleName}")
        }
    }

    @Deprecated("Deprecated in Java")
    @Suppress("DEPRECATION")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode != REQUEST_PICK) return
        if (resultCode != RESULT_OK) {
            publishError(CANCELLED)
            return
        }
        val uri = data?.data
        if (uri == null) {
            publishError("未选择文件")
            return
        }
        writeOffMainThread(uri)
    }

    /**
     * 把所选文件写入独立事务目录，完成后再收尾本界面。
     *
     * 写入必须离开主线程：大包在主线程处理会触发 ANR 并留下不完整文件。
     * 单线程执行器保证同一时刻只处理一个选择请求。
     */
    private fun writeOffMainThread(uri: Uri) {
        if (!writing.compareAndSet(false, true)) return
        executor.execute {
            val outcome = runCatching {
                val displayName = queryDisplayName(uri)
                val target = writeToTransaction(uri, displayName)
                if (backupExtension(displayName) != null) {
                    return@runCatching ImportSummary(target.absolutePath, displayName, null, null)
                }
                // 解包与读图标是纯计算（.apks 还要先解出 base.apk），必须留在后台线程：
                // 放到 UI 线程会让大包在「复制完成」之后再卡住界面好几秒。
                val base = baseApkFor(target)
                importSummary(target.absolutePath, displayName, base)
            }
            runOnUiThread {
                outcome
                    .onSuccess { summary ->
                        deleteProgress()
                        publishResult(summary)
                    }
                    .onFailure { error ->
                        deleteProgress()
                        if (error is CancelledException) {
                            Log.i(TAG, "用户取消了导入: ${error.message}")
                            publishError(CANCELLED)
                        } else {
                            Log.e(TAG, "写入所选文件失败: ${error.message}", error)
                            publishError("写入所选文件失败: ${error.message ?: error.javaClass.simpleName}")
                        }
                    }
            }
        }
    }

    override fun onDestroy() {
        // `shutdown()` 让当前事务写入自然收尾，避免留下不完整文件。
        executor.shutdown()
        super.onDestroy()
    }

    private fun mailboxFile(name: String): File =
        File(File(File(AndroidStorageRoot.bridgeDir(this), "apk-pick"), requestId), name)

    /** 从固定内部信箱读取内核登记；载荷仍暂存在实例所在卷。 */
    private fun transactionRoot(): File? {
        val record = runCatching { JSONObject(mailboxFile("request.json").readText()) }.getOrNull() ?: return null
        if (record.optString("requestId") != requestId) return null
        val path = File(record.optString("transactionPath"))
        if (!path.isAbsolute) return null
        val transaction = path.canonicalFile
        val importRoot = transaction.parentFile ?: return null
        val versionsRoot = importRoot.parentFile ?: return null
        if (transaction.name != requestId || importRoot.name != ".import") return null
        val app = applicationContext
        val appRoots = listOf(app.filesDir) + app.getExternalFilesDirs(null).filterNotNull()
        if (appRoots.none { versionsRoot.toPath().startsWith(it.canonicalFile.toPath()) }) return null
        return transaction
    }

    private fun queryDisplayName(uri: Uri): String = try {
        contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { cursor ->
            if (cursor.moveToFirst()) {
                val index = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                if (index >= 0) cursor.getString(index) else null
            } else {
                null
            }
        } ?: uri.lastPathSegment
    } catch (_: Throwable) {
        uri.lastPathSegment
    } ?: "import.apk"

    /**
     * 流式写入本次唯一事务目录，只允许从后台线程调用。
     *
     * 每块（1MB）检查一次取消标记，并按固定间隔把进度写进快照文件：
     * 前端轮询 `android_apk_pick_progress` 就能在不改动 SAF 流程的前提下看到复制进度。
     */
    private fun backupExtension(displayName: String): String? {
        if (!intent.getBooleanExtra(EXTRA_ALLOW_BACKUPS, false)) return null
        return when {
            displayName.endsWith(".mcpe", ignoreCase = true) -> "mcpe"
            displayName.endsWith(".levibackup.zip", ignoreCase = true) -> "levibackup.zip"
            else -> null
        }
    }

    private fun writeToTransaction(uri: Uri, displayName: String): File {
        val transaction = transactionRoot() ?: throw IOException("导入事务目标无效")
        if (!transaction.isDirectory) throw IOException("导入事务目录不存在: $transaction")
        if (transaction.list()?.isNotEmpty() == true) throw IOException("导入事务目录非空")
        val staging = File(transaction, "source.partial")
        val total = queryDisplaySize(uri)
        val progress = progressFile()

        val input = contentResolver.openInputStream(uri)
            ?: throw IOException("无法读取所选文件（可能缺少授权）")
        try {
            input.use { source ->
                FileOutputStream(staging).use { output ->
                    val buffer = ByteArray(1024 * 1024)
                    var written = 0L
                    var lastReport = 0L
                    writeProgress(progress, written, total)
                    while (true) {
                        // 每块都检查：1MB 一块，取消最迟在「读完这一块」后生效。
                        if (isCancelled()) throw CancelledException(CANCELLED)
                        val read = source.read(buffer)
                        if (read <= 0) break
                        output.write(buffer, 0, read)
                        written += read
                        val now = System.currentTimeMillis()
                        if (now - lastReport >= PROGRESS_INTERVAL_MS) {
                            writeProgress(progress, written, total)
                            lastReport = now
                        }
                    }
                    output.fd.sync()
                    if (written <= 0L) throw IOException("所选文件为空")
                    writeProgress(progress, written, if (total > 0L) total else written)
                }
            }
            if (isCancelled()) throw CancelledException(CANCELLED)
            val extension = backupExtension(displayName) ?: CopperApkArchive.extension(staging)
            val target = File(transaction, "source.$extension")
            if (!staging.renameTo(target)) throw IOException("无法完成导入暂存")
            return target
        } catch (error: Throwable) {
            transaction.deleteRecursively()
            throw error
        }
    }

    /** 后台线程算好的导入摘要；主线程拿到后只负责投递结果文件。 */
    private data class ImportSummary(
        val path: String,
        val displayName: String,
        val versionName: String?,
        val iconPng: String?,
    )

    /**
     * 取出用于读取包信息的真实 APK：`.apks` 需要先把 `base.apk` 解到缓存。
     *
     * 每次导入只解一次，图标与版本号共用同一份，避免重复解大包。
     */
    private fun baseApkFor(archive: File): File {
        if (archive.extension == "apk") return archive
        val temp = File(cacheDir, "apk-base-$requestId.apk")
        ZipFile(archive).use { zip ->
            val entry = CopperApkArchive.baseEntry(zip) ?: throw IOException("APKS 缺少 base.apk")
            zip.getInputStream(entry).use { input -> temp.outputStream().use(input::copyTo) }
        }
        return temp
    }

    private fun importSummary(path: String, displayName: String, base: File): ImportSummary {
        val versionName = runCatching {
            @Suppress("DEPRECATION")
            packageManager.getPackageArchiveInfo(base.absolutePath, 0)?.versionName
        }.onFailure { Log.w(TAG, "读取 APK 版本失败: ${it.message}") }.getOrNull()
        val icon = runCatching { extractIcon(base) }
            .onFailure { Log.w(TAG, "读取 APK 图标失败: ${it.message}") }
            .getOrNull()
        return ImportSummary(path, displayName, versionName, icon)
    }

    private fun extractIcon(archive: File): String? {
        @Suppress("DEPRECATION")
        val packageInfo = packageManager.getPackageArchiveInfo(archive.absolutePath, PackageManager.GET_ACTIVITIES)
            ?: return null
        val appInfo = packageInfo.applicationInfo ?: return null
        appInfo.sourceDir = archive.absolutePath
        appInfo.publicSourceDir = archive.absolutePath
        val drawable = appInfo.loadIcon(packageManager)
        val size = 256
        val bitmap = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888)
        val canvas = Canvas(bitmap)
        drawable.setBounds(0, 0, size, size)
        drawable.draw(canvas)
        val output = java.io.ByteArrayOutputStream()
        bitmap.compress(Bitmap.CompressFormat.PNG, 100, output)
        bitmap.recycle()
        return "data:image/png;base64," + Base64.encodeToString(output.toByteArray(), Base64.NO_WRAP)
    }

    private fun publishResult(summary: ImportSummary) {
        publish(
            JSONObject()
                .put("requestId", requestId)
                .put("path", summary.path)
                .put("displayName", summary.displayName)
                .put("versionName", summary.versionName ?: JSONObject.NULL)
                .put("iconPng", summary.iconPng ?: JSONObject.NULL)
                .put("error", "")
        )
    }

    /** 所选文件的总字节数；提供方不报大小（部分云盘）时返回 0，前端据此画不确定进度。 */
    private fun queryDisplaySize(uri: Uri): Long = try {
        contentResolver.query(uri, arrayOf(OpenableColumns.SIZE), null, null, null)?.use { cursor ->
            if (cursor.moveToFirst()) {
                val index = cursor.getColumnIndex(OpenableColumns.SIZE)
                if (index >= 0 && !cursor.isNull(index)) cursor.getLong(index) else 0L
            } else {
                0L
            }
        } ?: 0L
    } catch (_: Throwable) {
        0L
    }

    private fun progressFile(): File = mailboxFile(PROGRESS_FILE)

    /**
     * 写进度快照。临时文件 + rename：内核可能正好在读，不能让它看到半截 JSON。
     */
    private fun writeProgress(target: File, done: Long, total: Long) {
        runCatching {
            val payload = JSONObject()
                .put("requestId", requestId)
                .put("phase", "copying")
                .put("bytesDone", done)
                .put("bytesTotal", total)
            val temp = File(target.absolutePath + ".tmp")
            temp.writeText(payload.toString())
            if (!temp.renameTo(target)) {
                target.writeText(temp.readText())
                temp.delete()
            }
        }.onFailure { Log.w(TAG, "写导入进度失败: ${it.message}") }
    }

    private fun deleteProgress() {
        progressFile().delete()
        File(progressFile().absolutePath + ".tmp").delete()
    }

    private fun deleteBaseCache() {
        File(cacheDir, "apk-base-$requestId.apk").delete()
    }

    /** 内核写的取消标记是否指向本次请求。 */
    private fun isCancelled(): Boolean {
        val file = mailboxFile(CANCEL_FILE)
        if (!file.isFile) return false
        val record = runCatching { JSONObject(file.readText()) }.getOrNull() ?: return false
        return record.optString("requestId") == requestId
    }

    /** 用户取消：与真失败分开，前端据此只淡出卡片、不弹错误。 */
    private class CancelledException(message: String) : IOException(message)

    private fun publishError(message: String) {
        publish(
            JSONObject()
                .put("requestId", requestId)
                .put("path", "")
                .put("displayName", "")
                .put("error", message)
        )
    }

    private fun publish(payload: JSONObject) {
        if (resolved) return
        resolved = true
        runCatching {
            val file = mailboxFile(RESULT_FILE)
            // Never recreate a mailbox the kernel already discarded.
            if (!UUID_REGEX.matches(requestId) || file.parentFile?.isDirectory != true) return@runCatching
            val temp = File(file.absolutePath + ".tmp")
            temp.writeText(payload.toString())
            if (!temp.renameTo(file)) {
                file.writeText(temp.readText())
                temp.delete()
            }
        }.onFailure { Log.e(TAG, "写回选择结果失败: ${it.message}") }
        deleteProgress()
        deleteBaseCache()
        finish()
        overridePendingTransition(0, 0)
    }

    companion object {
        private const val TAG = "CopperApkPicker"
        private const val REQUEST_PICK = 0x4150

        /** 进度快照的最小写盘间隔：4 次/秒足够看出「在动」，又不会拖慢复制。 */
        private const val PROGRESS_INTERVAL_MS = 250L
        private val UUID_REGEX = Regex("[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}")
        const val EXTRA_ALLOW_BACKUPS = "com.copperlamp.coppergolem.extra.ALLOW_BACKUPS"
        const val EXTRA_REQUEST_ID = "com.copperlamp.coppergolem.extra.PICK_REQUEST_ID"
        const val RESULT_FILE = "apk_pick_result.json"

        /** 与 Rust `platform::android::APK_PICK_PROGRESS_FILE` 对应。 */
        const val PROGRESS_FILE = "apk_pick_progress.json"

        /** 与 Rust `platform::android::APK_PICK_CANCEL_FILE` 对应。 */
        const val CANCEL_FILE = "apk_pick_cancel.json"
        const val CANCELLED = "用户取消了选择"
    }
}
