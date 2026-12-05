package com.copperlamp.coppergolem.auth

import android.annotation.SuppressLint
import android.app.Activity
import android.graphics.Color
import android.net.Uri
import android.net.http.SslError
import android.os.Build
import android.os.Bundle
import android.util.Log
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.webkit.CookieManager
import android.webkit.SslErrorHandler
import android.webkit.WebChromeClient
import android.webkit.WebResourceError
import android.webkit.WebResourceRequest
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.Button
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.TextView
import org.json.JSONObject
import java.io.File

/**
 * 应用内 Microsoft 授权页。
 *
 * 两种模式：
 * - 设备码兜底：只加载授权页，结果由 Rust 轮询设备码；
 * - 内置授权码登录：拦截 [EXTRA_REDIRECT_URI] 回调，把完整重定向 URL 写入
 *   [EXTRA_RESULT_FILE]，由 Rust 校验 state 并换取令牌。
 *
 * 安全边界：仅允许 HTTPS 且主机属于 Microsoft 域；重定向地址精确匹配注册值。
 */
class CopperAuthWebActivity : Activity() {
    companion object {
        const val EXTRA_URL = "url"
        const val EXTRA_REDIRECT_URI = "redirect_uri"
        const val EXTRA_RESULT_FILE = "result_file"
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
    private var redirectUri: String? = null
    private var resultFile: String? = null
    private var delivered = false

    @SuppressLint("SetJavaScriptEnabled")
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val url = intent.getStringExtra(EXTRA_URL).orEmpty()
        redirectUri = intent.getStringExtra(EXTRA_REDIRECT_URI)
        resultFile = intent.getStringExtra(EXTRA_RESULT_FILE)
        if (!isAllowed(url)) {
            Log.w(TAG, "拒绝打开非 Microsoft 授权链接")
            deliverResult(null, if (redirectUri != null) "web_blocked" else null)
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
            setOnClickListener { closeWithCancel() }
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
            databaseEnabled = true
            setSupportMultipleWindows(false)
            javaScriptCanOpenWindowsAutomatically = false
            mixedContentMode = WebSettings.MIXED_CONTENT_NEVER_ALLOW
            cacheMode = WebSettings.LOAD_DEFAULT
            // 与 LL 启动器一致：追加启动器标识，避免微软把内置页面当成普通 Chrome
            // 并优先推送密钥（Passkey）登录。
            userAgentString = userAgentString + " CopperGolem"
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                safeBrowsingEnabled = true
            }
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
                if (isRedirect(target)) {
                    // 命中注册的 redirect_uri：停止加载，把完整回调交给 Rust。
                    deliverResult(target, null)
                    finish()
                    return true
                }
                if (!isAllowed(target)) {
                    Log.w(TAG, "阻止离开 Microsoft 授权域: $target")
                    return true
                }
                return false
            }

            override fun onReceivedError(
                view: WebView?,
                request: WebResourceRequest?,
                error: WebResourceError?
            ) {
                if (request?.isForMainFrame == true) {
                    Log.w(TAG, "内置登录页加载失败: ${error?.description}")
                    deliverResult(null, "web_network")
                    finish()
                }
            }

            override fun onReceivedSslError(
                view: WebView?,
                handler: SslErrorHandler?,
                error: SslError?
            ) {
                Log.w(TAG, "内置登录页证书校验失败: ${error?.primaryError}")
                handler?.cancel()
                deliverResult(null, "web_ssl")
                finish()
            }
        }
        webView.loadUrl(url)
    }

    private fun isRedirect(raw: String): Boolean {
        val expected = redirectUri ?: return false
        val target = Uri.parse(raw)
        val redirect = Uri.parse(expected)
        return target.scheme == redirect.scheme &&
            target.host?.lowercase() == redirect.host?.lowercase() &&
            target.path == redirect.path
    }

    private fun isAllowed(raw: String): Boolean {
        val uri = Uri.parse(raw)
        if (uri.scheme?.lowercase() != "https") return false
        val host = uri.host?.lowercase() ?: return false
        return ALLOWED_HOSTS.any { host == it || host.endsWith(".$it") }
    }

    private fun closeWithCancel() {
        deliverResult(null, if (redirectUri != null) "cancelled" else null)
        finish()
    }

    /**
     * 把授权结果写入 Rust 指定的文件。
     *
     * 只写一次：重定向成功后 Activity 会 finish，关闭按钮不能再把它改成 cancelled。
     */
    private fun deliverResult(redirectUrl: String?, error: String?) {
        if (delivered) return
        delivered = true
        val file = resultFile ?: return
        try {
            val json = JSONObject()
            if (redirectUrl != null) json.put("redirect_url", redirectUrl)
            if (error != null) json.put("error", error)
            File(file).writeText(json.toString())
        } catch (t: Throwable) {
            Log.w(TAG, "写入登录结果失败", t)
        }
    }

    @Deprecated("Deprecated in Java")
    override fun onBackPressed() {
        if (this::webView.isInitialized && webView.canGoBack()) {
            webView.goBack()
        } else {
            closeWithCancel()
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
