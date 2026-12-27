package com.copperlamp.coppergolem.network.vpn

import org.json.JSONObject
import java.net.Inet4Address
import java.net.InetAddress
import java.net.InetSocketAddress

internal class CopperVpnConfig(
    val relay: InetSocketAddress,
    val client: Inet4Address,
    val routes: List<Inet4Address>,
    val key: ByteArray,
    val packets: CopperVpnPackets? = null,
) {
    private val clientBytes = client.address
    private val routeBytes = routes.map { it.address }

    // Only raw, unfragmented IPv4 between the assigned device address and approved peers.
    fun permits(packet: ByteArray, length: Int, outgoing: Boolean): Boolean {
        if (length !in 20..CopperVpnRelay.MTU) return false
        val first = packet[0].toInt() and 0xff
        val headerLength = (first and 0xf) * 4
        if (first ushr 4 != 4 || headerLength !in 20..length) return false
        val totalLength = ((packet[2].toInt() and 0xff) shl 8) or (packet[3].toInt() and 0xff)
        if (totalLength != length || (packet[6].toInt() and 0xbf) != 0 || packet[7].toInt() != 0) {
            return false
        }
        fun matches(offset: Int, address: ByteArray) = address.indices.all { packet[offset + it] == address[it] }
        return matches(if (outgoing) 12 else 16, clientBytes) &&
            routeBytes.any { matches(if (outgoing) 16 else 12, it) }
    }

    companion object {
        private fun ipv4(input: String): Inet4Address {
            val pieces = input.split('.')
            require(pieces.size == 4) { "Expected numeric IPv4 address" }
            val bytes = pieces.map { piece ->
                require(piece.length in 1..3 && piece.all { it in '0'..'9' } &&
                    (piece == "0" || piece.first() != '0')) { "Expected canonical IPv4 address" }
                val octet = piece.toInt()
                require(octet in 0..255) { "Invalid IPv4 octet" }
                octet.toByte()
            }.toByteArray()
            val first = bytes[0].toInt() and 0xff
            val second = bytes[1].toInt() and 0xff
            require(first in 1..223 && first != 127 && (first != 169 || second != 254)) {
                "Expected unicast non-loopback IPv4 address"
            }
            return InetAddress.getByAddress(bytes) as Inet4Address
        }

        fun parse(params: JSONObject): CopperVpnConfig {
            val direct = params.optString("transport") == "packets"
            val keys = if (direct) setOf("transport", "client_ip", "route_ips")
                else setOf("relay_ip", "relay_port", "client_ip", "route_ips", "key")
            require(params.length() == keys.size && keys.all { params.has(it) }) { "Invalid VPN parameters" }
            fun text(name: String) = (params.opt(name) as? String)
                ?: throw IllegalArgumentException("Expected string VPN parameter: " + name)
            val relayIp = if (direct) null else ipv4(text("relay_ip"))
            val client = ipv4(text("client_ip"))
            val first = client.address[0].toInt() and 0xff
            val second = client.address[1].toInt() and 0xff
            require(first == 10 || first == 172 && second in 16..31 || first == 192 && second == 168) {
                "VPN client_ip must be RFC1918 private IPv4"
            }
            val routeList = params.optJSONArray("route_ips")
            require(routeList != null && routeList.length() in 1..8) { "Expected 1–8 IPv4 host routes" }
            val routes = (0 until routeList.length()).map { index ->
                ipv4(routeList.opt(index) as? String ?: throw IllegalArgumentException("Invalid route IP"))
            }
            require(routes.distinct().size == routes.size && relayIp != client &&
                routes.none { it == client || it == relayIp }) { "VPN addresses overlap" }
            if (direct) {
                require(routes.all { it.isSiteLocalAddress }) { "Only private routes allowed" }
                return CopperVpnConfig(InetSocketAddress(0), client, routes, byteArrayOf(), CopperVpnPackets())
            }
            val port = params.opt("relay_port") as? Int
            require(port != null && port in 1..65535) { "Expected relay_port in 1..65535" }
            val hex = text("key")
            require(hex.length == 64 && hex.all { it in '0'..'9' || it in 'a'..'f' || it in 'A'..'F' }) {
                "VPN key must be 64 hex characters"
            }
            val key = ByteArray(32) { hex.substring(it * 2, it * 2 + 2).toInt(16).toByte() }
            return CopperVpnConfig(InetSocketAddress(requireNotNull(relayIp), port), client, routes, key)
        }
    }
}
