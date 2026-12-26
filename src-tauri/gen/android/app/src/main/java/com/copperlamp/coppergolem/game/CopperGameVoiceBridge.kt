package com.copperlamp.coppergolem.game

import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.os.Binder
import android.os.Bundle
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.Message
import android.os.Messenger
import android.os.Process
import androidx.annotation.Keep
import com.copperlamp.coppergolem.voice.CopperVoiceService
import com.copperlamp.coppergolem.voice.GameVoiceProtocol as Protocol
import java.util.concurrent.atomic.AtomicBoolean

/** JNI-callable controls for trusted code in the current game process, not a per-mod permission. */
@Keep
object CopperGameVoiceBridge {
    const val UNAVAILABLE = 0
    const val NOT_SHARED = 1
    const val ACTIVE = 2
    const val MUTED = 3
    const val CONNECTING = 4
    const val STOPPING = 5
    const val FAILED = 6

    @Volatile private var current: Session? = null

    // Lifecycle methods are called exclusively on the game Activity's UI thread.
    internal fun attach(activity: CopperGameActivity) {
        if (current != null) return
        current = Session(activity).also { it.bind() }
    }

    internal fun detach(activity: CopperGameActivity) {
        val session = current?.takeIf { it.activity === activity } ?: return
        current = null
        session.close()
    }

    /** Last sanitized snapshot. Call requestStatus() to refresh asynchronously. */
    @JvmStatic fun status(): Int = current?.status ?: UNAVAILABLE

    @JvmStatic fun requestStatus(): Boolean = current?.enqueue(Protocol.STATUS) ?: false

    /** These methods report locally queued, not permission granted or command completed. */
    @JvmStatic fun requestMute(): Boolean = current?.enqueue(Protocol.MUTE) ?: false
    @JvmStatic fun requestStop(): Boolean = current?.enqueue(Protocol.STOP) ?: false

    private class Session(val activity: CopperGameActivity) : ServiceConnection {
        private val app = activity.applicationContext
        private val lease = Binder()
        private val main = Handler(Looper.getMainLooper())
        private val replies = Messenger(Handler(Looper.getMainLooper(), ::handleReply))
        private fun requestGates() = mapOf(
            Protocol.STATUS to AtomicBoolean(),
            Protocol.MUTE to AtomicBoolean(),
            Protocol.STOP to AtomicBoolean(),
        )
        @Volatile private var gates = requestGates()
        private data class Pending(val operation: Int, val timeout: Runnable)
        private val pending = mutableMapOf<Int, Pending>()
        private var remote: Messenger? = null
        private var bound = false
        private var closed = false
        private var nextId = 0
        @Volatile private var attached = false
        @Volatile var status = UNAVAILABLE
            private set

        fun bind() {
            try {
                bound = app.bindService(
                    Intent(app, CopperVoiceService::class.java).setAction(Protocol.ACTION_BIND),
                    this,
                    Context.BIND_AUTO_CREATE,
                )
            } catch (_: RuntimeException) {
                // Voice failure must not interrupt the game runtime.
            }
        }

        override fun onServiceConnected(name: ComponentName, service: IBinder) {
            if (closed) return
            resetConnection()
            remote = Messenger(service)
            send(Protocol.ATTACH)
        }

        override fun onServiceDisconnected(name: ComponentName) = resetConnection()
        override fun onBindingDied(name: ComponentName) = close()
        override fun onNullBinding(name: ComponentName) = close()

        fun enqueue(operation: Int): Boolean {
            val currentGates = gates
            val gate = currentGates.getValue(operation)
            if (!attached || !gate.compareAndSet(false, true)) return false
            if (!main.post {
                    if (currentGates !== gates || !attached || !send(operation)) gate.set(false)
                }) {
                gate.set(false)
                return false
            }
            return true
        }

        private fun send(operation: Int): Boolean {
            val service = remote ?: return false
            val id = ++nextId
            val message = Message.obtain(null, operation).apply {
                arg1 = id
                replyTo = replies
                data = Bundle().apply { putBinder(Protocol.KEY_LEASE, lease) }
            }
            try {
                service.send(message)
            } catch (_: Exception) {
                resetConnection()
                return false
            }
            if (operation != Protocol.DETACH) {
                val timeout = Runnable {
                    pending.remove(id)
                    if (operation == Protocol.ATTACH) {
                        close()
                    } else {
                        status = UNAVAILABLE
                        gates[operation]?.set(false)
                    }
                }
                pending[id] = Pending(operation, timeout)
                main.postDelayed(timeout, 3_000L)
            }
            return true
        }

        private fun handleReply(message: Message): Boolean {
            if (closed || message.what != Protocol.RESULT || message.sendingUid != Process.myUid()) return true
            val (operation, timeout) = pending.remove(message.arg1) ?: return true
            main.removeCallbacks(timeout)
            if (operation == Protocol.ATTACH && message.arg2 != 1) {
                close()
                return true
            }
            status = decodeStatus(message.data)
            if (operation == Protocol.ATTACH) attached = true
            gates[operation]?.set(false)
            return true
        }

        private fun decodeStatus(result: Bundle): Int = when (result.getString(Protocol.KEY_STATE)) {
            "live" -> if (result.getBoolean(Protocol.KEY_MUTED, true)) MUTED else ACTIVE
            "starting", "connecting" -> CONNECTING
            "stopping" -> STOPPING
            "failed" -> FAILED
            "idle" -> NOT_SHARED
            else -> UNAVAILABLE
        }

        private fun resetConnection() {
            attached = false
            status = UNAVAILABLE
            remote = null
            pending.values.forEach { main.removeCallbacks(it.timeout) }
            pending.clear()
            gates = requestGates()
        }

        fun close() {
            if (closed) return
            closed = true
            send(Protocol.DETACH)
            resetConnection()
            if (bound) {
                bound = false
                try {
                    app.unbindService(this)
                } catch (_: IllegalArgumentException) {
                    // Android may already have removed a dead or rejected binding.
                }
            }
        }
    }
}
