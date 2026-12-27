package com.copperlamp.coppergolem.network.vpn

import android.os.ParcelFileDescriptor
import android.system.ErrnoException
import android.system.Os
import android.system.OsConstants
import android.system.StructPollfd
import android.util.Base64
import org.json.JSONArray
import org.json.JSONObject
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.atomic.AtomicBoolean

/** A pair of bounded packet queues owned by one consent request, never a raw fd. */
internal class CopperVpnPackets {
    private val up = ArrayBlockingQueue<ByteArray>(128)
    private val down = ArrayBlockingQueue<ByteArray>(128)
    @Volatile private var lastExchange = android.os.SystemClock.elapsedRealtime()

    fun exchange(config: CopperVpnConfig, args: JSONObject): JSONObject {
        val frames = args.getJSONArray("frames")
        require(frames.length() <= 12)
        val decoded = (0 until frames.length()).map {
            val packet = Base64.decode(frames.getString(it), Base64.NO_WRAP)
            require(config.permits(packet, packet.size, false))
            packet
        }
        lastExchange = android.os.SystemClock.elapsedRealtime()
        var accepted = 0
        for (packet in decoded) if (down.offer(packet)) accepted += packet.size
        val result = JSONArray()
        for (index in 0 until 12) {
            val packet = up.poll() ?: break
            result.put(Base64.encodeToString(packet, Base64.NO_WRAP))
        }
        return JSONObject().put("state", "running").put("frames", result).put("accepted", accepted)
    }

    fun pump(tun: ParcelFileDescriptor, config: CopperVpnConfig, cancelled: AtomicBoolean, ready: () -> Unit): String? {
        val fd = tun.fileDescriptor
        val poll = arrayOf(StructPollfd().apply { this.fd = tun.fileDescriptor; events = OsConstants.POLLIN.toShort() })
        val buffer = ByteArray(CopperVpnRelay.MTU + 1)
        lastExchange = android.os.SystemClock.elapsedRealtime()
        ready()
        while (!cancelled.get()) {
            if (android.os.SystemClock.elapsedRealtime() - lastExchange > 15000) return "packet_timeout"
            try {
                for (index in 0 until 16) {
                    val packet = down.poll() ?: break
                    if (cancelled.get()) return null
                    if (Os.write(fd, packet, 0, packet.size) != packet.size) return "tun_write_failed"
                }
                if (Os.poll(poll, 8) == 0) continue
                if ((poll[0].revents.toInt() and OsConstants.POLLIN) == 0) return "tun_closed"
                val size = Os.read(fd, buffer, 0, buffer.size)
                if (size <= 0) return "tun_closed"
                if (config.permits(buffer, size, true)) up.offer(buffer.copyOf(size))
            } catch (e: ErrnoException) {
                if (e.errno != OsConstants.EAGAIN && e.errno != OsConstants.EINTR) throw e
            }
        }
        return null
    }
}
