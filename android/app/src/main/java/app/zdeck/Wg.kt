package app.zdeck

import android.util.Base64

/**
 * WireGuard .conf handling, ported from the macOS app's wg.rs.
 * Only whitelisted keys survive; the stored config is a canonical
 * rebuild, never the raw uploaded text, so comments or stray content
 * cannot persist. Contains the private key: store in app-private
 * storage only, never log, never show in the UI.
 */
object Wg {

    class WgError(message: String) : Exception(message)

    data class Conf(
        val privateKey: String,
        val address: List<String>,
        val dns: List<String>,
        val mtu: Int?,
        val publicKey: String,
        val presharedKey: String?,
        val allowedIps: List<String>,
        val endpoint: String,
        val keepalive: Int,
    )

    private fun fail(message: String): Nothing = throw WgError(message)

    private fun checkKey(value: String, what: String): String {
        val v = value.trim()
        val decoded = try {
            Base64.decode(v, Base64.DEFAULT)
        } catch (e: IllegalArgumentException) {
            fail("$what tidak valid (harus base64 44 karakter, 32 byte). Pastikan file .conf utuh dan tidak diubah.")
        }
        if (v.length != 44 || decoded.size != 32) {
            fail("$what tidak valid (harus base64 44 karakter, 32 byte). Pastikan file .conf utuh dan tidak diubah.")
        }
        return v
    }

    private fun splitList(value: String): List<String> =
        value.split(',').map { it.trim() }.filter { it.isNotEmpty() }

    private fun checkEndpoint(value: String): String {
        val v = value.trim()
        val host: String
        val portText: String
        if (v.startsWith("[")) {
            val close = v.indexOf(']')
            if (close < 0 || close + 1 >= v.length || v[close + 1] != ':') {
                fail("Endpoint IPv6 harus berbentuk [alamat]:port.")
            }
            host = v.substring(1, close)
            portText = v.substring(close + 2)
        } else {
            val idx = v.lastIndexOf(':')
            if (idx <= 0) fail("Endpoint harus berbentuk host:port (contoh: nl-ams.example.com:51820).")
            host = v.substring(0, idx)
            portText = v.substring(idx + 1)
        }
        if (host.isEmpty() || host.any { it.isWhitespace() }) {
            fail("Host Endpoint tidak valid.")
        }
        val port = portText.toIntOrNull() ?: fail("Port Endpoint bukan angka.")
        if (port !in 1..65535) fail("Port Endpoint di luar 1-65535.")
        return v
    }

    fun parse(text: String): Conf {
        var section = ""
        val iface = mutableMapOf<String, String>()
        val peer = mutableMapOf<String, String>()
        var sawInterface = false
        var sawPeer = false
        for (rawLine in text.removePrefix("\uFEFF").lines()) {
            // Strip trailing comments the way provider files use them.
            var line = rawLine.trim()
            if (line.isEmpty() || line.startsWith("#") || line.startsWith(";")) continue
            if (line.startsWith("[")) {
                section = line.trim('[', ']').trim().lowercase()
                if (section == "interface") sawInterface = true
                if (section == "peer") sawPeer = true
                continue
            }
            val eq = line.indexOf('=')
            if (eq < 0) continue
            val key = line.substring(0, eq).trim().lowercase()
            var value = line.substring(eq + 1).trim()
            // Inline comment after value (keys/addresses never contain # or ;).
            val hash = value.indexOf(" #")
            if (hash >= 0) value = value.substring(0, hash).trim()
            val semi = value.indexOf(" ;")
            if (semi >= 0) value = value.substring(0, semi).trim()
            when (section) {
                "interface" -> if (key in setOf("privatekey", "address", "dns", "mtu")) iface[key] = value
                "peer" -> if (key in setOf("publickey", "presharedkey", "allowedips", "endpoint", "persistentkeepalive")) peer[key] = value
            }
        }
        if (!sawInterface) fail("File .conf tidak punya bagian [Interface].")
        if (!sawPeer) fail("File .conf tidak punya bagian [Peer].")
        val privateKey = iface["privatekey"] ?: fail("[Interface] tidak punya PrivateKey.")
        val address = splitList(iface["address"] ?: fail("[Interface] tidak punya Address."))
        if (address.isEmpty()) fail("[Interface] tidak punya Address.")
        val publicKey = peer["publickey"] ?: fail("[Peer] tidak punya PublicKey.")
        val endpoint = peer["endpoint"] ?: fail("[Peer] tidak punya Endpoint (alamat server VPN).")
        val allowed = splitList(peer["allowedips"] ?: fail("[Peer] tidak punya AllowedIPs."))
        if (allowed.isEmpty()) fail("[Peer] tidak punya AllowedIPs.")
        return Conf(
            privateKey = checkKey(privateKey, "PrivateKey"),
            address = address,
            dns = splitList(iface["dns"] ?: ""),
            mtu = iface["mtu"]?.toIntOrNull(),
            publicKey = checkKey(publicKey, "PublicKey"),
            presharedKey = peer["presharedkey"]?.let { checkKey(it, "PresharedKey") },
            allowedIps = allowed,
            endpoint = checkEndpoint(endpoint),
            keepalive = peer["persistentkeepalive"]?.toIntOrNull() ?: 25,
        )
    }

    private fun interfaceLines(c: Conf): List<String> {
        val lines = mutableListOf("[Interface]")
        lines += "Address = ${c.address.joinToString(", ")}"
        lines += "PrivateKey = ${c.privateKey}"
        if (c.dns.isNotEmpty()) lines += "DNS = ${c.dns.joinToString(", ")}"
        c.mtu?.let { lines += "MTU = $it" }
        return lines
    }

    private fun peerLines(c: Conf): List<String> {
        val lines = mutableListOf("[Peer]")
        lines += "PublicKey = ${c.publicKey}"
        c.presharedKey?.let { lines += "PresharedKey = $it" }
        lines += "AllowedIPs = ${c.allowedIps.joinToString(", ")}"
        lines += "Endpoint = ${c.endpoint}"
        lines += "PersistentKeepalive = ${c.keepalive}"
        return lines
    }

    /** Sanitized canonical config stored in the vault. */
    fun canonicalConf(c: Conf): String =
        (interfaceLines(c) + "" + peerLines(c) + "").joinToString("\n")

    /**
     * wireproxy config: userspace WireGuard exposed as a SOCKS5 proxy
     * on localhost only. CheckAlive feeds the /readyz health endpoint,
     * which reports ready only after a real pong through the tunnel.
     */
    fun wireproxyConf(c: Conf, socksPort: Int): String {
        require(socksPort in 1..65535) { "Port SOCKS5 lokal tidak valid." }
        val lines = interfaceLines(c).toMutableList()
        lines += "CheckAlive = 1.1.1.1"
        lines += "CheckAliveInterval = 15"
        lines += ""
        lines += peerLines(c)
        lines += ""
        lines += "[Socks5]"
        lines += "BindAddress = 127.0.0.1:$socksPort"
        lines += ""
        return lines.joinToString("\n")
    }
}
