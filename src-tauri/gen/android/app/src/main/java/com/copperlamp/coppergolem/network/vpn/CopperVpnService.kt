package com.copperlamp.coppergolem.network.vpn

import android.app.Activity
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.VpnService
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.ParcelFileDescriptor
import com.copperlamp.coppergolem.R
import com.copperlamp.coppergolem.game.AndroidSystemOwner
import org.json.JSONObject
import java.io.IOException
import java.util.UUID

class CopperVpnService : VpnService() {
    // Service, consent Activity, and host dispatch share the application process and main looper.
    @Volatile private var token: String? = null
    private var tunnel: CopperVpnTunnel? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val item = current
        val id = intent?.getStringExtra(EXTRA_ID)
        if (intent?.action == ACTION_STOP) {
            if (item != null && id == item.id) stop(this, item)
            if (tunnel == null && current?.state != "starting") stopSelf(startId)
            return START_NOT_STICKY
        }
        if (item == null || id != item.id || item.state != "starting") {
            if (tunnel == null && current?.state != "starting") stopSelf(startId)
            return START_NOT_STICKY
        }
        if (tunnel != null) return START_NOT_STICKY
        if (!item.owner.isActive()) {
            finish(item, "idle")
            stopSelf(startId)
            return START_NOT_STICKY
        }
        if (prepare(this) != null) {
            finish(item, "not_granted")
            stopSelf(startId)
            return START_NOT_STICKY
        }
        token = item.id
        try {
            val notification = notification(item)
            if (Build.VERSION.SDK_INT >= 34) {
                startForeground(NOTIFICATION_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_SYSTEM_EXEMPTED)
            } else {
                startForeground(NOTIFICATION_ID, notification)
            }
            val config = checkNotNull(item.config)
            val worker = CopperVpnTunnel(this, config,
                onReady = { main.post {
                    if (current === item && item.state == "starting") item.state = "running"
                } },
                onDone = { error -> main.post {
                    if (current === item) {
                        if (item.state == "stopping") finish(item, item.endState, item.endError)
                        else finish(item, "failed", error ?: "service_stopped")
                    }
                    if (token == item.id) {
                        tunnel = null
                        token = null
                        stopForeground(STOP_FOREGROUND_REMOVE)
                        stopSelf()
                    }
                } })
            tunnel = worker
            worker.start()
        } catch (_: Exception) {
            tunnel = null
            token = null
            finish(item, "failed", "foreground_start_failed")
            stopForeground(STOP_FOREGROUND_REMOVE)
            stopSelf(startId)
        }
        return START_NOT_STICKY
    }

    internal fun openTun(config: CopperVpnConfig): ParcelFileDescriptor {
        val builder = Builder()
            .setSession(getString(R.string.copper_vpn_title))
            .setMtu(CopperVpnRelay.MTU)
            .setBlocking(false)
            // The game runs as part of the launcher package. Do not capture other applications.
            .addAllowedApplication(packageName)
            // IPv6 has no route through this IPv4-only VPN and must keep using the underlay.
            .allowFamily(android.system.OsConstants.AF_INET6)
            .addAddress(config.client, 32)
        config.routes.forEach { builder.addRoute(it, 32) }
        return builder.establish() ?: throw IOException("VPN consent no longer available")
    }

    private fun notification(item: Request): Notification {
        val manager = checkNotNull(getSystemService(NotificationManager::class.java))
        manager.createNotificationChannel(NotificationChannel(CHANNEL, getString(R.string.copper_vpn_title),
            NotificationManager.IMPORTANCE_LOW))
        val action = Intent(this, CopperVpnService::class.java).setAction(ACTION_STOP)
            .putExtra(EXTRA_ID, item.id).setData(android.net.Uri.fromParts("copper-vpn", item.id, null))
        val pending = PendingIntent.getService(this, 0, action, PendingIntent.FLAG_IMMUTABLE)
        return Notification.Builder(this, CHANNEL)
            .setSmallIcon(R.drawable.copper_vpn_notification)
            .setContentTitle(getString(R.string.copper_vpn_title))
            .setContentText(getString(R.string.copper_vpn_notification, item.owner.module))
            .setOngoing(true)
            .setCategory(Notification.CATEGORY_SERVICE)
            .addAction(Notification.Action.Builder(null, getString(R.string.copper_vpn_stop), pending).build())
            .build()
    }

    override fun onRevoke() {
        val revoked = token ?: return
        main.post {
            current?.takeIf { it.id == revoked }?.let { stop(this, it, "not_granted", "consent_revoked") }
        }
    }

    override fun onDestroy() {
        val item = current?.takeIf { it.id == token }
        if (item != null && item.state != "stopping") {
            item.state = "stopping"
            item.endState = "failed"
            item.endError = "service_stopped"
        }
        if (activeService === this) activeService = null
        tunnel?.cancel()
        super.onDestroy()
    }

    override fun onCreate() {
        super.onCreate()
        activeService = this
    }

    private class Request(val id: String, val owner: AndroidSystemOwner, @Volatile var config: CopperVpnConfig?) {
        @Volatile var state = "pending"
        var error: String? = null
        var endState = "idle"
        var endError: String? = null
    }

    companion object {
        private const val ACTION_STOP = "com.copperlamp.coppergolem.vpn.STOP"
        internal const val EXTRA_ID = "request_id"
        private const val CHANNEL = "copper_vpn"
        private const val NOTIFICATION_ID = 7704
        private val main = Handler(Looper.getMainLooper())
        @Volatile private var current: Request? = null

        internal fun exchange(owner: AndroidSystemOwner, args: JSONObject): JSONObject {
            val item = current
            check(owner.isActive())
            if (item == null || item.owner != owner) return response("idle")
            if (item.state != "running") return response(item.state, item.error)
            val config = item.config ?: return response("idle")
            val result = checkNotNull(config.packets).exchange(config, args)
            check(owner.isActive() && current === item)
            return result
        }
        private var activeService: CopperVpnService? = null
        private var consent: Pair<String, CopperVpnConsentActivity>? = null

        internal fun dispatch(context: Activity, owner: AndroidSystemOwner, operation: String, params: JSONObject): JSONObject {
            check(Looper.myLooper() == Looper.getMainLooper()) { "VPN dispatch must run on Android main thread" }
            check(owner.isActive()) { "Invalid VPN owner" }
            val item = current
            return when (operation) {
                "status" -> if (item?.owner == owner) response(item.state, item.error) else response("idle")
                "stop" -> {
                    if (item?.owner == owner && item.active()) stop(context, item)
                    if (item?.owner == owner) response(item.state, item.error) else response("idle")
                }
                "start" -> {
                    if (item != null && item.active()) {
                        if (item.owner == owner) response(item.state, item.error) else response("busy")
                    } else if (!context.hasWindowFocus() || context.isFinishing || context.isDestroyed) {
                        response("not_granted", "foreground_required")
                    } else {
                        val config = CopperVpnConfig.parse(params)
                        val next = Request(UUID.randomUUID().toString(), owner, config)
                        current = next
                        try {
                            val consent = Intent(context, CopperVpnConsentActivity::class.java).putExtra(EXTRA_ID, next.id)
                            context.startActivity(consent)
                            main.postDelayed({
                                if (current === next && next.state == "pending") finish(next, "not_granted", "consent_timeout")
                                if (current === next && next.state == "starting" && activeService?.token != next.id) {
                                    finish(next, "failed", "service_start_timeout")
                                    context.applicationContext.stopService(Intent(context.applicationContext, CopperVpnService::class.java))
                                }
                            }, 120_000)
                        } catch (_: RuntimeException) {
                            finish(next, "failed", "consent_launch_failed")
                        }
                        response(next.state, next.error)
                    }
                }
                else -> throw IllegalArgumentException("Unknown VPN session operation")
            }
        }

        internal fun revoke(context: Context, owner: AndroidSystemOwner) {
            check(Looper.myLooper() == Looper.getMainLooper())
            current?.takeIf { it.owner == owner && it.active() }?.let { stop(context.applicationContext, it) }
        }

        internal fun isReclaimed(owner: AndroidSystemOwner): Boolean {
            check(Looper.myLooper() == Looper.getMainLooper())
            return current?.takeIf { it.owner == owner }?.active() != true
        }

        internal fun isPending(id: String): Boolean =
            current?.let { it.id == id && it.state == "pending" && it.owner.isActive() } == true

        internal fun attachConsent(id: String, activity: CopperVpnConsentActivity) {
            if (isPending(id)) consent = id to activity
        }

        internal fun detachConsent(activity: CopperVpnConsentActivity) {
            if (consent?.second === activity) consent = null
        }

        internal fun consentDetails(id: String): Triple<String, String, String>? {
            if (!isPending(id)) return null
            val item = current?.takeIf { it.id == id && it.state == "pending" } ?: return null
            val config = item.config ?: return null
            return Triple(item.owner.module, if (config.packets != null) "WASM · ${config.client.hostAddress}" else "${config.relay.address.hostAddress}:${config.relay.port}",
                config.routes.joinToString(", ") { "${it.hostAddress}/32" })
        }

        internal fun resolveConsent(context: Activity, id: String, granted: Boolean) {
            if (!isPending(id)) return
            val item = current?.takeIf { it.id == id && it.state == "pending" } ?: return
            if (!granted || prepare(context) != null) {
                finish(item, "not_granted")
                return
            }
            item.state = "starting"
            try {
                context.startForegroundService(Intent(context, CopperVpnService::class.java).putExtra(EXTRA_ID, id))
            } catch (_: RuntimeException) {
                finish(item, "failed", "service_start_failed")
            }
        }

        private fun Request.active() = state in setOf("pending", "starting", "running", "stopping")

        private fun stop(context: Context, item: Request, endState: String = "idle", error: String? = null) {
            val service = activeService?.takeIf { it.token == item.id }
            if (item.state == "stopping") return
            if (service != null && service.tunnel != null) {
                item.state = "stopping"
                item.endState = endState
                item.endError = error
                service.tunnel?.cancel()
            } else {
                val wasStarting = item.state == "starting"
                finish(item, endState, error)
                if (wasStarting) context.stopService(Intent(context, CopperVpnService::class.java))
            }
        }

        private fun finish(item: Request, state: String, error: String? = null) {
            item.config?.key?.fill(0)
            item.config = null
            item.error = error
            item.state = state
            val pending = consent?.takeIf { it.first == item.id }
            if (pending != null) {
                consent = null
                pending.second.finish()
            }
        }

        private fun response(state: String, error: String? = null) = JSONObject().put("state", state).apply {
            if (error != null) put("error", error)
        }
    }
}
