package com.copperlamp.coppergolem.play

import android.annotation.SuppressLint
import android.app.Activity
import com.copperlamp.coppergolem.AndroidStorageRoot
import android.graphics.Color
import android.os.Bundle
import android.util.Log
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.webkit.CookieManager
import android.webkit.WebChromeClient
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
 * Google 账号登录页（WebView）。
 *
 * 只负责把 Google 自己的登录页呈现给用户，并在登录完成后读取一次性的
 * `oauth_token` Cookie。令牌交换在 Rust 完成，密码不经过启动器。
 *
 * 结果通过文件信箱交给 Rust：`<dataDir>/copper-android-bridge/play_sign_in_result.json`。
 * 与游戏退出记录同样走文件而不是 JNI 回调——Activity 与 Rust 线程生命周期
 * 没有稳定对应关系，信箱是唯一不会丢消息的通道。
 */
class CopperGoogleSignInActivity : Activity() {
    private companion object {
        const val TAG = "CopperGoogleSignIn"
        const val EXTRA_REQUEST_ID = "requestId"
        const val SIGN_IN_URL = "https://accounts.google.com/EmbeddedSetup"
        const val OAUTH_COOKIE = "oauth_token"
        const val RESULT_FILE = "play_sign_in_result.json"
        const val READ_EMAIL_JS =
            "(function(){var e=document.querySelector('[data-email]');return e?e.getAttribute('data-email'):'';})();"
    }

    private lateinit var requestId: String
    private lateinit var webView: WebView
    private lateinit var progress: ProgressBar
    private var completed = false
    private var finishingWithCancel = false

    @SuppressLint("SetJavaScriptEnabled")
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        requestId = intent.getStringExtra(EXTRA_REQUEST_ID).orEmpty()
        if (requestId.isEmpty()) {
            finish()
            return
        }

        val density = resources.displayMetrics.density
        fun dp(value: Int): Int = (value * density).toInt()

        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(Color.parseColor("#11151A"))
            setPadding(dp(16), dp(12), dp(16), dp(12))
        }

        val bar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        val title = TextView(this).apply {
            text = "使用 Google 账号登录"
            setTextColor(Color.parseColor("#E8EAED"))
            textSize = 16f
        }
        val cancel = Button(this).apply {
            text = "取消"
            setOnClickListener { cancelAndFinish() }
        }
        bar.addView(
            title,
            LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
        )
        bar.addView(cancel)

        progress = ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal).apply {
            isIndeterminate = true
            visibility = View.VISIBLE
        }
        webView = WebView(this).apply {
            setBackgroundColor(Color.parseColor("#11151A"))
        }

        root.addView(bar)
        root.addView(progress, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, dp(3)))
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
            override fun onPageFinished(view: WebView?, url: String?) {
                if (completed || finishingWithCancel || isFinishing || isDestroyed) return
                val token = cookieValue(CookieManager.getInstance().getCookie(url), OAUTH_COOKIE)
                if (token.isNullOrEmpty()) return
                completed = true
                view?.evaluateJavascript(READ_EMAIL_JS) { result ->
                    val email = result
                        ?.replace("\"", "")
                        ?.trim()
                        ?.takeUnless { it == "null" }
                        .orEmpty()
                    finishWithResult(email, token)
                }
            }
        }

        cookies.removeAllCookies {
            cookies.flush()
            if (!isFinishing && !isDestroyed) webView.loadUrl(SIGN_IN_URL)
        }
    }

    private fun cancelAndFinish() {
        finishingWithCancel = true
        writeResult(email = "", token = "", error = "已取消 Google 登录")
        clearCookies()
        finish()
    }

    private fun finishWithResult(email: String, token: String) {
        writeResult(email = email, token = token, error = "")
        clearCookies()
        finish()
    }

    private fun writeResult(email: String, token: String, error: String) {
        try {
            val dataDir = AndroidStorageRoot.bridgeDir(this).apply { mkdirs() }
            val payload = JSONObject().apply {
                put("requestId", requestId)
                put("email", email)
                put("token", token)
                put("error", error)
            }
            val target = File(dataDir, RESULT_FILE)
            val temp = File(dataDir, "$RESULT_FILE.tmp")
            temp.writeText(payload.toString(), Charsets.UTF_8)
            if (!temp.renameTo(target)) {
                target.writeText(payload.toString(), Charsets.UTF_8)
                temp.delete()
            }
        } catch (failure: Throwable) {
            Log.e(TAG, "写入登录结果失败: ${failure.message}", failure)
        }
    }

    private fun clearCookies() {
        val cookies = CookieManager.getInstance()
        cookies.removeAllCookies(null)
        cookies.flush()
    }

    private fun cookieValue(raw: String?, name: String): String? {
        if (raw.isNullOrEmpty()) return null
        for (part in raw.split(';')) {
            val trimmed = part.trim()
            val separator = trimmed.indexOf('=')
            if (separator > 0 && trimmed.substring(0, separator) == name) {
                return trimmed.substring(separator + 1).takeUnless { it.isEmpty() }
            }
        }
        return null
    }

    @Deprecated("Deprecated in Java")
    override fun onBackPressed() {
        cancelAndFinish()
    }

    override fun onDestroy() {
        if (!completed) {
            // Covers both the back gesture and process-level teardown: Rust must
            // stop waiting instead of timing out after three minutes.
            writeResult(email = "", token = "", error = "已取消 Google 登录")
        }
        clearCookies()
        if (this::webView.isInitialized) {
            webView.stopLoading()
            webView.destroy()
        }
        super.onDestroy()
    }
}
