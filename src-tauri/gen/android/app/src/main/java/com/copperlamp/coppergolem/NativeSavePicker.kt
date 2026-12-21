package com.copperlamp.coppergolem

import android.app.Activity
import android.content.ContentResolver
import android.content.Intent
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.provider.DocumentsContract
import java.io.File
import java.lang.ref.WeakReference
import java.util.concurrent.Executors

/** Non-exported JNI entry points; the provider URI never leaves this process. */
object NativeSavePicker {
    const val REQUEST = 4319
    private val main = Handler(Looper.getMainLooper())
    private val io = Executors.newSingleThreadExecutor()
    private var host = WeakReference<MainActivity>(null)
    private data class Job(val id: String, val resolver: ContentResolver, var uri: Uri? = null, var writing: Boolean = false, var abandoned: Boolean = false)
    private var active: Job? = null

    init { nativeRegister(NativeSavePicker::class.java) }

    fun attach(activity: MainActivity) { host = WeakReference(activity) }

    fun detach(activity: MainActivity) {
        if (host.get() !== activity) return
        host.clear()
        if (!activity.isChangingConfigurations) {
            active?.takeIf { it.uri == null }?.let { job ->
                active = null
                nativeResult(job.id, "failed")
            }
        }
    }

    @JvmStatic
    @Suppress("DEPRECATION")
    fun pick(id: String, filename: String, mime: String) {
        main.post {
            val activity = host.get()
            if (activity == null || activity.isFinishing || active != null) {
                nativeResult(id, "failed")
                return@post
            }
            active = Job(id, activity.applicationContext.contentResolver)
            try {
                activity.startActivityForResult(Intent(Intent.ACTION_CREATE_DOCUMENT).apply {
                    addCategory(Intent.CATEGORY_OPENABLE)
                    type = mime
                    putExtra(Intent.EXTRA_TITLE, filename)
                    addFlags(Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
                }, REQUEST)
            } catch (_: Exception) {
                active = null
                nativeResult(id, "failed")
            }
        }
    }

    fun receive(resultCode: Int, data: Intent?) {
        val job = active ?: return
        val uri = data?.data?.takeIf { it.scheme == ContentResolver.SCHEME_CONTENT }
        if (job.abandoned) {
            active = null
            if (resultCode == Activity.RESULT_OK && uri != null) io.execute { remove(job, uri) }
        } else if (resultCode == Activity.RESULT_OK && uri != null) {
            job.uri = uri
            nativeResult(job.id, "picked")
        } else {
            active = null
            nativeResult(job.id, if (resultCode == Activity.RESULT_CANCELED) "cancelled" else "failed")
        }
    }

    @JvmStatic
    fun publish(id: String, filename: String) {
        main.post {
            val job = active
            val uri = job?.uri
            if (job == null || job.id != id || uri == null || job.writing) {
                nativeResult(id, "failed")
                return@post
            }
            job.writing = true
            io.execute {
                val written = runCatching {
                    File(filename).inputStream().use { input ->
                        checkNotNull(job.resolver.openOutputStream(uri, "wt")).use { output -> input.copyTo(output) }
                    }
                }.isSuccess
                if (!written) remove(job, uri)
                main.post {
                    active = null
                    nativeResult(id, if (written) "saved" else "failed")
                }
            }
        }
    }

    @JvmStatic
    fun discard(id: String) {
        main.post {
            val job = active?.takeIf { it.id == id && !it.writing } ?: return@post
            // Keep a pending picker until Android delivers its result; never assign a late URI
            // to the next export. Normally a request drops only after receive() or publish().
            val uri = job.uri
            if (uri == null) {
                job.abandoned = true
                return@post
            }
            active = null
            io.execute { remove(job, uri) }
        }
    }

    private fun remove(job: Job, uri: Uri) {
        runCatching { DocumentsContract.deleteDocument(job.resolver, uri) }
    }

    @JvmStatic private external fun nativeRegister(bridge: Class<*>)
    @JvmStatic private external fun nativeResult(id: String, status: String)
}
