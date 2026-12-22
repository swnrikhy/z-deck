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
        val listenPort: Int?,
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
        var interfaceCount = 0
        var peerCount = 0
        for (rawLine in text.removePrefix("\uFEFF").lines()) {
            // Strip trailing comments the way provider files use them.
            var line = rawLine.trim()
            if (line.isEmpty() || line.startsWith("#") || line.startsWith(";")) continue
            if (line.startsWith("[")) {
                section = line.trim('[', ']').trim().lowercase()
                when (section) {
                    "interface" -> interfaceCount++
                    "peer" -> peerCount++
                    else -> fail(
                        "Bagian [$section] tidak dikenal. Config WireGuard hanya " +
                            "[Interface] dan [Peer]."
                    )
                }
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
            // Script/routing hooks from a file are never honoured.
            if (key in setOf("preup", "postup", "predown", "postdown", "table", "saveconfig")) {
                fail(
                    "Baris \"$key\" ditolak demi keamanan " +
                        "(perintah script/routing tidak boleh ditanam dari file)."
                )
            }
            // AmneziaWG obfuscation is a different protocol flavour;
            // say so plainly instead of failing mysteriously later.
            if (key in setOf("jc", "jmin", "jmax", "s1", "s2", "h1", "h2", "h3", "h4")) {
                fail(
                    "Ini config AmneziaWG, bukan WireGuard biasa, jadi tidak didukung. " +
                        "Minta/download config WireGuard biasa dari provider."
                )
            }
            // A file must not decide which apps enter the tunnel:
            // IncludedApplications is injected by the app itself.
            if (key in setOf("includedapplications", "excludedapplications")) continue
            when (section) {
                "interface" -> {
                    if (key !in setOf("privatekey", "address", "dns", "mtu", "listenport")) {
                        fail("Kunci \"$key\" di [Interface] tidak dikenal/ditolak.")
                    }
                    if (iface.put(key, value) != null) {
                        fail("Kunci \"$key\" muncul dua kali di [Interface].")
                    }
                }
                "peer" -> {
                    if (key !in setOf(
                            "publickey", "presharedkey", "allowedips",
                            "endpoint", "persistentkeepalive",
                        )
                    ) {
                        fail("Kunci \"$key\" di [Peer] tidak dikenal/ditolak.")
                    }
                    if (peer.put(key, value) != null) {
                        fail("Kunci \"$key\" muncul dua kali di [Peer].")
                    }
                }
                else -> fail("Baris di luar [Interface]/[Peer] tidak terbaca.")
            }
        }
        if (interfaceCount != 1) {
            fail("File .conf harus punya tepat satu bagian [Interface].")
        }
        if (peerCount != 1) {
            fail("File .conf harus punya tepat satu bagian [Peer] (satu profil, satu lokasi).")
        }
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
            mtu = iface["mtu"]?.let {
                val n = it.toIntOrNull()
                if (n == null || n !in 576..9000) fail("MTU harus angka 576-9000.")
                n
            },
            listenPort = iface["listenport"]?.let {
                val n = it.toIntOrNull()
                if (n == null || n !in 0..65535) fail("ListenPort harus angka 0-65535.")
                n
            },
            publicKey = checkKey(publicKey, "PublicKey"),
            presharedKey = peer["presharedkey"]?.let { checkKey(it, "PresharedKey") },
            allowedIps = allowed,
            endpoint = checkEndpoint(endpoint),
            keepalive = peer["persistentkeepalive"]?.let {
                val n = it.toIntOrNull()
                if (n == null || n !in 0..65535) {
                    fail("PersistentKeepalive harus angka 0-65535.")
                }
                n
            } ?: 25,
        )
    }

    private fun interfaceLines(c: Conf): List<String> {
        val lines = mutableListOf("[Interface]")
        lines += "Address = ${c.address.joinToString(", ")}"
        lines += "PrivateKey = ${c.privateKey}"
        if (c.dns.isNotEmpty()) lines += "DNS = ${c.dns.joinToString(", ")}"
        c.mtu?.let { lines += "MTU = $it" }
        c.listenPort?.let { lines += "ListenPort = $it" }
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

    private fun isIpLiteral(value: String): Boolean {
        val v = value.trim()
        if (v.matches(Regex("\\d{1,3}(\\.\\d{1,3}){3}"))) {
            return v.split('.').all { it.toInt() <= 255 }
        }
        return v.contains(':') && v.matches(Regex("[0-9a-fA-F:]+"))
    }

    /**
     * Runtime config for the official WireGuard GoBackend.
     *
     * IncludedApplications is always injected here with this app's
     * own package, whatever the imported file carried (the parser
     * strips those keys), so only Z Deck traffic enters the tunnel.
     * DNS entries that are hostnames are dropped (the engine wants
     * IP literals); with no usable DNS a public resolver is used
     * through the tunnel instead of leaking queries outside it.
     * Contains the private key: hand to Config.parse only, never
     * show, log, or store this text.
     */
    fun runtimeConf(c: Conf, ownPackage: String): String {
        require(
            ownPackage.matches(
                Regex("^[a-zA-Z][a-zA-Z0-9_]*(\\.[a-zA-Z][a-zA-Z0-9_]*)+$")
            )
        ) { "Nama package tidak valid." }
        val dns = c.dns.filter { isIpLiteral(it) }
            .ifEmpty { listOf("1.1.1.1", "8.8.8.8") }
        val lines = mutableListOf("[Interface]")
        lines += "PrivateKey = ${c.privateKey}"
        lines += "Address = ${c.address.joinToString(", ")}"
        lines += "DNS = ${dns.joinToString(", ")}"
        c.mtu?.let { lines += "MTU = $it" }
        c.listenPort?.let { lines += "ListenPort = $it" }
        lines += "IncludedApplications = $ownPackage"
        lines += ""
        lines += peerLines(c)
        lines += ""
        return lines.joinToString("\n")
    }
}
