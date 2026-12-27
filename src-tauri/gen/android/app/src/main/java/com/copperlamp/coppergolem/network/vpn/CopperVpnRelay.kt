package com.copperlamp.coppergolem.network.vpn

import java.net.DatagramPacket
import java.net.DatagramSocket
import java.nio.ByteBuffer
import java.security.GeneralSecurityException
import java.security.MessageDigest
import java.security.SecureRandom
import javax.crypto.Cipher
import javax.crypto.Mac
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec

/** The Copper VPN UDP v1 wire format. All integral fields are big-endian. */
internal class CopperVpnRelay(private val socket: DatagramSocket, private val config: CopperVpnConfig) {
    private val clientNonce = ByteArray(16).also(SecureRandom()::nextBytes)
    private val incoming = ByteArray(HEADER + MTU + TAG + 1)
    private val datagram = DatagramPacket(incoming, incoming.size)
    private val sender = Cipher.getInstance("AES/GCM/NoPadding")
    private val receiver = Cipher.getInstance("AES/GCM/NoPadding")
    private lateinit var txKey: SecretKeySpec
    private lateinit var rxKey: SecretKeySpec
    private var txCounter = 0L
    private var rxTop = 0L
    private var rxWindow = 0L

    fun sendHello() {
        val header = header(HELLO, 0)
        val message = header + mac(config.key, header)
        send(message)
    }

    fun receiveWelcome(): Boolean {
        val size = receive()
        if (size != HEADER + 16 + 32 || !matchesHeader() || incoming[4] != WELCOME || sequence() != 0L) {
            return false
        }
        val signed = incoming.copyOfRange(0, HEADER + 16)
        if (!MessageDigest.isEqual(mac(config.key, signed), incoming.copyOfRange(HEADER + 16, size))) {
            return false
        }
        val nonces = clientNonce + incoming.copyOfRange(HEADER, HEADER + 16)
        txKey = SecretKeySpec(mac(config.key, "CCG1 c2r".toByteArray(Charsets.US_ASCII) + nonces), "AES")
        rxKey = SecretKeySpec(mac(config.key, "CCG1 r2c".toByteArray(Charsets.US_ASCII) + nonces), "AES")
        config.key.fill(0)
        return true
    }

    @Synchronized
    fun sendFrame(type: Byte, payload: ByteArray, length: Int) {
        check(txCounter < Long.MAX_VALUE) { "VPN frame counter exhausted" }
        val counter = ++txCounter
        val header = header(type, counter)
        sender.init(Cipher.ENCRYPT_MODE, txKey, iv(counter))
        sender.updateAAD(header)
        send(header + sender.doFinal(payload, 0, length))
    }

    fun receiveFrame(): Frame? {
        val size = receive()
        if (size !in (HEADER + TAG)..(HEADER + TAG + MTU) || !matchesHeader()) return null
        val type = incoming[4]
        if (type != DOWNLINK && type != PONG) return null
        val counter = sequence()
        if (counter <= 0) return null
        val distance = rxTop - counter
        if (distance >= 64 || distance >= 0 && (rxWindow and (1L shl distance.toInt())) != 0L) return null
        val payload = try {
            receiver.init(Cipher.DECRYPT_MODE, rxKey, iv(counter))
            receiver.updateAAD(incoming, 0, HEADER)
            receiver.doFinal(incoming, HEADER, size - HEADER)
        } catch (_: GeneralSecurityException) {
            return null
        }
        if (type == DOWNLINK && !config.permits(payload, payload.size, false) ||
            type == PONG && payload.isNotEmpty()) return null
        if (counter > rxTop) {
            val advance = counter - rxTop
            rxWindow = (if (advance >= 64) 0L else rxWindow shl advance.toInt()) or 1L
            rxTop = counter
        } else {
            rxWindow = rxWindow or (1L shl distance.toInt())
        }
        return Frame(type, payload)
    }

    private fun receive(): Int {
        datagram.length = incoming.size
        socket.receive(datagram)
        return datagram.length
    }

    private fun send(message: ByteArray) {
        socket.send(DatagramPacket(message, message.size, config.relay))
    }

    private fun header(type: Byte, counter: Long) = ByteBuffer.allocate(HEADER)
        .put(MAGIC).put(type).put(clientNonce).putLong(counter).array()

    private fun matchesHeader() = MAGIC.indices.all { MAGIC[it] == incoming[it] } &&
        clientNonce.indices.all { clientNonce[it] == incoming[5 + it] }

    private fun sequence() = ByteBuffer.wrap(incoming, 21, Long.SIZE_BYTES).long

    private fun iv(counter: Long) = GCMParameterSpec(128,
        ByteBuffer.allocate(12).putInt(0).putLong(counter).array())

    private fun mac(key: ByteArray, message: ByteArray): ByteArray = Mac.getInstance("HmacSHA256").run {
        init(SecretKeySpec(key, "HmacSHA256"))
        doFinal(message)
    }

    data class Frame(val type: Byte, val payload: ByteArray)

    companion object {
        private val MAGIC = byteArrayOf(0x43, 0x43, 0x47, 0x31) // ASCII CCG1
        private const val HEADER = 29
        private const val TAG = 16
        private const val HELLO: Byte = 1
        private const val WELCOME: Byte = 2
        const val UPLINK: Byte = 3
        const val DOWNLINK: Byte = 4
        const val PING: Byte = 5
        const val PONG: Byte = 6
        const val MTU = 1200
    }
}
