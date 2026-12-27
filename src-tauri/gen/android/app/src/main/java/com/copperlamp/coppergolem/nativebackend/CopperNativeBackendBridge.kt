package com.copperlamp.coppergolem.nativebackend

import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.net.Uri
import android.os.Binder
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.Parcel
import android.os.ParcelFileDescriptor
import androidx.annotation.Keep
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.locks.ReentrantLock
import kotlin.concurrent.withLock

/** Launcher-side control bridge. Slots are released only after unbind and definitive retirement. */
@Keep
object CopperNativeBackendBridge {
    private val slots = HashMap<Int, CopperNativeBackendConnection>()
    @Volatile private var application: Context? = null

    internal fun initialize(context: Context) {
        check(!CopperNativeBackendProcesses.isWorker(context))
        application = context.applicationContext
        nativeRegisterBridge(CopperNativeBackendBridge::class.java)
    }

    @Keep
    @JvmStatic
    private external fun nativeRegisterBridge(bridge: Class<*>)

    @Keep
    @JvmStatic
    fun imageRoot(): String = CopperNativeBackendIpc.imageRoot(checkNotNull(application)).absolutePath

    @Keep
    @JvmStatic
    fun open(image: String, moduleId: String, session: String, dataDir: String): CopperNativeBackendConnection {
        require(CopperNativeBackendIpc.validSession(session)) { "Invalid native worker generation" }
        val context = checkNotNull(application) { "Native worker bridge is not initialized" }
        val connection = synchronized(slots) {
            val slot = CopperNativeBackendProcesses.slots.indices.firstOrNull { !slots.containsKey(it) }
                ?: throw IllegalStateException("backend_busy")
            CopperNativeBackendConnection(context, slot, image, moduleId, session, dataDir).also { slots[slot] = it }
        }
        connection.start()
        return connection
    }

    internal fun release(slot: Int, connection: CopperNativeBackendConnection) {
        synchronized(slots) { if (slots[slot] === connection) slots.remove(slot) }
    }
}

