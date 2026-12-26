package com.copperlamp.coppergolem.nativebackend

import android.app.Service
import android.content.Intent
import android.os.Binder
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.Parcel
import android.os.ParcelFileDescriptor
import android.os.Process
import android.os.RemoteException
import android.system.Os
import android.system.OsConstants
import androidx.annotation.Keep
import java.io.File
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.concurrent.thread

@Keep
internal object CopperNativeBackendWorker {
    @Keep
    @JvmStatic
    external fun nativeRun(fd: Int, image: String, moduleId: String, session: String, dataDir: String): Boolean
}

/** The main and Binder threads never run extension code or wait for it to return. */
abstract class CopperNativeBackendService(private val slot: Int) : Service() {
    private companion object {
        val claimedProcess = AtomicBoolean(false)
    }
    private val started = AtomicBoolean(false)

    override fun onBind(intent: Intent): IBinder? {
        check(CopperNativeBackendProcesses.isSlot(this, slot)) { "Incorrect native worker process" }
        // A Service instance/process is not shared across extension generations.
        if (!claimedProcess.compareAndSet(false, true)) {
            retire()
            return null
        }
        val session = intent.getStringExtra(CopperNativeBackendIpc.EXTRA_SESSION)
        if (session == null || !CopperNativeBackendIpc.validSession(session) || intent.data?.schemeSpecificPart != session) {
            retire()
            return null
        }
        Handler(Looper.getMainLooper()).postDelayed({
            // The launcher can vanish before it passes its liveness Binder.
            if (started.compareAndSet(false, true)) retire()
        }, 8_000)
        return WorkerBinder(session)
    }

    override fun onUnbind(intent: Intent): Boolean {
        retire()
        return false
    }

    override fun onDestroy() {
        super.onDestroy()
        retire()
    }

    private fun retire() {
        // No launcher PID or token is ever accepted as a kill target.
        check(CopperNativeBackendProcesses.isSlot(this, slot)) { "May only retire the native worker" }
        Process.killProcess(Process.myPid())
    }

    private inner class WorkerBinder(private val session: String) : Binder() {
        init { attachInterface(null, CopperNativeBackendIpc.DESCRIPTOR) }

        override fun onTransact(code: Int, data: Parcel, reply: Parcel?, flags: Int): Boolean {
            if (code != CopperNativeBackendIpc.ATTACH && code != CopperNativeBackendIpc.STOP) {
                return super.onTransact(code, data, reply, flags)
            }
            data.enforceInterface(CopperNativeBackendIpc.DESCRIPTOR)
            if (getCallingUid() != Process.myUid()) throw SecurityException("Invalid native worker caller")
            if (data.readString() != session) throw SecurityException("Invalid native worker generation")
            if (code == CopperNativeBackendIpc.STOP) {
                require(data.dataAvail() == 0) { "Unexpected native worker stop data" }
                retire()
                return true
            }
            val response = requireNotNull(reply)
            check(started.compareAndSet(false, true)) { "Native worker already attached" }
            var descriptor: ParcelFileDescriptor? = null
            try {
                val launcherBinder = requireNotNull(data.readStrongBinder())
                val image = requireNotNull(data.readString())
                val module = requireNotNull(data.readString())
                val directory = requireNotNull(data.readString())
                descriptor = ParcelFileDescriptor.CREATOR.createFromParcel(data)
                require(data.dataAvail() == 0) { "Unexpected native worker attach data" }
                val parentDeath = IBinder.DeathRecipient { retire() }
                // Register before starting any extension code; a dead launcher cannot attach.
                launcherBinder.linkToDeath(parentDeath, 0)
                val socket = requireNotNull(descriptor)
                thread(name = "copper-native-backend") {
                    try {
                        require(module.isNotEmpty() && module.length <= 256 && module.none { it.isISOControl() })
                        val durable = File(directory)
                        require(durable.isAbsolute && durable.canonicalFile == durable && durable.isDirectory)
                        verifyImage(image)
                        System.loadLibrary("copper_core_lib")
                        // From entry into nativeRun, Rust owns this descriptor on every return path.
                        CopperNativeBackendWorker.nativeRun(socket.detachFd(), image, module, session, directory)
                    } catch (_: Exception) {
                        // Do not let uncaught Java exceptions become whole-app crash handling.
                    } catch (_: LinkageError) {
                        // This worker process is about to exit, including any detached descriptor.
                    } finally {
                        runCatching { socket.close() }
                        // Retain the launcher Binder and registration until the worker exits.
                        runCatching { launcherBinder.unlinkToDeath(parentDeath, 0) }
                        retire()
                    }
                }
                descriptor = null
                response.writeNoException()
                return true
            } catch (error: Exception) {
                runCatching { descriptor?.close() }
                // No ambiguous startup: a failed attach must make this Binder die.
                retire()
                throw RemoteException("Native worker attach failed: ${error.javaClass.simpleName}")
            }
        }

        private fun verifyImage(image: String) {
            val internal = filesDir.canonicalFile
            val root = File(internal, CopperNativeBackendIpc.IMAGE_DIR)
            require(root.canonicalFile == root && root.isDirectory) { "Invalid native worker image root" }
            val expected = File(root, "$session.wasm")
            val supplied = File(image)
            val published = File(CopperNativeBackendIpc.imageRoot(this@CopperNativeBackendService), "$session.wasm")
            require((supplied == published || supplied == expected) && supplied.canonicalFile == expected &&
                expected.canonicalFile == expected) {
                "Unexpected native worker image path"
            }
            val stat = Os.lstat(expected.path)
            require(OsConstants.S_ISREG(stat.st_mode) && stat.st_uid == Process.myUid() && (stat.st_mode and 0b010_010_010) == 0) {
                "Native worker image must be app-owned and read-only"
            }
        }
    }
}

class CopperNativeBackendSlot0 : CopperNativeBackendService(0)
class CopperNativeBackendSlot1 : CopperNativeBackendService(1)
class CopperNativeBackendSlot2 : CopperNativeBackendService(2)
class CopperNativeBackendSlot3 : CopperNativeBackendService(3)
