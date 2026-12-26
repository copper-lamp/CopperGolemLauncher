package com.copperlamp.coppergolem.nativebackend

import android.app.Application
import android.content.Context
import android.os.Build
import java.io.File
import java.util.UUID

internal object CopperNativeBackendProcesses {
    val slots = listOf(
        CopperNativeBackendSlot0::class.java, CopperNativeBackendSlot1::class.java,
        CopperNativeBackendSlot2::class.java, CopperNativeBackendSlot3::class.java,
    )

    private fun currentName(): String? = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
        Application.getProcessName()
    } else {
        runCatching { File("/proc/self/cmdline").readText().substringBefore('\u0000') }.getOrNull()
    }

    fun isWorker(context: Context): Boolean {
        val process = currentName()
        return slots.indices.any { process == "${context.packageName}:native_backend_$it" }
    }

    fun isSlot(context: Context, slot: Int): Boolean =
        slot in slots.indices && currentName() == "${context.packageName}:native_backend_$slot"
}

/** Binder carries only startup/stop and descriptors. All protocol frames use the socket. */
internal object CopperNativeBackendIpc {
    const val DESCRIPTOR = "com.copperlamp.coppergolem.nativebackend.Worker"
    const val ATTACH = android.os.IBinder.FIRST_CALL_TRANSACTION
    const val STOP = ATTACH + 1
    const val EXTRA_SESSION = "com.copperlamp.coppergolem.nativebackend.SESSION"
    const val IMAGE_DIR = "native-backend-images"

    fun validSession(session: String): Boolean = session.length == 36 &&
        runCatching { UUID.fromString(session).let { it.toString() == session && it.version() == 4 && it.variant() == 2 } }
            .getOrDefault(false)

    fun imageRoot(context: Context): File = File(context.filesDir, IMAGE_DIR)
}
