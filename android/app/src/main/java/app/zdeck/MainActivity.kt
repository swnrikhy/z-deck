package app.zdeck

import android.annotation.SuppressLint
import android.app.Activity
import android.app.AlertDialog
import android.content.Intent
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.net.Uri
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.webkit.CookieManager
import android.webkit.ValueCallback
import android.webkit.WebChromeClient
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.Button
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast
import androidx.webkit.ProfileStore
import androidx.webkit.ProxyConfig
import androidx.webkit.ProxyController
import androidx.webkit.WebViewCompat
import androidx.webkit.WebViewFeature
import org.json.JSONArray
import org.json.JSONObject
import java.io.ByteArrayInputStream
import java.io.File
import java.util.UUID
import java.util.concurrent.Executors

/**
 * Z Deck Android: many Muse accounts in one app. The real muse.ai
 * page of the open account is shown inside the app (owner decision
 * 2026-12-22: native page in-app, NOT a recreated custom chat).
 * Top bar (hamburger, active account name, VPN status) + sidebar
 * account list switch accounts without re-login; bottom navigation
 * bar; one central settings panel; no group chat, no group-chat
 * button. (Layout per owner screenshot, 2026-12-22.)
 *
 * Isolation: each account owns an AndroidX WebView profile
 * (MULTI_PROFILE) — cookies/storage/cache fully separate. If the
 * phone's WebView lacks MULTI_PROFILE the app refuses to open
 * accounts rather than mixing sessions.
 *
 * VPN follows the open account (Android WebView proxying is
 * process-wide, one system VPN): only the open account's engine
 * exists, its wireproxy tunnel starts before the page loads and
 * stops on switch. Fail-closed: WireGuard mode opens only after the
 * tunnel health check passes AND the exit IP differs from the direct
 * IP. Never fall back to the real IP.
 */
class MainActivity : Activity() {

    data class Account(
        val id: String,
        var name: String,
        var route: String, // "direct" | "wireguard"
        var country: String,
        var sleeping: Boolean,
    )

    private val bg = Color.parseColor("#0E141C")
    private val surface = Color.parseColor("#141B23")
    private val surface2 = Color.parseColor("#1C2531")
    private val border = Color.parseColor("#2A3648")
    private val textMain = Color.parseColor("#EDF1F6")
    private val textDim = Color.parseColor("#94A3B5")
    private val accent = Color.parseColor("#2563EB")
    private val warn = Color.parseColor("#FCD34D")
    private val danger = Color.parseColor("#FB7185")
    private val green = Color.parseColor("#4ADE80")

    private val mainHandler = Handler(Looper.getMainLooper())
    private val io = Executors.newSingleThreadExecutor()

    private var accounts = mutableListOf<Account>()
    private var activeId: String? = null
    private var engine: WebView? = null
    private var tunnel: Tunnel? = null
    private var routeProven = false
    private var directIp: String? = null
    private var exitIp: String? = null
    private var generation = 0

    private lateinit var nameView: TextView
    private lateinit var vpnView: TextView
    private lateinit var sidebarScrim: View
    private lateinit var sidebarPanel: LinearLayout
    private lateinit var sidebarList: LinearLayout
    private lateinit var engineContainer: FrameLayout
    private lateinit var overlay: LinearLayout
    private lateinit var overlayText: TextView
    private lateinit var overlayBtn: Button

    private var filePathCallback: ValueCallback<Array<Uri>>? = null
    private var pendingImportAccountId: String? = null
    private var settingsDialog: AlertDialog? = null

    companion object {
        const val REQ_FILE_CHOOSER = 41
        const val REQ_IMPORT_CONF = 42
        val PIXEL_HOSTS = listOf("fbthirdpartypixel.com", "connect.facebook.net")
        val IN_APP_SUFFIXES = listOf(
            "muse.ai",
            "google.com", "gstatic.com", "googleusercontent.com", "googleapis.com",
            "facebook.com", "fbcdn.net", "meta.com", "instagram.com",
            "apple.com", "icloud.com",
            "microsoft.com", "microsoftonline.com", "live.com", "windows.net",
        )
    }

    // ---------- storage ----------

    private fun accountsFile() = File(filesDir, "accounts.json")
    private fun vaultFile(id: String) = File(File(filesDir, "vault").apply { mkdirs() }, "$id.conf")

