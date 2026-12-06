package com.copperlamp.coppergolem

import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.provider.OpenableColumns
import org.json.JSONObject
import java.io.File
import java.util.UUID
import java.util.concurrent.Executors

/**
 * 原生模块一次性文件授权的收件箱。
 *
 * 与 [ResourceInbox] 分目录、分请求码：模块授权只取**一个**文件，且不能被导入
 * 队列当成资源预检。SAF 的 URI 授权随选择器结束而失效，因此这里把文件复制到
 * `<cacheDir>/native-scope`，由内核搬进模块自己的数据目录后再返回真实路径。
 */
object NativeScopeInbox {
    const val REQUEST = 4318
    private const val MAX_BYTES = 64L * 1024 * 1024
    private val executor = Executors.newSingleThreadExecutor()

    /** 文件名里不允许出现在磁盘上的字符（路径分隔符、控制字符等）。 */
    private val UNSAFE_NAME = Regex("[\\\\/:*?\"<>|\\u0000-\\u001F]")

    private class ScopeFailure(val code: String, val detail: String) : Exception(detail)

    fun pick(activity: Activity) {
        activity.startActivityForResult(Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = "*/*"
            putExtra(Intent.EXTRA_ALLOW_MULTIPLE, false)
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        }, REQUEST)
    }

    /** 用户在系统选择器里取消：写取消标记，内核据此返回 cancelled。 */
    fun cancel(activity: Activity) {
        val inbox = File(activity.applicationContext.cacheDir, "native-scope").apply { mkdirs() }
        runCatching { File(inbox, "${UUID.randomUUID()}.cancelled").writeText("") }
    }

    fun receive(activity: Activity, intent: Intent?) {
        val uri = intent?.data ?: intent?.clipData?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.uri ?: return
        val app = activity.applicationContext
        // 复制必须在 Activity 的临时读授权有效期内完成；不申请持久授权。
        executor.execute {
            val inbox = File(app.cacheDir, "native-scope").apply { mkdirs() }
            val deadline = System.currentTimeMillis() - 1_800_000L
            inbox.listFiles()?.filter { it.lastModified() < deadline }?.forEach { it.delete() }
            var partial: File? = null
            var filename: String? = null
            try {
                if (uri.scheme != "content" && uri.scheme != "file") {
                    throw ScopeFailure("unsupported_type", "只支持从系统文件选择器或文件管理器打开文件")
                }
                val queried = app.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { cursor ->
                    if (cursor.moveToFirst()) cursor.getString(0) else null
                }
                val displayName = queried ?: uri.lastPathSegment
                filename = displayName
                if (displayName.isNullOrBlank()) throw ScopeFailure("missing_filename", "无法读取文件名")
                val safeName = UNSAFE_NAME.replace(displayName, "_").trim()
                if (safeName.isEmpty()) throw ScopeFailure("missing_filename", "无法读取文件名")
                val id = UUID.randomUUID().toString()
                val target = File(inbox, "$id--$safeName")
                val staging = File(inbox, "$id.partial")
                partial = staging
                app.contentResolver.openInputStream(uri).use { input ->
                    if (input == null) throw ScopeFailure("read_failed", "无法读取所选文件")
                    staging.outputStream().use { output ->
                        val buffer = ByteArray(65536)
                        var total = 0L
                        while (true) {
                            val count = input.read(buffer)
                            if (count < 0) break
                            total += count
                            if (total > MAX_BYTES) throw ScopeFailure("size_exceeded", "文件超过 64 MiB")
                            output.write(buffer, 0, count)
                        }
                        output.fd.sync()
                    }
                }
                if (!staging.renameTo(target)) throw ScopeFailure("publish_failed", "文件复制失败，请重试")
            } catch (failure: ScopeFailure) {
                partial?.delete()
                writeFailure(inbox, filename, failure)
            } catch (_: Exception) {
                partial?.delete()
                // Provider 报错可能带私有路径：只保留稳定错误码与通用文案。
                writeFailure(inbox, filename, ScopeFailure("read_failed", "无法读取所选文件，请重新选择"))
            }
        }
    }

    private fun writeFailure(inbox: File, filename: String?, failure: ScopeFailure) {
        val payload = JSONObject().apply {
            put("code", failure.code)
            put("filename", filename ?: "")
            put("detail", failure.detail)
        }
        runCatching { File(inbox, "${UUID.randomUUID()}.error").writeText(payload.toString()) }
    }
}
