package app.zdeck

import android.content.Context
import java.io.File
import java.net.HttpURLConnection
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.Proxy
import java.net.ServerSocket
import java.net.URL

/**
 * wireproxy lifecycle + public-IP probing, ported from tunnel.rs.
 *
 * Android difference (honest): WebView proxy settings are
 * process-wide and Android allows one system VPN, so tunnels cannot
 * run per account simultaneously like macOS. The route follows the
 * account currently open: one wireproxy at a time, started before
 * that account's page loads, stopped when switching away. Accounts
 * not open load nothing, so nothing leaks through another route.
 * Fail-closed: WireGuard mode starts blocked and opens only after
 * the tunnel health check passes AND the exit IP is proven different
 * from the direct IP. Never fall back to the real IP.
 *
 * The wireproxy binary ships as jniLibs/arm64-v8a/libwireproxy.so
 * (fetched and SHA-256 verified in CI, never committed) so Android
 * extracts it to nativeLibraryDir where it can be executed.
 * Runtime configs contain the private key: app-private files only,
 * deleted on stop. Engine stderr is never surfaced.
 */
class Tunnel private constructor(
    private val process: Process,
    val socksPort: Int,
    private val configFile: File,
) {
    fun processExited(): Boolean = try {
        process.exitValue()
        true
    } catch (e: IllegalThreadStateException) {
        false
    }

    fun stop() {
        try {
            process.destroy()
        } catch (_: Exception) {
        }
        try {
            configFile.delete()
        } catch (_: Exception) {
        }
    }

    companion object {
        fun freePort(): Int = ServerSocket(0).use { it.localPort }

        private fun binaryPath(context: Context): File =
            File(context.applicationInfo.nativeLibraryDir, "libwireproxy.so")

        /**
         * Start wireproxy with the generated config and wait until
         * /readyz reports the tunnel alive (real pong through the
         * tunnel). Caller still proves the exit IP changed.
         * Blocking: call from a background thread.
         */
        fun start(context: Context, accountId: String, configText: String, socksPort: Int): Tunnel {
            val binary = binaryPath(context)
            if (!binary.exists()) {
                throw IllegalStateException(
                    "Mesin VPN (wireproxy) tidak ditemukan di dalam aplikasi. Install ulang Z Deck dari APK yang utuh."
                )
            }
            val runtimeDir = File(context.filesDir, "runtime").apply { mkdirs() }
            val configFile = File(runtimeDir, "$accountId.conf")
            configFile.writeText(configText)
            val healthPort = freePort()
            val process = try {
                ProcessBuilder(
                    binary.absolutePath,
                    "-c", configFile.absolutePath,
                    "-i", "127.0.0.1:$healthPort",
                )
                    .redirectInput(ProcessBuilder.Redirect.from(File("/dev/null")))
                    .redirectOutput(ProcessBuilder.Redirect.to(File("/dev/null")))
                    .redirectError(ProcessBuilder.Redirect.to(File("/dev/null")))
                    .apply {
                        environment()["GOMEMLIMIT"] = "32MiB"
                        environment()["GOGC"] = "50"
                    }
                    .start()
            } catch (e: Exception) {
                configFile.delete()
                throw IllegalStateException("Tidak bisa menjalankan mesin VPN: ${e.message}")
            }
            val tunnel = Tunnel(process, socksPort, configFile)
            val deadline = System.currentTimeMillis() + 25_000
            while (true) {
                if (tunnel.processExited()) {
                    tunnel.stop()
                    throw IllegalStateException(
                        "Mesin VPN berhenti langsung. Konfigurasi .conf mungkin tidak diterima server, atau jaringan ini memblokir UDP."
                    )
                }
                if (healthReady(healthPort)) return tunnel
                if (System.currentTimeMillis() > deadline) {
                    tunnel.stop()
                    throw IllegalStateException(
                        "Tunnel VPN tidak kunjung tersambung dalam 25 detik. Cek apakah jaringan ini mengizinkan UDP, atau coba lokasi/port lain dari provider."
                    )
                }
                Thread.sleep(300)
            }
        }

        private fun healthReady(port: Int): Boolean = try {
            val conn = URL("http://127.0.0.1:$port/readyz").openConnection() as HttpURLConnection
            conn.connectTimeout = 800
            conn.readTimeout = 800
            conn.requestMethod = "GET"
            val ok = conn.responseCode == 200
            conn.disconnect()
            ok
        } catch (_: Exception) {
            false
        }

        private val IP_ENDPOINTS = listOf(
            "https://api.ipify.org",
            "https://api64.ipify.org",
            "https://icanhazip.com",
        )

        /**
         * Public IP seen directly (socksPort null) or through the
         * tunnel SOCKS5. Blocking: background thread only.
         */
        fun probeIp(socksPort: Int?): String {
            var lastError = ""
            for (endpoint in IP_ENDPOINTS) {
                try {
                    val url = URL(endpoint)
                    val conn = if (socksPort != null) {
                        val proxy = Proxy(
                            Proxy.Type.SOCKS,
                            InetSocketAddress("127.0.0.1", socksPort),
                        )
                        url.openConnection(proxy) as HttpURLConnection
                    } else {
                        url.openConnection() as HttpURLConnection
                    }
                    conn.connectTimeout = 5_000
                    conn.readTimeout = 6_000
                    conn.setRequestProperty("User-Agent", "ZDeck/0.1")
                    val body = conn.inputStream.bufferedReader().use { it.readText() }.trim()
                    conn.disconnect()
                    // Validate it parses as an IP literal.
                    InetAddress.getByName(body)
                    if (body.matches(Regex("[0-9a-fA-F.:]+"))) return body
                    lastError = "$endpoint membalas sesuatu yang bukan alamat IP."
                } catch (e: Exception) {
                    lastError = e.message ?: e.javaClass.simpleName
                }
            }
            throw IllegalStateException("Tidak bisa mengecek IP publik ($lastError).")
        }
    }
}