    private fun loadAccounts() {
        val f = accountsFile()
        if (f.exists()) {
            try {
                val arr = JSONArray(f.readText())
                accounts = MutableList(arr.length()) { i ->
                    val o = arr.getJSONObject(i)
                    Account(
                        o.getString("id"),
                        o.optString("name", "Akun"),
                        o.optString("route", "direct"),
                        o.optString("country", ""),
                        o.optBoolean("sleeping", false),
                    )
                }
            } catch (_: Exception) {
                accounts = mutableListOf()
            }
        }
        if (accounts.isEmpty()) {
            accounts = mutableListOf(
                Account(UUID.randomUUID().toString(), "Zoe", "wireguard", "Singapura", false),
                Account(UUID.randomUUID().toString(), "Luca", "wireguard", "Amerika", false),
                Account(UUID.randomUUID().toString(), "Lay", "direct", "", false),
            )
            saveAccounts()
        }
    }

    private fun saveAccounts() {
        val arr = JSONArray()
        for (a in accounts) {
            arr.put(
                JSONObject()
                    .put("id", a.id).put("name", a.name).put("route", a.route)
                    .put("country", a.country).put("sleeping", a.sleeping)
            )
        }
        accountsFile().writeText(arr.toString())
    }

    private fun active(): Account? = accounts.firstOrNull { it.id == activeId }

    // ---------- UI helpers ----------

    private fun dp(v: Int): Int = (v * resources.displayMetrics.density).toInt()

    private fun rounded(fill: Int, stroke: Int? = null, radius: Int = 12): GradientDrawable =
        GradientDrawable().apply {
            setColor(fill)
            cornerRadius = dp(radius).toFloat()
            if (stroke != null) setStroke(dp(1), stroke)
        }

    private fun label(text: String, size: Float = 14f, color: Int = textMain, bold: Boolean = false): TextView =
        TextView(this).apply {
            this.text = text
            textSize = size
            setTextColor(color)
            if (bold) setTypeface(typeface, Typeface.BOLD)
        }

    private fun smallButton(text: String, fill: Int = surface2): Button =
        Button(this).apply {
            this.text = text
            textSize = 13f
            setTextColor(textMain)
            background = rounded(fill, border, 10)
            setPadding(dp(12), dp(6), dp(12), dp(6))
            minHeight = dp(40)
        }

