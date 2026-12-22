package app.zdeck

import android.content.Context
import android.content.Intent
import android.net.VpnService
import com.wireguard.android.backend.GoBackend
import com.wireguard.android.backend.Tunnel
import com.wireguard.config.Config
import java.io.BufferedReader
import java.io.StringReader
import java.net.HttpURLConnection
import java.net.InetAddress
import java.net.URL

/**
 * System VPN engine for Z Deck Android: the official WireGuard
 * embeddable tunnel library (GoBackend) behind Android's
 * VpnService, the same route the owner's Muse Deck used.
 *
 * One global tunnel for the whole app (owner decision 2026-12-22,
 * supersedes the per-account wireproxy route): every account shares
 * the selected VPN profile. The runtime config always carries
 * IncludedApplications=<this package>, so only Z Deck traffic
 * enters the tunnel and other apps keep their own IP. Android
 * allows one active VPN; turning this on replaces another app's VPN
 * while it runs.
 *
 * Why not wireproxy here: the bundled linux_arm64 wireproxy binary
 * is a non-PIE ET_EXEC executable, which Android refuses to exec
 * (the "Mesin VPN berhenti langsung" failure on the owner's phone,
 * 2026-12-22). GoBackend ships a proper Android build instead.
 */
class SystemTunnel(context: Context) {
    private val appContext = context.applicationContext
    private val backend = GoBackend(appContext)

    /** Called by the library when the tunnel state changes. */
    var onStateChanged: ((Tunnel.State) -> Unit)? = null

    private val tunnel = object : Tunnel {
        override fun getName(): String = TUNNEL_NAME
        override fun onStateChange(newState: Tunnel.State) {
            onStateChanged?.invoke(newState)
        }
    }

    /**
     * VPN consent intent, or null when permission is already
     * granted. The activity launches it once before the first start.
     */
    fun prepareIntent(): Intent? = VpnService.prepare(appContext)

    /**
     * Start the tunnel with a runtime config built by
     * [Wg.runtimeConf]. Blocking: call from a background thread.
     * Throws with a plain Indonesian message on failure; the message
     * never contains config values or keys.
     */
    fun start(runtimeConf: String) {
        val config = try {
            Config.parse(BufferedReader(StringReader(runtimeConf)))
        } catch (e: Exception) {
            throw IllegalStateException(
                "Config ditolak mesin WireGuard (${safeReason(e)}). " +
                    "Impor ulang file .conf asli dari provider, jangan diubah isinya."
            )
        }
        try {
            backend.setState(tunnel, Tunnel.State.UP, config)
        } catch (e: Exception) {
            throw IllegalStateException(
                "Tunnel VPN gagal dinyalakan (${safeReason(e)}). " +
                    "Coba lagi, atau periksa apakah VPN aplikasi lain sedang aktif."
            )
        }
    }

    /** Stop the tunnel. Safe when already down. Background thread. */
    fun stop() {
        try {
            backend.setState(tunnel, Tunnel.State.DOWN, null)
        } catch (_: Exception) {
            // Already down / backend not ready: end state stays down.
        }
    }

    fun isUp(): Boolean = try {
        backend.getState(tunnel) == Tunnel.State.UP
    } catch (_: Exception) {
        false
    }

    /**
     * Library errors can echo config fragments; keep only a short
     * reason class, never the raw text, so keys cannot leak to UI.
     */
    private fun safeReason(e: Exception): String {
        val m = (e.message ?: "").lowercase()
        return when {
            "permission" in m || "consent" in m || "not authorized" in m ->
                "izin VPN Android belum diberikan"
            "endpoint" in m -> "alamat server (Endpoint) tidak terbaca"
            "key" in m -> "kunci di config tidak valid"
            "address" in m -> "Address di config tidak valid"
            "dns" in m -> "DNS di config tidak valid"
            "allowedips" in m || "allowed ips" in m -> "AllowedIPs tidak valid"
            else -> e.javaClass.simpleName
        }
    }

    companion object {
        private const val TUNNEL_NAME = "zdeck"
    }
}

/** Public-IP probing for exit-IP proof and the leak test. */
object IpProbe {
    private val ENDPOINTS = listOf(
        "https://api.ipify.org",
        "https://api64.ipify.org",
        "https://icanhazip.com",
    )

    /**
     * Public IP as seen right now (through the tunnel while it is
     * up, because only this app's traffic enters it). Blocking:
     * background thread only.
     */
    fun probe(): String {
        var lastError = ""
        for (endpoint in ENDPOINTS) {
            try {
                val conn = URL(endpoint).openConnection() as HttpURLConnection
                conn.connectTimeout = 5_000
                conn.readTimeout = 6_000
                conn.setRequestProperty("User-Agent", "ZDeck/0.1")
                val body = conn.inputStream.bufferedReader().use { it.readText() }.trim()
                conn.disconnect()
                InetAddress.getByName(body)
                if (body.matches(Regex("[0-9a-fA-F.:]+"))) return body
                lastError = "$endpoint membalas sesuatu yang bukan alamat IP."
            } catch (e: Exception) {
                lastError = e.message ?: e.javaClass.simpleName
            }
        }
        throw IllegalStateException("Tidak bisa mengecek IP publik ($lastError).")
    }

    /** Probe with retries while a fresh tunnel handshakes. */
    fun probeWithRetry(attempts: Int = 8, delayMs: Long = 2_500): String {
        var last: Exception? = null
        repeat(attempts) { i ->
            try {
                return probe()
            } catch (e: Exception) {
                last = e
                if (i < attempts - 1) Thread.sleep(delayMs)
            }
        }
        throw last ?: IllegalStateException("Tidak bisa mengecek IP publik.")
    }
}
