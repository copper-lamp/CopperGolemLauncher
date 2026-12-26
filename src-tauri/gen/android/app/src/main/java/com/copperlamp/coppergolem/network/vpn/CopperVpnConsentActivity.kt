package com.copperlamp.coppergolem.network.vpn

import android.app.Activity
import android.app.AlertDialog
import android.net.VpnService
import android.os.Bundle
import com.copperlamp.coppergolem.R

/** Shows the owner, relay and exact routes even when Android already trusts the launcher. */
class CopperVpnConsentActivity : Activity() {
    private var id: String? = null
    private var waitingForSystem = false
    private var approved = false
    private var dialog: AlertDialog? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        id = intent.getStringExtra(CopperVpnService.EXTRA_ID)
        val request = id
        val details = request?.let { CopperVpnService.consentDetails(it) }
        if (request == null || details == null) {
            finish()
            return
        }
        CopperVpnService.attachConsent(request, this)
        waitingForSystem = savedInstanceState?.getBoolean("waiting") == true
        approved = savedInstanceState?.getBoolean("approved") == true
        if (!waitingForSystem && !approved) {
            dialog = AlertDialog.Builder(this)
                .setTitle(R.string.copper_vpn_title)
                .setMessage(getString(R.string.copper_vpn_request, details.first, details.second, details.third))
                .setPositiveButton(R.string.copper_vpn_connect) { _, _ -> requestSystemConsent(request) }
                .setNegativeButton(android.R.string.cancel) { _, _ -> finish() }
                .setOnCancelListener { finish() }
                .show()
        }
    }

    private fun requestSystemConsent(request: String) {
        if (!CopperVpnService.isPending(request)) {
            finish()
            return
        }
        try {
            val prompt = VpnService.prepare(this)
            if (prompt == null) {
                CopperVpnService.resolveConsent(this, request, true)
                finish()
            } else {
                waitingForSystem = true
                @Suppress("DEPRECATION")
                startActivityForResult(prompt, SYSTEM_VPN_REQUEST)
            }
        } catch (_: RuntimeException) {
            finish()
        }
    }

    @Deprecated("Android system VPN consent uses the platform activity result callback")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: android.content.Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode != SYSTEM_VPN_REQUEST) return
        waitingForSystem = false
        if (resultCode == RESULT_OK) approved = true else finish()
    }

    override fun onPostResume() {
        super.onPostResume()
        if (approved && !isFinishing) {
            id?.let { CopperVpnService.resolveConsent(this, it, true) }
            finish()
        }
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        outState.putBoolean("waiting", waitingForSystem)
        outState.putBoolean("approved", approved)
    }

    override fun onDestroy() {
        CopperVpnService.detachConsent(this)
        dialog?.dismiss()
        if (isFinishing) id?.let { CopperVpnService.resolveConsent(this, it, false) }
        super.onDestroy()
    }

    companion object {
        private const val SYSTEM_VPN_REQUEST = 7004
    }
}
