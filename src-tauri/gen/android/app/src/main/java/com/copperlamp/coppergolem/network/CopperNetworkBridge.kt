package com.copperlamp.coppergolem.network

import android.util.Log
import java.net.InetSocketAddress
import java.net.Proxy
import java.net.ProxySelector
import java.net.URI

/**
 * 把 Android 的系统 / Wi-Fi HTTP 代理交给 Rust 内核。
 *
 * Android 的代理配置不会出现在环境变量里，reqwest 默认发现不了；这里用公开
 * API `ProxySelector` 读取系统默认代理，返回 `http://host:port`，没有代理或
 * 直连时返回 null。Rust 侧只在构建 HTTP 客户端时调用一次，与 Windows 读取
 * 注册表系统代理的策略保持一致。
 */
object CopperNetworkBridge {
    private const val TAG = "CopperNetworkBridge"

    /**
     * 返回 `http://host:port`；系统没有 HTTP 代理（或该 URL 直连）时返回 null。
     *
     * `url` 只用于让系统代理选择器判断直连 / 代理，不会发起网络请求。
     */
    @JvmStatic
    fun resolveSystemProxy(url: String): String? {
        return try {
            val selector = ProxySelector.getDefault() ?: return null
            val proxies = selector.select(URI(url)) ?: return null
            for (proxy in proxies) {
                if (proxy.type() != Proxy.Type.HTTP) continue
                val address = proxy.address() as? InetSocketAddress ?: continue
                val host = address.hostString
                if (host.isNullOrBlank() || address.port <= 0) continue
                // IPv6 字面量必须带方括号，否则 reqwest 解析代理 URL 会失败。
                val hostPart = if (host.contains(':')) "[$host]" else host
                return "http://$hostPart:${address.port}"
            }
            null
        } catch (error: Throwable) {
            Log.w(TAG, "读取 Android 系统代理失败", error)
            null
        }
    }
}
