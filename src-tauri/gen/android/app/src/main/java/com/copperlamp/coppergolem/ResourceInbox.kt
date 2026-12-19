package com.copperlamp.coppergolem

import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.provider.OpenableColumns
import org.json.JSONObject
import java.io.File
import java.util.UUID
import java.util.concurrent.Executors

/** 只接受这些资源；其它类型明确报 unsupported_type。
 *
 *  "so" 是安卓预加载模组的裸共享库：它没有 zip 容器，Rust 侧按 ELF 校验后
 *  生成最小清单并装进 mods 目录，因此必须在这里放行。
 */
private val ACCEPTED_EXTENSIONS = setOf("mcpack", "mcaddon", "mcworld", "mctemplate", "mcmod", "levipack", "cglm", "so")

/** 文件名里不允许出现在磁盘上的字符（路径分隔符、控制字符等）。 */
private val UNSAFE_NAME = Regex("[\\\\/:*?\"<>|\\u0000-\\u001F]")

/** 收件箱失败：code 是稳定错误码，detail 只能是无路径的短句。 */
private class InboxFailure(val code: String, val detail: String) : Exception(detail)

/** Scoped URI grants are consumed on a bounded worker and never handed to Rust as paths. */
object ResourceInbox {
    const val REQUEST = 4317
    private val executor = Executors.newSingleThreadExecutor()

    fun pick(activity: Activity) {
        activity.startActivityForResult(Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = "*/*"
            putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        }, REQUEST)
    }

    /** 用户在系统选择器里取消：写取消标记，由内核转成 cancelled 扫描结果。 */
    fun cancel(activity: Activity) {
        val inbox = File(activity.applicationContext.cacheDir, "global-import").apply { mkdirs() }
        runCatching { File(inbox, "${UUID.randomUUID()}.cancelled").writeText("") }
    }

    fun receive(activity: Activity, intent: Intent?) {
        if (intent == null) return
        val uris = linkedSetOf<Uri>()
        if (intent.action == Intent.ACTION_VIEW || intent.action == null) intent.data?.let(uris::add)
        if (intent.action == Intent.ACTION_SEND) {
            @Suppress("DEPRECATION")
            (intent.getParcelableExtra<Uri>(Intent.EXTRA_STREAM))?.let(uris::add)
        }
        if (intent.action == Intent.ACTION_SEND_MULTIPLE) {
            @Suppress("DEPRECATION")
            intent.getParcelableArrayListExtra<Uri>(Intent.EXTRA_STREAM)?.let(uris::addAll)
        }
        intent.clipData?.let { clip -> for (i in 0 until minOf(clip.itemCount, 32)) clip.getItemAt(i).uri?.let(uris::add) }
        uris.removeAll { it.scheme.equals("coppergolem", ignoreCase = true) }
        if (uris.isEmpty()) return
        val app = activity.applicationContext
        // Copy while the Activity's temporary read grant is live; no persisted grant is acquired.
        executor.execute {
            // 目录与 Rust 侧 `app.path().app_cache_dir()`（即 getCacheDir()）保持一致。
            val inbox = File(app.cacheDir, "global-import").apply { mkdirs() }
            val deadline = System.currentTimeMillis() - 1_800_000L
            // 过期清理同时覆盖 .partial / .error / .cancelled，避免失败标记堆积。
            inbox.listFiles()?.filter { it.lastModified() < deadline }?.forEach { it.delete() }
            for (uri in uris.take(32)) {
                var partial: File? = null
                var filename: String? = null
                try {
                    if (uri.scheme != "content" && uri.scheme != "file") {
                        throw InboxFailure("unsupported_type", "只支持从系统文件选择器或文件管理器打开文件")
                    }
                    val queried = app.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { cursor ->
                        if (cursor.moveToFirst()) cursor.getString(0) else null
                    }
                    val displayName = queried ?: uri.lastPathSegment
                    filename = displayName
                    if (displayName.isNullOrBlank()) throw InboxFailure("missing_filename", "无法读取文件名")
                    // 落盘名 = `<uuid>--<原始文件名>`：既避免同名覆盖，又让 Rust 能还原用户看到的名字。
                    val safeName = UNSAFE_NAME.replace(displayName, "_").trim()
                    if (safeName.isEmpty()) throw InboxFailure("missing_filename", "无法读取文件名")
                    val extension = safeName.substringAfterLast('.', "").lowercase()
                    if (extension !in ACCEPTED_EXTENSIONS) {
                        throw InboxFailure("unsupported_type", "仅支持 mcpack / mcaddon / mcworld / mctemplate / mcmod / levipack / cglm / so")
                    }
                    if ((inbox.listFiles()?.size ?: 0) >= 32) {
                        throw InboxFailure("queue_full", "待导入文件过多，请先完成或取消现有导入")
                    }
                    val id = UUID.randomUUID().toString()
                    val target = File(inbox, "$id--$safeName")
                    val staging = File(inbox, "$id.partial")
                    partial = staging
                    app.contentResolver.openInputStream(uri).use { input ->
                        if (input == null) throw InboxFailure("read_failed", "无法读取所选文件")
                        staging.outputStream().use { output ->
                            val buffer = ByteArray(65536)
                            var total = 0L
                            while (true) {
                                val count = input.read(buffer)
                                if (count < 0) break
                                total += count
                                if (total > 512L * 1024 * 1024) throw InboxFailure("size_exceeded", "文件超过 512 MiB")
                                output.write(buffer, 0, count)
                            }
                            output.fd.sync()
                        }
                    }
                    if (!staging.renameTo(target)) throw InboxFailure("publish_failed", "文件复制失败，请重试")
                } catch (failure: InboxFailure) {
                    partial?.delete()
                    writeFailure(inbox, filename, failure)
                } catch (_: Exception) {
                    partial?.delete()
                    // Provider messages can contain private paths: keep a stable code and generic text.
                    writeFailure(inbox, filename, InboxFailure("read_failed", "无法读取所选文件，请重新选择"))
                }
            }
        }
    }

    private fun writeFailure(inbox: File, filename: String?, failure: InboxFailure) {
        val payload = JSONObject().apply {
            put("code", failure.code)
            put("filename", filename ?: "")
            put("detail", failure.detail)
        }
        runCatching { File(inbox, "${UUID.randomUUID()}.error").writeText(payload.toString()) }
    }
}