    // ---------- lifecycle ----------

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        loadAccounts()
        buildUi()
        val first = accounts.firstOrNull { !it.sleeping } ?: accounts.firstOrNull()
        if (first != null) openAccount(first.id)
        mainHandler.postDelayed(object : Runnable {
            override fun run() {
                val t = tunnel
                if (t != null && t.processExited() && routeProven) {
                    blockActive("Tunnel VPN mati. Akun dihentikan supaya IP asli tidak bocor.")
                }
                mainHandler.postDelayed(this, 5_000)
            }
        }, 5_000)
    }

    override fun onDestroy() {
        generation++
        tunnel?.stop()
        engine?.destroy()
        super.onDestroy()
    }

    @Deprecated("Deprecated in Java")
    override fun onBackPressed() {
        if (::sidebarScrim.isInitialized && sidebarScrim.visibility == View.VISIBLE) {
            closeSidebar()
            return
        }
        // Close a popup overlay first, then page history.
        if (engineContainer.childCount > 1) {
            val top = engineContainer.getChildAt(engineContainer.childCount - 1)
            engineContainer.removeView(top)
            return
        }
        val wv = engine
        if (wv != null && wv.canGoBack()) {
            wv.goBack()
            return
        }
        @Suppress("DEPRECATION")
        super.onBackPressed()
    }

    private fun buildUi() {
        val root = FrameLayout(this).apply { setBackgroundColor(bg) }
        val column = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(bg)
        }
        root.addView(
            column,
            FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            ),
        )

        // Top bar: hamburger | active account name | VPN status.
        val topBar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setBackgroundColor(surface)
            setPadding(dp(8), dp(10), dp(16), dp(10))
        }
        topBar.addView(
            TextView(this).apply {
                text = "\u2630"
                textSize = 22f
                setTextColor(textMain)
                gravity = Gravity.CENTER
                setPadding(dp(10), dp(2), dp(12), dp(2))
                setOnClickListener { openSidebar() }
            },
        )
        nameView = label("Z Deck", 18f, textMain, true)
        topBar.addView(nameView)
        topBar.addView(View(this), LinearLayout.LayoutParams(0, 1, 1f))
        vpnView = label("", 13f, textDim, true)
        topBar.addView(vpnView)
        column.addView(topBar)

        val stage = FrameLayout(this).apply {
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f,
            )
        }
        engineContainer = FrameLayout(this).apply { setBackgroundColor(Color.WHITE) }
        stage.addView(
            engineContainer,
            FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            ),
        )
        overlay = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER
            setBackgroundColor(bg)
            setPadding(dp(28), dp(28), dp(28), dp(28))
            visibility = View.GONE
        }
        overlayText = label("", 15f, textMain).apply { gravity = Gravity.CENTER }
        overlay.addView(overlayText)
        overlayBtn = smallButton("Coba lagi", accent).apply {
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply { topMargin = dp(18) }
        }
        overlay.addView(overlayBtn)
        stage.addView(
            overlay,
            FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            ),
        )
        column.addView(stage)

        // Bottom navigation: back, forward, reload, home.
        val bottomBar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setBackgroundColor(surface)
            setPadding(dp(8), dp(8), dp(8), dp(8))
        }
        fun navButton(text: String, action: () -> Unit): Button =
            smallButton(text).apply {
                layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
                    .apply { leftMargin = dp(4); rightMargin = dp(4) }
                setOnClickListener { action() }
            }
        bottomBar.addView(navButton("<") { if (engine?.canGoBack() == true) engine?.goBack() })
        bottomBar.addView(navButton(">") { if (engine?.canGoForward() == true) engine?.goForward() })
        bottomBar.addView(navButton("Muat ulang") { engine?.reload() })
        bottomBar.addView(navButton("Beranda") { engine?.loadUrl("https://muse.ai/") })
        column.addView(bottomBar)

        // Sidebar drawer: scrim + account list panel.
        sidebarScrim = View(this).apply {
            setBackgroundColor(Color.parseColor("#99000000"))
            visibility = View.GONE
            setOnClickListener { closeSidebar() }
        }
        root.addView(
            sidebarScrim,
            FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            ),
        )
        sidebarPanel = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(surface)
            setPadding(dp(16), dp(20), dp(16), dp(16))
            visibility = View.GONE
        }
        sidebarPanel.addView(label("Akun", 18f, textMain, true).apply {
            setPadding(0, 0, 0, dp(12))
        })
        sidebarList = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        sidebarPanel.addView(
            ScrollView(this).apply {
                layoutParams = LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f,
                )
                addView(sidebarList)
            },
        )
        sidebarPanel.addView(smallButton("+ Tambah akun").apply {
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply { topMargin = dp(12) }
            setOnClickListener { closeSidebar(); promptAddAccount() }
        })
        sidebarPanel.addView(smallButton("Pengaturan").apply {
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply { topMargin = dp(8) }
            setOnClickListener { closeSidebar(); showSettings() }
        })
        root.addView(
            sidebarPanel,
            FrameLayout.LayoutParams(dp(280), ViewGroup.LayoutParams.MATCH_PARENT),
        )

        setContentView(root)
        renderAccounts()
    }

    private fun openSidebar() {
        renderAccounts()
        sidebarScrim.visibility = View.VISIBLE
        sidebarPanel.visibility = View.VISIBLE
        sidebarPanel.bringToFront()
    }

    private fun closeSidebar() {
        sidebarScrim.visibility = View.GONE
        sidebarPanel.visibility = View.GONE
    }

    private fun showOverlay(text: String, buttonText: String?, action: (() -> Unit)?) {
        overlayText.text = text
        if (buttonText != null && action != null) {
            overlayBtn.text = buttonText
            overlayBtn.visibility = View.VISIBLE
            overlayBtn.setOnClickListener { action() }
        } else {
            overlayBtn.visibility = View.GONE
        }
        overlay.visibility = View.VISIBLE
        overlay.bringToFront()
    }

    private fun hideOverlay() {
        overlay.visibility = View.GONE
    }

    private fun routeBadge(a: Account): String = when {
        a.sleeping -> "Tidur"
        a.route == "wireguard" -> "VPN ${a.country.ifBlank { "WireGuard" }}"
        else -> "Langsung"
    }

    private fun renderAccounts() {
        nameView.text = active()?.name ?: "Z Deck"
        if (!::sidebarList.isInitialized) return
        sidebarList.removeAllViews()
        for (a in accounts) {
            val selected = a.id == activeId
            val row = LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                background = rounded(
                    if (selected) Color.parseColor("#16233A") else surface2,
                    if (selected) accent else border, 12,
                )
                setPadding(dp(14), dp(10), dp(14), dp(10))
                layoutParams = LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                ).apply { bottomMargin = dp(8) }
                setOnClickListener {
                    closeSidebar()
                    if (a.id != activeId) openAccount(a.id)
                }
            }
            row.addView(label(a.name, 16f, textMain, true))
            row.addView(
                label(
                    routeBadge(a), 12f,
                    if (a.route == "wireguard" && !a.sleeping) warn else textDim,
                ),
            )
            sidebarList.addView(row)
        }
    }

    /** Short VPN status at the right of the top bar. */
    private fun setStatus(text: String, color: Int = textDim) {
        val a = active()
        nameView.text = a?.name ?: "Z Deck"
        val lower = text.lowercase()
        val (short, shortColor) = when {
            "tidur" in lower -> "\u25CF Tidur" to warn
            "menyambungkan" in lower -> "\u25CF VPN menyambung\u2026" to warn
            color == danger || "gagal" in lower || "ditahan" in lower ||
                "dihentikan" in lower || "belum diimpor" in lower ->
                "\u25CF Terblokir" to danger
            a?.route == "wireguard" && routeProven ->
                "\u25CF VPN terhubung" to green
            a?.route == "wireguard" -> "\u25CF VPN" to warn
            else -> "\u25CF Langsung" to green
        }
        vpnView.text = short
        vpnView.setTextColor(shortColor)
    }

    private fun statusForActive(): String {
        val a = active() ?: return ""
        return if (a.route == "wireguard") {
            "${a.name} • VPN ${a.country} tersambung" + (exitIp?.let { " • IP keluar $it" } ?: "")
        } else {
            "${a.name} • langsung"
        }
    }

    // ---------- account opening / routing ----------

    private fun multiProfileSupported(): Boolean =
        WebViewFeature.isFeatureSupported(WebViewFeature.MULTI_PROFILE)

    private fun openAccount(id: String) {
        val account = accounts.firstOrNull { it.id == id } ?: return
        val gen = ++generation
        activeId = id
        routeProven = false
        exitIp = null
        teardownEngine()
        renderAccounts()

        if (account.sleeping) {
            setStatus("${account.name} lagi tidur.", warn)
            showOverlay("${account.name} lagi tidur.\nSesi loginnya tetap tersimpan di profilnya sendiri.", "Bangunkan") {
                account.sleeping = false
                saveAccounts()
                openAccount(account.id)
            }
            return
        }

        if (!multiProfileSupported()) {
            setStatus("Isolasi sesi tidak tersedia di WebView HP ini.", danger)
            showOverlay(
                "WebView HP ini tidak mendukung profil terpisah per akun, jadi Z Deck menolak membuka akun daripada mencampur sesi.\n\nUpdate Android System WebView, lalu coba lagi.",
                "Coba lagi",
            ) { openAccount(account.id) }
            return
        }

        if (account.route != "wireguard") {
            hideOverlay()
            setStatus("Membuka ${account.name} (langsung)…")
            clearProxy {
                if (gen != generation) return@clearProxy
                routeProven = true
                createEngine(account)
            }
            return
        }

        // WireGuard: fail-closed until tunnel + exit IP are proven.
        val confFile = vaultFile(account.id)
        if (!confFile.exists()) {
            setStatus("${account.name} mode VPN tapi file .conf belum diimpor.", warn)
            showOverlay(
                "${account.name} mode VPN, tapi file .conf belum diimpor.\nAkun ditahan dan tidak dibuka lewat IP asli.",
                "Buka Pengaturan",
            ) { showSettings() }
            return
        }
        setStatus("Menyambungkan VPN ${account.country} buat ${account.name}…", warn)
        showOverlay("Menyambungkan VPN ${account.country}…\nAkun ditahan sampai rute terbukti, tidak dibuka lewat IP asli.", null, null)
        io.execute {
            try {
                val direct = try {
                    Tunnel.probeIp(null)
                } catch (_: Exception) {
                    null
                }
                val parsed = Wg.parse(confFile.readText())
                val socksPort = Tunnel.freePort()
                val t = Tunnel.start(
                    this, account.id,
                    Wg.wireproxyConf(parsed, socksPort), socksPort,
                )
                val exit = Tunnel.probeIp(socksPort)
                if (direct != null && direct == exit) {
                    t.stop()
                    throw IllegalStateException("IP keluar VPN sama dengan IP langsung ($exit), rute tidak terbukti. Akun ditahan.")
                }
                mainHandler.post {
                    if (gen != generation) {
                        t.stop()
                        return@post
                    }
                    tunnel = t
                    directIp = direct
                    exitIp = exit
                    setProxy(socksPort) {
                        if (gen != generation) return@setProxy
                        routeProven = true
                        hideOverlay()
                        setStatus(statusForActive())
                        createEngine(account)
                    }
                }
            } catch (e: Exception) {
                mainHandler.post {
                    if (gen != generation) return@post
                    setStatus("VPN gagal: ${e.message}", danger)
                    showOverlay(
                        "VPN gagal tersambung, akun ditahan dan tidak dibuka lewat IP asli.\n\n${e.message}",
                        "Coba lagi",
                    ) { openAccount(account.id) }
                }
            }
        }
    }

    private fun blockActive(reason: String) {
        generation++
        routeProven = false
        teardownEngine()
        setStatus(reason, danger)
        val id = activeId
        showOverlay(reason, "Coba lagi") { if (id != null) openAccount(id) }
    }

    private fun teardownEngine() {
        tunnel?.stop()
        tunnel = null
        engine?.let {
            (it.parent as? ViewGroup)?.removeView(it)
            it.stopLoading()
            it.destroy()
        }
        engine = null
        for (i in engineContainer.childCount - 1 downTo 0) {
            engineContainer.removeViewAt(i)
        }
    }

    private fun setProxy(socksPort: Int, done: () -> Unit) {
        if (!WebViewFeature.isFeatureSupported(WebViewFeature.PROXY_OVERRIDE)) {
            blockActive("WebView HP ini tidak mendukung proxy per aplikasi, VPN tidak bisa dipakai. Akun ditahan.")
            return
        }
        val config = ProxyConfig.Builder()
            .addProxyRule("socks5://127.0.0.1:$socksPort")
            .build()
        ProxyController.getInstance().setProxyOverride(config, { it.run() }) { done() }
    }

    private fun clearProxy(done: () -> Unit) {
        if (!WebViewFeature.isFeatureSupported(WebViewFeature.PROXY_OVERRIDE)) {
            done()
            return
        }
        ProxyController.getInstance().clearProxyOverride({ it.run() }) { done() }
    }

    // ---------- engine WebView (real muse.ai page) ----------

    private fun profileName(accountId: String): String =
        "zdeck" + accountId.replace("-", "")

    @SuppressLint("SetJavaScriptEnabled")
    private fun makeWebView(account: Account): WebView {
        val wv = WebView(this)
        // Isolated profile per account, set before any content loads.
        ProfileStore.getInstance().getOrCreateProfile(profileName(account.id))
        WebViewCompat.setProfile(wv, profileName(account.id))
        wv.settings.apply {
            javaScriptEnabled = true
            domStorageEnabled = true
            mediaPlaybackRequiresUserGesture = false
            setSupportMultipleWindows(true)
            javaScriptCanOpenWindowsAutomatically = true
            mixedContentMode = WebSettings.MIXED_CONTENT_NEVER_ALLOW
            // Default user agent on purpose: no spoofing to bypass
            // Google's embedded-WebView sign-in rules.
        }
        CookieManager.getInstance().setAcceptThirdPartyCookies(wv, true)
        wv.webViewClient = EngineClient(account.id)
        wv.webChromeClient = EngineChrome(account)
        return wv
    }

    private fun createEngine(account: Account) {
        val wv = makeWebView(account)
        engine = wv
        engineContainer.addView(
            wv,
            FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            ),
        )
        if (account.route != "wireguard") {
            setStatus("${account.name} • langsung • memuat Muse…")
        }
        wv.loadUrl("https://muse.ai/")
    }

    // ---------- navigation policy ----------

    private fun hostMatches(host: String, suffixes: List<String>): Boolean =
        suffixes.any { host == it || host.endsWith(".$it") }

    private inner class EngineClient(private val accountId: String) : WebViewClient() {
        override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean {
            val uri = request.url
            val scheme = uri.scheme?.lowercase() ?: return true
            val host = uri.host?.lowercase() ?: ""
            if (hostMatches(host, PIXEL_HOSTS)) return true // denied silently
            return when (scheme) {
                "http", "https" -> {
                    if (hostMatches(host, IN_APP_SUFFIXES)) {
                        false
                    } else {
                        try {
                            startActivity(Intent(Intent.ACTION_VIEW, uri))
                        } catch (_: Exception) {
                        }
                        true
                    }
                }
                "mailto", "tel", "sms" -> {
                    try {
                        startActivity(Intent(Intent.ACTION_VIEW, uri))
                    } catch (_: Exception) {
                    }
                    true
                }
                else -> true
            }
        }

        override fun shouldInterceptRequest(
            view: WebView,
            request: WebResourceRequest,
        ): WebResourceResponse? {
            val host = request.url.host?.lowercase() ?: return null
            if (hostMatches(host, PIXEL_HOSTS)) {
                return WebResourceResponse(
                    "text/plain", "utf-8", ByteArrayInputStream(ByteArray(0)),
                )
            }
            return null
        }

        override fun onPageFinished(view: WebView, url: String?) {
            super.onPageFinished(view, url)
            if (accountId != activeId) return
            val host = try {
                Uri.parse(url).host?.lowercase() ?: ""
            } catch (_: Exception) {
                ""
            }
            if (host == "muse.ai" || host.endsWith(".muse.ai")) {
                setStatus(statusForActive() + " • siap")
            }
        }
    }

    private inner class EngineChrome(private val account: Account) : WebChromeClient() {
        override fun onCreateWindow(
            view: WebView,
            isDialog: Boolean,
            isUserGesture: Boolean,
            resultMsg: android.os.Message?,
        ): Boolean {
            // Auth popups reuse the account's profile + route.
            val popup = makeWebView(account)
            val holder = FrameLayout(this@MainActivity).apply {
                setBackgroundColor(Color.WHITE)
            }
            holder.addView(
                popup,
                FrameLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.MATCH_PARENT,
                ),
            )
            val close = smallButton("Tutup").apply {
                setOnClickListener {
                    engineContainer.removeView(holder)
                    popup.destroy()
                }
            }
            holder.addView(
                close,
                FrameLayout.LayoutParams(
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                    Gravity.TOP or Gravity.END,
                ).apply { topMargin = dp(12); rightMargin = dp(12) },
            )
            engineContainer.addView(
                holder,
                FrameLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.MATCH_PARENT,
                ),
            )
            val transport = resultMsg?.obj as? WebView.WebViewTransport ?: return false
            transport.webView = popup
            resultMsg.sendToTarget()
            return true
        }

        override fun onShowFileChooser(
            webView: WebView,
            filePathCallback: ValueCallback<Array<Uri>>,
            fileChooserParams: FileChooserParams,
        ): Boolean {
            this@MainActivity.filePathCallback?.onReceiveValue(null)
            this@MainActivity.filePathCallback = filePathCallback
            val intent = try {
                fileChooserParams.createIntent()
            } catch (_: Exception) {
                Intent(Intent.ACTION_GET_CONTENT).apply {
                    type = "*/*"
                    addCategory(Intent.CATEGORY_OPENABLE)
                }
            }
            return try {
                @Suppress("DEPRECATION")
                startActivityForResult(intent, REQ_FILE_CHOOSER)
                true
            } catch (_: Exception) {
                this@MainActivity.filePathCallback = null
                false
            }
        }
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        @Suppress("DEPRECATION")
        super.onActivityResult(requestCode, resultCode, data)
        when (requestCode) {
            REQ_FILE_CHOOSER -> {
                val cb = filePathCallback
                filePathCallback = null
                if (cb == null) return
                if (resultCode != RESULT_OK || data == null) {
                    cb.onReceiveValue(null)
                    return
                }
                val uris = mutableListOf<Uri>()
                data.data?.let { uris.add(it) }
                data.clipData?.let { clip ->
                    for (i in 0 until clip.itemCount) clip.getItemAt(i).uri?.let { uris.add(it) }
                }
                cb.onReceiveValue(if (uris.isEmpty()) null else uris.toTypedArray())
            }
            REQ_IMPORT_CONF -> {
                val accountId = pendingImportAccountId
                pendingImportAccountId = null
                if (resultCode != RESULT_OK || data?.data == null || accountId == null) return
                importConf(accountId, data.data!!)
            }
        }
    }

    private fun importConf(accountId: String, uri: Uri) {
        io.execute {
            try {
                val text = contentResolver.openInputStream(uri)?.bufferedReader()?.use { it.readText() }
                    ?: throw IllegalStateException("File tidak bisa dibaca.")
                val parsed = Wg.parse(text)
                vaultFile(accountId).writeText(Wg.canonicalConf(parsed))
                mainHandler.post {
                    toast("File .conf tersimpan aman di aplikasi.")
                    settingsDialog?.dismiss()
                    showSettings()
                    if (accountId == activeId) active()?.let { openAccount(it.id) }
                }
            } catch (e: Exception) {
                mainHandler.post { toast("Impor gagal: ${e.message}") }
            }
        }
    }

    private fun toast(text: String) =
        Toast.makeText(this, text, Toast.LENGTH_LONG).show()

    // ---------- add account ----------

    private fun promptAddAccount() {
        val input = EditText(this).apply {
            hint = "Nama akun, contoh: Sinta"
            setTextColor(textMain)
            setHintTextColor(textDim)
        }
        AlertDialog.Builder(this)
            .setTitle("Tambah akun")
            .setMessage("Akun baru mulai dari rute Langsung dan minta login dari awal di profilnya sendiri. VPN bisa diatur di Pengaturan.")
            .setView(input)
            .setPositiveButton("Tambah") { _, _ ->
                val name = input.text.toString().trim().ifBlank { "Akun ${accounts.size + 1}" }
                val account = Account(UUID.randomUUID().toString(), name, "direct", "", false)
                accounts.add(account)
                saveAccounts()
                openAccount(account.id)
            }
            .setNegativeButton("Batal", null)
            .show()
    }

    // ---------- one central settings panel ----------

    private fun showSettings() {
        val drafts = accounts.map { it.copy() }.toMutableList()
        val container = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(16), dp(8), dp(16), dp(8))
            setBackgroundColor(bg)
        }
        container.addView(
            label(
                "Satu panel buat semua akun. Di Android rute VPN mengikuti akun yang sedang dibuka; akun lain ditahan dan tidak bocor ke IP asli.",
                12.5f, textDim,
            ).apply { setPadding(0, 0, 0, dp(12)) },
        )

        for (draft in drafts) {
            val card = LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                background = rounded(surface, border, 14)
                setPadding(dp(14), dp(12), dp(14), dp(12))
                layoutParams = LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                ).apply { bottomMargin = dp(12) }
            }
            val nameInput = EditText(this).apply {
                setText(draft.name)
                setTextColor(textMain)
                textSize = 16f
                background = rounded(surface2, border, 10)
                setPadding(dp(12), dp(8), dp(12), dp(8))
            }
            card.addView(nameInput)

            val routeRow = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                setPadding(0, dp(10), 0, 0)
            }
            val directBtn = smallButton("Langsung")
            val wgBtn = smallButton("WireGuard")
            fun paintRoute() {
                directBtn.background = rounded(if (draft.route == "direct") accent else surface2, border, 10)
                wgBtn.background = rounded(if (draft.route == "wireguard") accent else surface2, border, 10)
            }
            directBtn.setOnClickListener { draft.route = "direct"; paintRoute() }
            wgBtn.setOnClickListener { draft.route = "wireguard"; paintRoute() }
            paintRoute()
            routeRow.addView(directBtn)
            routeRow.addView(wgBtn.apply {
                layoutParams = LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                ).apply { leftMargin = dp(8) }
            })
            card.addView(routeRow)

            val countryInput = EditText(this).apply {
                setText(draft.country)
                hint = "Label negara, contoh: Singapura"
                setHintTextColor(textDim)
                setTextColor(textMain)
                background = rounded(surface2, border, 10)
                setPadding(dp(12), dp(8), dp(12), dp(8))
                layoutParams = LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                ).apply { topMargin = dp(10) }
            }
            card.addView(countryInput)

            val hasConf = vaultFile(draft.id).exists()
            card.addView(
                label(
                    if (hasConf) "File .conf: sudah terimpor (tersimpan privat di aplikasi)"
                    else "File .conf: belum ada",
                    12.5f, if (hasConf) textDim else warn,
                ).apply { setPadding(0, dp(10), 0, 0) },
            )

            val btnRow = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                setPadding(0, dp(10), 0, 0)
            }
            btnRow.addView(smallButton("Impor .conf").apply {
                setOnClickListener {
                    pendingImportAccountId = draft.id
                    val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
                        type = "*/*"
                        addCategory(Intent.CATEGORY_OPENABLE)
                    }
                    try {
                        @Suppress("DEPRECATION")
                        startActivityForResult(intent, REQ_IMPORT_CONF)
                    } catch (_: Exception) {
                        toast("Pemilih file tidak tersedia di HP ini.")
                    }
                }
            })
            btnRow.addView(smallButton("Tes IP").apply {
                layoutParams = LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                ).apply { leftMargin = dp(8) }
                setOnClickListener { testIp(draft) }
            })
            btnRow.addView(smallButton(if (draft.sleeping) "Bangunkan" else "Tidurkan").apply {
                layoutParams = LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                ).apply { leftMargin = dp(8) }
                setOnClickListener {
                    draft.sleeping = !draft.sleeping
                    text = if (draft.sleeping) "Bangunkan" else "Tidurkan"
                }
            })
            card.addView(btnRow)

            card.addView(smallButton("Hapus akun").apply {
                setTextColor(danger)
                layoutParams = LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                ).apply { topMargin = dp(10) }
                setOnClickListener {
                    AlertDialog.Builder(this@MainActivity)
                        .setTitle("Hapus ${draft.name}?")
                        .setMessage("Profil login, sesi, dan file .conf akun ini dihapus dari HP. Akun Muse-nya sendiri tidak terhapus.")
                        .setPositiveButton("Hapus") { _, _ ->
                            deleteAccount(draft.id)
                            settingsDialog?.dismiss()
                            showSettings()
                        }
                        .setNegativeButton("Batal", null)
                        .show()
                }
            })

            card.tag = arrayOf(nameInput, countryInput)
            container.addView(card)
        }

        val scroll = ScrollView(this).apply {
            setBackgroundColor(bg)
            addView(container)
        }
        val dialog = AlertDialog.Builder(this)
            .setTitle("Pengaturan")
            .setView(scroll)
            .setPositiveButton("Simpan semua") { _, _ ->
                var activeChanged = false
                for (i in drafts.indices) {
                    val draft = drafts[i]
                    val card = container.getChildAt(i + 1) as LinearLayout
                    @Suppress("UNCHECKED_CAST")
                    val inputs = card.tag as Array<EditText>
                    draft.name = inputs[0].text.toString().trim().ifBlank { draft.name }
                    draft.country = inputs[1].text.toString().trim()
                    val real = accounts.firstOrNull { it.id == draft.id } ?: continue
                    if (real.id == activeId &&
                        (real.route != draft.route || real.sleeping != draft.sleeping)
                    ) activeChanged = true
                    real.name = draft.name
                    real.route = draft.route
                    real.country = draft.country
                    real.sleeping = draft.sleeping
                }
                saveAccounts()
                renderAccounts()
                if (activeChanged) activeId?.let { openAccount(it) }
                toast("Pengaturan tersimpan.")
            }
            .setNegativeButton("Tutup", null)
            .create()
        settingsDialog = dialog
        dialog.show()
    }

    private fun testIp(draft: Account) {
        val a = accounts.firstOrNull { it.id == draft.id } ?: return
        if (a.id != activeId) {
            toast("Rute VPN mengikuti akun yang sedang dibuka. Buka ${a.name} dulu, baru Tes IP.")
            return
        }
        if (a.route == "wireguard" && tunnel == null) {
            toast("Tunnel ${a.name} belum tersambung, akun masih ditahan.")
            return
        }
        val port = tunnel?.socksPort
        toast("Mengecek IP keluar ${a.name}…")
        io.execute {
            try {
                val ip = Tunnel.probeIp(port)
                mainHandler.post {
                    if (a.route == "wireguard" && directIp != null && ip == directIp) {
                        blockActive("Tes IP: IP keluar sama dengan IP langsung ($ip). Akun dihentikan supaya tidak bocor.")
                    } else {
                        exitIp = ip
                        setStatus(statusForActive())
                        toast("IP keluar ${a.name}: $ip")
                    }
                }
            } catch (e: Exception) {
                mainHandler.post {
                    if (a.route == "wireguard") {
                        blockActive("Tes IP gagal (${e.message}). Akun dihentikan supaya tidak bocor ke IP asli.")
                    } else {
                        toast("Tes IP gagal: ${e.message}")
                    }
                }
            }
        }
    }

    private fun deleteAccount(id: String) {
        val wasActive = id == activeId
        if (wasActive) {
            generation++
            teardownEngine()
            activeId = null
        }
        accounts.removeAll { it.id == id }
        vaultFile(id).delete()
        if (multiProfileSupported()) {
            try {
                ProfileStore.getInstance().deleteProfile(profileName(id))
            } catch (_: Exception) {
            }
        }
        saveAccounts()
        renderAccounts()
        if (wasActive) {
            val next = accounts.firstOrNull()
            if (next != null) openAccount(next.id)
            else showOverlay("Belum ada akun. Tambah akun lewat sidebar (ikon hamburger).", null, null)
        }
    }
}
