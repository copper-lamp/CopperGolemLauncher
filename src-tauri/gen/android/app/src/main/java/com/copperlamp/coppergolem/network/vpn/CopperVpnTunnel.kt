package com.copperlamp.coppergolem.network.vpn

import android.os.ParcelFileDescriptor
import android.os.SystemClock
import android.system.ErrnoException
import android.system.Os
import android.system.OsConstants
import android.system.StructPollfd
import java.io.IOException
import java.net.DatagramSocket
import java.net.SocketTimeoutException
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.concurrent.thread

/** Owns the protected transport and TUN. No network or descriptor I/O on the host UI thread. */
internal class CopperVpnTunnel(
    private val service: CopperVpnService,
    private val config: CopperVpnConfig,
    private val onReady: () -> Unit,
    private val onDone: (String?) -> Unit,
) {
    private val cancelled = AtomicBoolean(false)

    fun start() {
        thread(name = "copper-vpn-relay") {
            var failure: String? = null
            var stage = "transport_failed"
            try {
                val packets = config.packets
                if (packets != null) {
                    if (!cancelled.get()) service.openTun(config).use { tun ->
                        failure = packets.pump(tun, config, cancelled, onReady)
                    }
                    return@thread
                }
                DatagramSocket().use transport@{ socket ->
                    if (cancelled.get()) return@transport
                    if (!service.protect(socket)) throw IOException("Unable to exclude relay socket from VPN")
                    socket.connect(config.relay)
                    socket.soTimeout = 250
                    val relay = CopperVpnRelay(socket, config)
                    stage = "relay_handshake_failed"
                    if (!handshake(relay)) {
                        if (!cancelled.get()) failure = "relay_handshake_timeout"
                        return@transport
                    }
                    if (cancelled.get()) return@transport
                    stage = "tun_establish_failed"
                    service.openTun(config).use { descriptor ->
                        if (cancelled.get()) return@use
                        stage = "transport_failed"
                        failure = pump(socket, relay, descriptor)
                    }
                }
            } catch (_: Exception) {
                failure = stage
            } finally {
                config.key.fill(0)
                onDone(if (cancelled.get()) null else failure)
            }
        }
    }

    fun cancel() {
        // UDP receive and TUN poll are bounded; cancellation is observed by the worker within
        // a polling interval. It closes the socket and descriptor before releasing ownership.
        cancelled.set(true)
    }

    private fun handshake(relay: CopperVpnRelay): Boolean {
        val deadline = SystemClock.elapsedRealtime() + 8_000
        var nextHello = 0L
        while (!cancelled.get() && SystemClock.elapsedRealtime() < deadline) {
            val now = SystemClock.elapsedRealtime()
            if (now >= nextHello) {
                relay.sendHello()
                nextHello = now + 1_000
            }
            try {
                if (relay.receiveWelcome()) return true
            } catch (_: SocketTimeoutException) {
                // Recheck deadline even if no datagrams arrive.
            }
        }
        return false
    }

    private fun pump(socket: DatagramSocket, relay: CopperVpnRelay, descriptor: ParcelFileDescriptor): String? {
        val fd = descriptor.fileDescriptor
        val uplinkFailed = AtomicBoolean(false)
        val pumping = AtomicBoolean(true)
        // Confirm possession of the directional key before advertising a usable interface.
        relay.sendFrame(CopperVpnRelay.PING, EMPTY, 0)
        val uplink = thread(name = "copper-vpn-uplink") {
            val packet = ByteArray(CopperVpnRelay.MTU + 1)
            val poll = StructPollfd().apply {
                this.fd = fd
                events = OsConstants.POLLIN.toShort()
            }
            val descriptors = arrayOf(poll)
            try {
                while (pumping.get() && !cancelled.get()) {
                    if (Os.poll(descriptors, 250) == 0) continue
                    if ((poll.revents.toInt() and OsConstants.POLLIN) == 0) throw IOException("VPN TUN closed")
                    val length = try {
                        Os.read(fd, packet, 0, packet.size)
                    } catch (error: ErrnoException) {
                        if (error.errno == OsConstants.EAGAIN || error.errno == OsConstants.EINTR) continue
                        throw error
                    }
                    if (length == 0) throw IOException("VPN TUN closed")
                    if (pumping.get() && !cancelled.get() && config.permits(packet, length, true)) {
                        relay.sendFrame(CopperVpnRelay.UPLINK, packet, length)
                    }
                }
            } catch (_: Exception) {
                uplinkFailed.set(true)
                if (pumping.get()) socket.close()
            }
        }
        try {
            var lastSeen = SystemClock.elapsedRealtime()
            var nextPing = lastSeen + 1_000
            var ready = false
            while (!cancelled.get() && !uplinkFailed.get()) {
                val now = SystemClock.elapsedRealtime()
                if (now - lastSeen >= if (ready) 30_000 else 8_000) {
                    return if (ready) "relay_timeout" else "relay_confirmation_timeout"
                }
                if (now >= nextPing) {
                    relay.sendFrame(CopperVpnRelay.PING, EMPTY, 0)
                    nextPing = now + if (ready) 10_000 else 1_000
                }
                val frame = try {
                    relay.receiveFrame()
                } catch (_: SocketTimeoutException) {
                    continue
                } ?: continue
                if (cancelled.get()) break
                lastSeen = SystemClock.elapsedRealtime()
                if (!ready) {
                    ready = true
                    onReady()
                }
                if (frame.type == CopperVpnRelay.DOWNLINK) {
                    try {
                        val written = Os.write(fd, frame.payload, 0, frame.payload.size)
                        if (written != frame.payload.size) throw IOException("Incomplete VPN TUN write")
                    } catch (error: ErrnoException) {
                        if (error.errno != OsConstants.EAGAIN && error.errno != OsConstants.EINTR) throw error
                    }
                }
            }
            return if (uplinkFailed.get()) "transport_failed" else null
        } finally {
            pumping.set(false)
            socket.close()
            // poll is bounded and the closed socket wakes pending sends.
            uplink.join()
        }
    }

    companion object {
        private val EMPTY = ByteArray(0)
    }
}
