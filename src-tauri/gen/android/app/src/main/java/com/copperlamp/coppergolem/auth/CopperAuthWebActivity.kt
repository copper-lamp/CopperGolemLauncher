package com.copperlamp.coppergolem.auth

import android.annotation.SuppressLint
import android.app.Activity
import android.graphics.Color
import android.net.Uri
import android.os.Bundle
import android.util.Log
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.webkit.CookieManager
import android.webkit.WebChromeClient
import android.webkit.WebResourceRequest
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.Button
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.TextView

/**
 * 应用内 Microsoft 授权页。
 *
 * 只用于没有可用外部浏览器的兜底场景：页面本身由 Microsoft 提供，启动器不读取
 * 或注入任何凭据；授权结果仍由 Rust 侧的设备码轮询获取。
 *
 * 安全边界：仅允许 HTTPS 且主机属于 Microsoft 域，任何离开授权域的跳转都被
 * 拦截。这样即使授权链接被篡改，页面也不会被用来加载任意站点。
 */
class CopperAuthWebActivity : Activity() {
    companion object {
        const val EXTRA_URL = "url"
        private const val TAG = "CopperAuthWeb"

        /** 允许的授权域名（含子域）。 */
        private val ALLOWED_HOSTS = listOf(
            "microsoft.com",
            "live.com",
            "microsoftonline.com",
            "microsoftonline.cn",
            "msauth.net",
            "msftauth.net",
        )
    }

    private lateinit var webView: WebView
    private lateinit var progress: ProgressBar

    @SuppressLint("SetJavaScriptEnabled")
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val url = intent.getStringExtra(EXTRA_URL).orEmpty()
        if (!isAllowed(url)) {
            Log.w(TAG, "拒绝打开非 Microsoft 授权链接")
            finish()
            return
        }

        val density = resources.displayMetrics.density
        fun dp(value: Int): Int = (value * density).toInt()

        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(Color.parseColor("#11151A"))
        }

        val bar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(16), dp(8), dp(8), dp(8))
        }
        val title = TextView(this).apply {
            text = "Microsoft 账号登录"
            setTextColor(Color.parseColor("#E8EAED"))
            textSize = 16f
        }
        val close = Button(this).apply {
            text = "关闭"
            setOnClickListener { finish() }
        }
        bar.addView(title, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
        bar.addView(close)

        progress = ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal).apply {
            isIndeterminate = true
            visibility = View.VISIBLE
        }
        webView = WebView(this).apply {
            setBackgroundColor(Color.parseColor("#11151A"))
        }

        root.addView(bar)
        root.addView(
            progress,
            LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, dp(3))
        )
        root.addView(
            webView,
            LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f)
        )
        setContentView(root)

        val cookies = CookieManager.getInstance()
        cookies.setAcceptCookie(true)
        cookies.setAcceptThirdPartyCookies(webView, true)

        with(webView.settings) {
            javaScriptEnabled = true
            domStorageEnabled = true
            cacheMode = WebSettings.LOAD_DEFAULT
        }
        webView.webChromeClient = object : WebChromeClient() {
            override fun onProgressChanged(view: WebView?, newProgress: Int) {
                progress.isIndeterminate = newProgress == 0
                progress.progress = newProgress
                progress.visibility = if (newProgress >= 100) View.INVISIBLE else View.VISIBLE
            }
        }
        webView.webViewClient = object : WebViewClient() {
            override fun shouldOverrideUrlLoading(
                view: WebView?,
                request: WebResourceRequest?
            ): Boolean {
                val target = request?.url?.toString() ?: return true
                if (!isAllowed(target)) {
                    Log.w(TAG, "阻止离开 Microsoft 授权域: $target")
                    return true
                }
                return false
            }
        }
        webView.loadUrl(url)
    }

    private fun isAllowed(raw: String): Boolean {
        val uri = Uri.parse(raw)
        if (uri.scheme?.lowercase() != "https") return false
        val host = uri.host?.lowercase() ?: return false
        return ALLOWED_HOSTS.any { host == it || host.endsWith(".$it") }
    }

    @Deprecated("Deprecated in Java")
    override fun onBackPressed() {
        if (this::webView.isInitialized && webView.canGoBack()) {
            webView.goBack()
        } else {
            finish()
        }
    }

    override fun onDestroy() {
        if (this::webView.isInitialized) {
            webView.stopLoading()
            webView.destroy()
        }
        super.onDestroy()
    }
}