@Keep
class CopperNativeBackendConnection internal constructor(
    private val context: Context, private val slot: Int, private val image: String,
    private val moduleId: String, private val session: String, private val dataDir: String,
) {
    private companion object {
        val main = Handler(Looper.getMainLooper())
        // Attach and kill use separate workers: a stopped or blocked attach cannot starve kill.
        val attachExecutor = Executors.newFixedThreadPool(4)
        val stopExecutor = Executors.newFixedThreadPool(4)
    }

    private val launcherBinder = Binder()
    private val lock = ReentrantLock()
    private val changed = lock.newCondition()
    // Each flag is generation-local; reconnect never swaps out the Binder being confirmed.
    private var bound = false                     // main looper only
    private var bindAttempted = false             // main looper only
    private var peer: IBinder? = null
    private var attachIssued = false
    private var stopIssued = false
    private var stopping = false
    private var finishing = false
    private var exited = false
    private var socket: ParcelFileDescriptor? = null
    private var transferred = false
    private val death = IBinder.DeathRecipient { finishAfterExit() }

    private val binding = object : ServiceConnection {
        override fun onServiceConnected(name: ComponentName, service: IBinder) {
            val accepted = lock.withLock {
                if (finishing || exited || peer != null) false else { peer = service; true }
            }
            if (!accepted) return
            try {
                service.linkToDeath(death, 0)
            } catch (_: android.os.RemoteException) {
                finishAfterExit()
                return
            }
            if (lock.withLock { stopping }) stopPeer(service) else attachExecutor.execute { attach(service) }
        }

        override fun onServiceDisconnected(name: ComponentName) { requestStop() }
        override fun onBindingDied(name: ComponentName) { bindingUnavailable() }
        override fun onNullBinding(name: ComponentName) { bindingUnavailable() }

        private fun bindingUnavailable() {
            // The platform says this binding is terminal. Before any Binder was accepted, no
            // extension code could have run; otherwise still require that Binder's death.
            if (lock.withLock { peer == null }) finishBeforeAttach() else requestStop()
        }
    }

    internal fun start() {
        main.post {
            val abandoned = lock.withLock { stopping || finishing || exited }
            if (abandoned) { finishBeforeAttach(); return@post }
            val intent = Intent(context, CopperNativeBackendProcesses.slots[slot])
                // Intent filter equality does not include extras: make each binding distinct.
                .setData(Uri.fromParts("copper-native-backend", session, null))
                .putExtra(CopperNativeBackendIpc.EXTRA_SESSION, session)
            bindAttempted = true
            bound = try { context.bindService(intent, binding, Context.BIND_AUTO_CREATE) }
            catch (_: RuntimeException) { false }
            if (!bound) finishBeforeAttach()
        }
    }

    private fun attach(service: IBinder) {
        var local: ParcelFileDescriptor? = null
        var remote: ParcelFileDescriptor? = null
        try {
            val pair = ParcelFileDescriptor.createSocketPair()
            local = pair[0]
            remote = pair[1]
            val shouldAttach = lock.withLock {
                if (stopping || finishing || exited || peer !== service) false else { attachIssued = true; true }
            }
            if (!shouldAttach) return
            val args = Parcel.obtain()
            val reply = Parcel.obtain()
            try {
                args.writeInterfaceToken(CopperNativeBackendIpc.DESCRIPTOR)
                args.writeString(session)
                args.writeStrongBinder(launcherBinder)
                args.writeString(image)
                args.writeString(moduleId)
                args.writeString(dataDir)
                remote.writeToParcel(args, 0)
                check(service.transact(CopperNativeBackendIpc.ATTACH, args, reply, 0))
                reply.readException()
            } finally {
                reply.recycle()
                args.recycle()
            }
            lock.withLock {
                if (!stopping && !finishing && !exited) {
                    socket = local
                    local = null
                    changed.signalAll()
                }
            }
        } catch (_: Exception) {
            requestStop()
        } finally {
            runCatching { remote?.close() }
            runCatching { local?.close() }
        }
    }

    @Keep
    fun takeSocketFd(timeoutMs: Long): Int {
        check(Looper.myLooper() != Looper.getMainLooper())
        var remaining = TimeUnit.MILLISECONDS.toNanos(timeoutMs.coerceAtLeast(0))
        return try { lock.withLock {
            while (socket == null && !stopping && !exited && !transferred && remaining > 0) {
                remaining = changed.awaitNanos(remaining)
            }
            val descriptor = socket ?: return -1
            socket = null
            transferred = true
            descriptor.use { it.detachFd() }
        } } catch (_: InterruptedException) { Thread.currentThread().interrupt(); -1 }
    }

    @Keep
    fun isAlive(): Boolean = lock.withLock { !stopping && !finishing && !exited && peer?.isBinderAlive == true &&
        (transferred || socket != null) }

    @Keep
    fun requestStop() {
        val actions = lock.withLock {
            if (stopping || finishing || exited) return
            stopping = true
            val descriptor = socket
            socket = null
            changed.signalAll()
            peer to descriptor
        }
        runCatching { actions.second?.close() }
        val worker = actions.first
        if (worker != null) stopPeer(worker) else main.post {
            // If a bind was accepted, wait for its Binder and kill that exact process.
            // Releasing the slot before that callback could bind a new nonce to the old Binder.
            if (!bindAttempted || !bound) finishBeforeAttach()
        }
    }

    private fun stopPeer(worker: IBinder) {
        lock.withLock {
            if (finishing || exited || stopIssued || peer !== worker) return
            stopIssued = true
        }
        stopExecutor.execute {
            val args = Parcel.obtain()
            try {
                args.writeInterfaceToken(CopperNativeBackendIpc.DESCRIPTOR)
                args.writeString(session)
                worker.transact(CopperNativeBackendIpc.STOP, args, null, IBinder.FLAG_ONEWAY)
            } catch (_: android.os.RemoteException) {
                // A failed transact alone does not prove death; only the registered Binder does.
            } finally {
                args.recycle()
            }
            if (!worker.isBinderAlive) finishAfterExit()
        }
    }

    @Keep
    fun awaitExit(timeoutMs: Long): Boolean {
        check(Looper.myLooper() != Looper.getMainLooper())
        var remaining = TimeUnit.MILLISECONDS.toNanos(timeoutMs.coerceAtLeast(0))
        return try { lock.withLock {
            while (!exited && remaining > 0) remaining = changed.awaitNanos(remaining)
            exited
        } } catch (_: InterruptedException) { Thread.currentThread().interrupt(); false }
    }

    private fun finishBeforeAttach() = finish(false)
    private fun finishAfterExit() = finish(true)

    private fun finish(binderDead: Boolean) {
        val result = lock.withLock {
            if (finishing || exited || (!binderDead && (attachIssued || peer != null))) return
            finishing = true
            stopping = true
            val descriptor = socket
            socket = null
            changed.signalAll()
            peer to descriptor
        }
        runCatching { result.second?.close() }
        main.post {
            result.first?.let { runCatching { it.unlinkToDeath(death, 0) } }
            if (bound) {
                // Fail closed if Android did not release the binding; never expose the slot
                // to a new generation while an old binding might still be auto-restarted.
                if (runCatching { context.unbindService(binding) }.isFailure) return@post
                bound = false
            }
            CopperNativeBackendBridge.release(slot, this)
            lock.withLock { exited = true; changed.signalAll() }
        }
    }
}
