package com.copperlamp.coppergolem.voice

import android.Manifest
import android.app.Activity
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.Message
import android.os.Messenger
import android.os.Process
import android.os.RemoteException
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleOwner
import com.copperlamp.coppergolem.R
import com.copperlamp.coppergolem.game.AndroidSystemOwner
import org.json.JSONObject
import java.util.UUID

/** The launcher process owns microphone, network, playback, and a single live session. */
class CopperVoiceService : Service() {
    private var transport: VoiceRelay? = null
    private var transportId: String? = null
    private val gameMessenger by lazy { Messenger(Handler(Looper.getMainLooper(), ::onGameMessage)) }

    private val visibilityCheck = object : Runnable {
        override fun run() {
            val session = active?.takeIf { it.id == transportId } ?: return
            if (!notificationsAvailable(this@CopperVoiceService) ||
                checkSelfPermission(Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED
            ) {
                finish(session, "voice_permission_revoked")
            } else {
                main.postDelayed(this, 1_000)
            }
        }
    }

    override fun onBind(intent: Intent): IBinder? =
        if (intent.action == GameVoiceProtocol.ACTION_BIND) gameMessenger.binder else null

    override fun onUnbind(intent: Intent): Boolean {
        if (intent.action == GameVoiceProtocol.ACTION_BIND) gameLease?.takeIf { it.service === this }?.let(::dropGameLease)
        return false
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val session = active
        val id = intent?.data?.lastPathSegment
        if (intent?.action == ACTION_STOP) {
            if (session != null && session.id == id) finish(session)
            else if (session == null) stopSelfResult(startId)
            return START_NOT_STICKY
        }
        if (intent?.action != ACTION_START || session == null || session.id != id) {
            if (session == null) stopSelfResult(startId)
            return START_NOT_STICKY
        }
        if (transportId == session.id) return START_NOT_STICKY
        if (!session.owner.isActive()) {
            finish(session)
            return START_NOT_STICKY
        }
        val config = session.config ?: return START_NOT_STICKY
        session.config = null
        instance = this
        transportId = session.id
        session.state = "connecting"
        try {
            check(notificationsAvailable(this))
            if (Build.VERSION.SDK_INT >= 29) {
                startForeground(NOTIFICATION_ID, notification(session), ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE)
            } else {
                startForeground(NOTIFICATION_ID, notification(session))
            }
            val relay = VoiceRelay(config, session.muted,
                onLive = {
                    main.post {
                        if (active === session) {
                            session.state = "live"
                            updateNotification(session)
                        }
                    }
                },
                onFailure = { code -> main.post { finish(session, code) } },
            )
            transport = relay
            relay.start()
            main.post(visibilityCheck)
        } catch (_: RuntimeException) {
            finish(session, "voice_service_start_failed")
        }
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        gameLease?.takeIf { it.service === this }?.let(::dropGameLease)
        active?.takeIf { it.id == transportId }?.let { clear(it, "voice_service_stopped") }
        releaseTransport()
        super.onDestroy()
    }

    private fun releaseTransport() {
        main.removeCallbacks(visibilityCheck)
        transport?.close()
        transport = null
        transportId = null
        if (instance === this) instance = null
    }

    private fun finish(session: Session, error: String? = null) {
        if (active !== session) return
        clear(session, error)
        releaseTransport()
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    private fun notification(session: Session): Notification {
        val stop = PendingIntent.getService(this, 0, command(this, ACTION_STOP, session.id),
            PendingIntent.FLAG_IMMUTABLE)
        val detail = when {
            session.state != "live" -> R.string.copper_voice_notification_connecting
            session.muted -> R.string.copper_voice_notification_muted
            else -> R.string.copper_voice_notification_live
        }
        val builder = Notification.Builder(this, CHANNEL)
            .setSmallIcon(R.drawable.ic_copper_voice)
            .setContentTitle(getText(R.string.copper_voice_notification_title))
            .setContentText(getText(detail))
            .setVisibility(Notification.VISIBILITY_PRIVATE)
            .setCategory(Notification.CATEGORY_SERVICE)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .addAction(Notification.Action.Builder(null, getText(R.string.copper_voice_notification_stop), stop).build())
        if (Build.VERSION.SDK_INT >= 31) builder.setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
        return builder.build()
    }

    private fun updateNotification(session: Session) {
        if (session.id != transportId) return
        if (!notificationsAvailable(this)) {
            finish(session, "voice_permission_revoked")
            return
        }
        try {
            getSystemService(NotificationManager::class.java).notify(NOTIFICATION_ID, notification(session))
        } catch (_: RuntimeException) {
            finish(session, "voice_notification_failed")
        }
    }

    private fun onGameMessage(message: Message): Boolean {
        if (message.sendingUid != Process.myUid()) return true
        val reply = message.replyTo ?: return true
        val binder = message.data.getBinder(GameVoiceProtocol.KEY_LEASE) ?: return true
        val existing = gameLease
        var accepted = false
        if (message.what == GameVoiceProtocol.ATTACH) {
            if (existing == null) {
                lateinit var lease: GameLease
                val death = IBinder.DeathRecipient { main.post { dropGameLease(lease) } }
                    lease = GameLease(this, binder, reply.binder, death)
                try {
                    binder.linkToDeath(death, 0)
                    gameLease = lease
                    accepted = true
                } catch (_: RemoteException) { /* A dead process cannot hold a lease. */ }
            } else {
                accepted = existing.service === this && existing.binder == binder && existing.reply == reply.binder
            }
        } else if (existing?.service === this && existing.binder == binder && existing.reply == reply.binder) {
            val shared = active?.takeIf { it.gameBinder == binder }
            when (message.what) {
                GameVoiceProtocol.DETACH -> { dropGameLease(existing); accepted = true }
                GameVoiceProtocol.STATUS -> accepted = true
                GameVoiceProtocol.MUTE -> if (shared != null) { setMuted(shared, true); accepted = true }
                GameVoiceProtocol.STOP -> if (shared != null) { finish(shared); accepted = true }
            }
        }
        val shared = active?.takeIf { accepted && it.gameBinder == binder }
        val result = Message.obtain(null, GameVoiceProtocol.RESULT, message.arg1, if (accepted) 1 else 0).apply {
            data = Bundle().apply {
                putString(GameVoiceProtocol.KEY_STATE, shared?.state ?: "idle")
                putBoolean(GameVoiceProtocol.KEY_MUTED, shared?.muted ?: true)
            }
        }
        try {
            reply.send(result)
        } catch (_: RemoteException) {
            gameLease?.takeIf { it.service === this && it.binder == binder && it.reply == reply.binder }?.let(::dropGameLease)
        }
        return true
    }

    private fun dropGameLease(lease: GameLease) {
        if (gameLease !== lease) return
        gameLease = null
        runCatching { lease.binder.unlinkToDeath(lease.death, 0) }
        active?.takeIf { it.gameBinder == lease.binder }?.let(::finish)
    }

    private data class GameLease(val service: CopperVoiceService, val binder: IBinder, val reply: IBinder, val death: IBinder.DeathRecipient)
    private class Session(val owner: AndroidSystemOwner, var config: VoiceRelay.Config?, val gameBinder: IBinder?) {
        val id: String = UUID.randomUUID().toString()
        var muted = false
        var state = "starting"
    }

    companion object {
        private const val CHANNEL = "copper_live_voice"
        private const val NOTIFICATION_ID = 81521
        private const val ACTION_START = "com.copperlamp.coppergolem.voice.START"
        private const val ACTION_STOP = "com.copperlamp.coppergolem.voice.STOP"
        private const val REQUEST_MICROPHONE = 17861
        private const val REQUEST_NOTIFICATION = 17862
        private val main = Handler(Looper.getMainLooper())
        private var instance: CopperVoiceService? = null
        private var active: Session? = null
        private var closing: Pair<AndroidSystemOwner, VoiceRelay>? = null
        private var gameLease: GameLease? = null
        private val failures = object : LinkedHashMap<AndroidSystemOwner, String>() {
            override fun removeEldestEntry(eldest: MutableMap.MutableEntry<AndroidSystemOwner, String>?): Boolean = size > 32
        }

        /** Only the authenticated host bridge may supply owner; it is not an RPC parameter. */
        internal fun dispatch(context: Activity, owner: AndroidSystemOwner, operation: String, params: JSONObject): JSONObject {
            if (Looper.myLooper() != Looper.getMainLooper()) return error("voice_main_thread_required")
            if (!owner.isActive()) return error("invalid_voice_owner")
            val owned = active?.takeIf { it.owner == owner }
            return when (operation) {
                "status" -> state(owned, failures[owner])
                "start" -> start(context, owner, params)
                "stop" -> {
                    owned?.let { stop(context, it) }
                    failures.remove(owner)
                    state(null)
                }
                "mute" -> {
                    val muted = params.opt("muted") as? Boolean ?: return error("invalid_voice_parameters")
                    if (owned == null) return error("voice_not_active")
                    if (owned.gameBinder != null && owned.muted && !muted && !foreground(context)) {
                        return error("voice_foreground_required")
                    }
                    setMuted(owned, muted)
                    state(active?.takeIf { it === owned }, failures[owner])
                }
                else -> error("unknown_voice_operation")
            }
        }

        internal fun revoke(context: Context, owner: AndroidSystemOwner) {
            check(Looper.myLooper() == Looper.getMainLooper())
            active?.takeIf { it.owner == owner }?.let { stop(context.applicationContext, it) }
            failures.remove(owner)
        }

        internal fun isReclaimed(owner: AndroidSystemOwner): Boolean {
            check(Looper.myLooper() == Looper.getMainLooper())
            pruneClosing()
            return active?.owner != owner && closing?.first != owner
        }

        private fun pruneClosing() {
            if (closing?.second?.isReclaimed() == true) closing = null
        }

        private fun foreground(activity: Activity): Boolean =
            !activity.isFinishing && !activity.isDestroyed &&
                (activity.hasWindowFocus() || (activity as? LifecycleOwner)?.lifecycle?.currentState == Lifecycle.State.RESUMED)

        private fun start(activity: Activity, owner: AndroidSystemOwner, params: JSONObject): JSONObject {
            pruneClosing()
            if (active != null || closing != null) return error("voice_unavailable")
            if (!foreground(activity)) return error("voice_foreground_required")
            val config = VoiceRelay.Config.parse(params) ?: return error("invalid_voice_parameters")
            val share = if (params.has("shareWithGame")) {
                params.opt("shareWithGame") as? Boolean ?: return error("invalid_voice_parameters")
            } else false
            val binder = if (share) gameLease?.binder?.takeIf { it.isBinderAlive }
                ?: return error("game_voice_unavailable") else null
            return try {
                when {
                    activity.checkSelfPermission(Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED -> {
                        activity.requestPermissions(arrayOf(Manifest.permission.RECORD_AUDIO), REQUEST_MICROPHONE)
                        error("microphone_permission_required")
                    }
                    Build.VERSION.SDK_INT >= 33 && activity.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED -> {
                        activity.requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), REQUEST_NOTIFICATION)
                        error("notification_permission_required")
                    }
                    !notificationsAvailable(activity) -> error("voice_notifications_disabled")
                    else -> {
                        val session = Session(owner, config, binder)
                        failures.remove(owner)
                        active = session
                        try {
                            activity.startForegroundService(command(activity, ACTION_START, session.id))
                            val app = activity.applicationContext
                            main.postDelayed({
                                if (active === session && session.state == "starting") {
                                    clear(session, "voice_service_start_timeout")
                                    app.stopService(Intent(app, CopperVoiceService::class.java))
                                }
                            }, 6_000)
                            state(session)
                        } catch (e: RuntimeException) {
                            clear(session, "voice_service_start_failed")
                            error("voice_service_start_failed")
                        }
                    }
                }
            } catch (_: RuntimeException) {
                error("voice_service_start_failed")
            }
        }

        private fun command(context: Context, action: String, id: String) =
            Intent(context, CopperVoiceService::class.java).setAction(action).setData(Uri.parse("copper-voice://session/$id"))

        private fun notificationsAvailable(context: Context): Boolean {
            val manager = context.getSystemService(NotificationManager::class.java)
            if (!manager.areNotificationsEnabled()) return false
            if (manager.getNotificationChannel(CHANNEL) == null) {
                manager.createNotificationChannel(NotificationChannel(CHANNEL,
                    context.getString(R.string.copper_voice_channel), NotificationManager.IMPORTANCE_LOW))
            }
            return (manager.getNotificationChannel(CHANNEL)?.importance ?: NotificationManager.IMPORTANCE_NONE) !=
                NotificationManager.IMPORTANCE_NONE
        }

        private fun setMuted(session: Session, muted: Boolean) {
            session.muted = muted
            instance?.transport?.setMuted(muted)
            instance?.updateNotification(session)
        }

        private fun stop(context: Context, session: Session) {
            val service = instance
            if (service != null) service.finish(session) else {
                clear(session, null)
                context.stopService(Intent(context, CopperVoiceService::class.java))
            }
        }

        private fun clear(session: Session, failure: String?) {
            if (active !== session) return
            instance?.takeIf { it.transportId == session.id }?.transport?.let { relay ->
                closing = session.owner to relay
            }
            session.config = null
            active = null
            if (failure != null) failures[session.owner] = failure
        }

        private fun state(session: Session?, failure: String? = null) = JSONObject()
            .put("ok", true)
            .put("state", session?.state ?: if (failure != null) "failed" else "idle")
            .put("muted", session?.muted ?: true)
            .put("protocol", VoiceRelay.PROTOCOL)
            .apply { if (failure != null && session == null) put("error", failure) }

        private fun error(code: String) = JSONObject().put("ok", false).put("error", code)
    }
}
