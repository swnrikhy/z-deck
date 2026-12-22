package app.zdeck

import android.annotation.SuppressLint
import android.app.Activity
import android.app.AlertDialog
import android.app.DownloadManager
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Intent
import android.content.pm.ActivityInfo
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.provider.MediaStore
import android.provider.OpenableColumns
import android.provider.Settings
import android.app.Notification
import android.view.Gravity
import android.view.WindowInsets
import android.view.WindowInsetsController
import android.view.View
import android.view.ViewGroup
import android.util.Base64
import android.webkit.CookieManager
import android.webkit.JavascriptInterface
import android.webkit.URLUtil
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
import android.widget.Switch
import android.widget.TextView
import android.widget.Toast
import androidx.webkit.ProfileStore
import androidx.webkit.WebViewCompat
import androidx.webkit.WebSettingsCompat
import androidx.webkit.WebViewFeature
import com.wireguard.android.backend.Tunnel
import org.json.JSONArray
import org.json.JSONObject
import java.io.ByteArrayInputStream
import android.content.ContentValues
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.util.UUID
import java.util.concurrent.Executors

/**
 * Z Deck Android: many Muse accounts in one app. The real muse.ai
 * page of the open account is shown inside the app (owner decision
 * 2026-12-22: native page in-app, NOT a recreated custom chat).
 * Top bar (hamburger, active account name, VPN status), hamburger
 * opens the sidebar: account list for switching without re-login,
 * then the settings concept from the owner's Muse Deck screenshot
 * (2026-12-22): Jalur internet with VPN switch, import .conf,
 * manage VPN profiles, then Privasi / Tes kebocoran / Bahasa /
 * Pembaruan / Diagnostik / Unduhan / Notifikasi / Ulangi tour.
 * No bottom navigation bar, no group chat, no group-chat button.
 *
 * Approval notifications (owner request 2026-12-22): the open
 * account's page is polled for an approval/permission card; when
 * one appears the phone posts a sounding notification. Only the
 * account currently open is watched, and only while the app has
 * not been closed entirely.
 *
 * Isolation: each account owns an AndroidX WebView profile
 * (MULTI_PROFILE) — cookies/storage/cache fully separate. If the
 * phone's WebView lacks MULTI_PROFILE the app refuses to open
 * accounts rather than mixing sessions.
 *
 * VPN is ONE system tunnel for the whole app (owner decision
 * 2026-12-22, Muse Deck concept; supersedes per-account routes):
 * all accounts share the selected profile, settings are not per
 * user. Engine is the official WireGuard GoBackend behind
 * VpnService with IncludedApplications=<this package>, so only
 * Z Deck traffic enters the tunnel. Fail-closed: while VPN is on
 * but the exit IP is not proven changed, account pages stay
 * blocked; never silently fall back to the real IP.
 */
class MainActivity : Activity() {

    data class Account(
        val id: String,
        var name: String,
        // Legacy per-account route fields, kept only so old
        // accounts.json files still load and migrate. The VPN is
        // global now; these no longer drive anything.
        var route: String,
        var country: String,
        var sleeping: Boolean,
    )

    data class VpnProfile(val id: String, var name: String)

    enum class VpnStatus { DIRECT, CONNECTING, CONNECTED, FAILED }

    private var bg = Color.parseColor("#0E141C")
    private var surface = Color.parseColor("#141B23")
    private var surface2 = Color.parseColor("#1C2531")
    private var border = Color.parseColor("#2A3648")
    private var textMain = Color.parseColor("#EDF1F6")
    private var textDim = Color.parseColor("#94A3B5")
    private val accent = Color.parseColor("#2563EB")
    private var accentText = Color.parseColor("#60A5FA")
    private val warn = Color.parseColor("#FCD34D")
    private val danger = Color.parseColor("#FB7185")
    private val green = Color.parseColor("#4ADE80")

    private val mainHandler = Handler(Looper.getMainLooper())
    private val io = Executors.newSingleThreadExecutor()

    private var accounts = mutableListOf<Account>()
    private var activeId: String? = null
    private var engine: WebView? = null
    private var generation = 0

    private lateinit var systemTunnel: SystemTunnel
    private var profiles = mutableListOf<VpnProfile>()
    private var selectedProfileId: String? = null
    private var vpnEnabled = false
    private var vpnStatus = VpnStatus.DIRECT
    private var vpnMessage = ""
    private var directIp: String? = null
    private var exitIp: String? = null
    private var vpnGen = 0
    private var language = "id"
    private var approvalNotify = true
    private var lastAccountId: String? = null
    private var darkMode = true
    private val badges = mutableMapOf<String, Int>()
    private val watchers = mutableMapOf<String, WebView>()
    private lateinit var watcherContainer: FrameLayout
    private val approvalSeen = mutableMapOf<String, String>()
    private val approvalEmptyPolls = mutableMapOf<String, Int>()

    private lateinit var nameView: TextView
    private lateinit var vpnView: TextView
    private lateinit var sidebarScrim: View
    private lateinit var sidebarPanel: LinearLayout
    private lateinit var sidebarList: LinearLayout
    private lateinit var engineContainer: FrameLayout
    private lateinit var rootView: FrameLayout
    private lateinit var columnView: LinearLayout
    private var fullscreenView: View? = null
    private var fullscreenCallback: WebChromeClient.CustomViewCallback? = null
    // Orientation matching the video's own shape, captured before
    // fullscreen starts: vertical Shorts stay portrait, wide
    // videos rotate to landscape (owner correction 2026-12-23).
    private var pendingFullscreenOrientation: Int? = null
    private lateinit var overlay: LinearLayout
    private lateinit var overlayText: TextView
    private lateinit var overlayBtn: Button

    private var filePathCallback: ValueCallback<Array<Uri>>? = null
    private var profilesDialog: AlertDialog? = null
    private var accountsDialog: AlertDialog? = null

    companion object {
        const val REQ_FILE_CHOOSER = 41
        const val REQ_IMPORT_CONF = 42
        const val REQ_VPN_CONSENT = 43

        const val REQ_NOTIFICATIONS = 44
        const val APPROVAL_CHANNEL = "zdeck-approvals"
        const val APPROVAL_NOTIFICATION_ID = 1001
        const val APPROVAL_POLL_MS = 4000L
        // Approval-card detector run on the open account's page.
        // A visible approve/allow button + approval wording in the
        // surrounding card. Returns a signature, "" when absent.
        val APPROVAL_JS = """
            (function () {
              try {
                var strong = ['approve','allow once','allow','always allow',
                  'setujui','izinkan sekali','izinkan','selalu izinkan',
                  'ya, izinkan','yes, allow'];
                var words = ['approval','approve','permission','allow',
                  'persetujuan','setujui','izin','izinkan'];
                var els = document.querySelectorAll(
                  'button,[role="button"],input[type="button"],input[type="submit"]');
                for (var i = 0; i < els.length; i++) {
                  var el = els[i];
                  var r = el.getBoundingClientRect();
                  if (r.width < 8 || r.height < 8) continue;
                  var st = window.getComputedStyle(el);
                  if (st.display === 'none' || st.visibility === 'hidden') continue;
                  var label = (el.innerText || el.value ||
                    el.getAttribute('aria-label') || '')
                    .trim().toLowerCase().replace(/\s+/g, ' ');
                  if (!label || label.length > 40) continue;
                  var isStrong = strong.indexOf(label) >= 0;
                  if (!isStrong) continue;
                  var node = el, ctx = '';
                  for (var d = 0; d < 7 && node; d++) {
                    node = node.parentElement;
                    if (!node) break;
                    var txt = (node.innerText || '').trim()
                      .toLowerCase().replace(/\s+/g, ' ');
                    if (txt.length > 30 && txt.length < 2500) { ctx = txt; break; }
                  }
                  var hasWord = words.some(function (w) {
                    return ctx.indexOf(w) >= 0;
                  });
                  if (hasWord || label === 'allow once' ||
                      label === 'izinkan sekali') {
                    return ('A|' + label + '|' + ctx.slice(0, 180));
                  }
                }
                // Balasan menunggu: angka di judul tab / penanda unread.
                var m = (document.title || '').match(/^\((\d+)\)/);
                if (m) return 'R|' + m[1];
                var un = document.querySelectorAll(
                  '[aria-label*="unread" i],[class*="unread" i]');
                for (var k = 0; k < un.length; k++) {
                  var ur = un[k].getBoundingClientRect();
                  if (ur.width < 4 || ur.height < 4) continue;
                  var ut = (un[k].innerText || '').trim();
                  var n = parseInt(ut, 10);
                  return 'R|' + (isNaN(n) ? 1 : n);
                }
                return '';
              } catch (e) { return ''; }
            })()
        """.trimIndent()
        val PIXEL_HOSTS = listOf("fbthirdpartypixel.com", "connect.facebook.net")
        val IN_APP_SUFFIXES = listOf(
            "muse.ai",
            "google.com", "gstatic.com", "googleusercontent.com", "googleapis.com",
            "facebook.com", "fbcdn.net", "meta.com", "instagram.com",
            "apple.com", "icloud.com",
            "microsoft.com", "microsoftonline.com", "live.com", "windows.net",
        )
    }

    private fun t(id: String, en: String): String = if (language == "en") en else id

    // ---------- storage ----------

    private fun accountsFile() = File(filesDir, "accounts.json")
    private fun settingsFile() = File(filesDir, "settings.json")
    private fun vaultDir() = File(filesDir, "vault").apply { mkdirs() }
    private fun legacyVaultFile(accountId: String) = File(vaultDir(), "$accountId.conf")
    private fun profileFile(profileId: String) = File(vaultDir(), "vpn-$profileId.conf")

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
                Account(UUID.randomUUID().toString(), "Zoe", "direct", "", false),
                Account(UUID.randomUUID().toString(), "Luca", "direct", "", false),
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

    private fun loadSettings() {
        val f = settingsFile()
        if (f.exists()) {
            try {
                val o = JSONObject(f.readText())
                vpnEnabled = o.optBoolean("vpnEnabled", false)
                selectedProfileId = o.optString("selectedProfileId").ifBlank { null }
                language = o.optString("language", "id")
                approvalNotify = o.optBoolean("approvalNotify", true)
                lastAccountId = o.optString("lastAccountId").ifBlank { null }
                val arr = o.optJSONArray("profiles") ?: JSONArray()
                profiles = MutableList(arr.length()) { i ->
                    val p = arr.getJSONObject(i)
                    VpnProfile(p.getString("id"), p.optString("name", "Profil VPN"))
                }.filter { profileFile(it.id).exists() }.toMutableList()
                if (profiles.none { it.id == selectedProfileId }) {
                    selectedProfileId = profiles.firstOrNull()?.id
                }
                return
            } catch (_: Exception) {
                // Fall through to migration below.
            }
        }
        // Migration from the per-account build: every imported
        // per-account .conf becomes a global VPN profile, so the
        // config the owner already imported keeps working.
        profiles = mutableListOf()
        var migratedEnabled = false
        for (a in accounts) {
            val legacy = legacyVaultFile(a.id)
            if (!legacy.exists()) continue
            val profile = VpnProfile(
                UUID.randomUUID().toString(),
                when {
                    a.country.isNotBlank() -> "${a.country} (${a.name})"
                    else -> "Profil VPN (${a.name})"
                },
            )
            try {
                legacy.copyTo(profileFile(profile.id), overwrite = true)
                profiles.add(profile)
                if (a.route == "wireguard") migratedEnabled = true
            } catch (_: Exception) {
            }
        }
        selectedProfileId = profiles.firstOrNull()?.id
        vpnEnabled = migratedEnabled && profiles.isNotEmpty()
        saveSettings()
    }

    private fun saveSettings() {
        val arr = JSONArray()
        for (p in profiles) arr.put(JSONObject().put("id", p.id).put("name", p.name))
        settingsFile().writeText(
            JSONObject()
                .put("vpnEnabled", vpnEnabled)
                .put("selectedProfileId", selectedProfileId ?: "")
                .put("language", language)
                .put("approvalNotify", approvalNotify)
                .put("lastAccountId", lastAccountId ?: "")
                .put("profiles", arr)
                .toString()
        )
    }

    private fun active(): Account? = accounts.firstOrNull { it.id == activeId }
    private fun selectedProfile(): VpnProfile? =
        profiles.firstOrNull { it.id == selectedProfileId }

    private val vpnBlocked: Boolean
        get() = vpnEnabled && vpnStatus != VpnStatus.CONNECTED

    // ---------- UI helpers ----------

    private fun dp(v: Int): Int = (v * resources.displayMetrics.density).toInt()

    private fun rounded(fill: Int, stroke: Int? = null, radius: Int = 12): GradientDrawable =
        GradientDrawable().apply {
            setColor(fill)
            cornerRadius = dp(radius).toFloat()
            if (stroke != null) setStroke(dp(1), stroke)
        }

    private fun label(
        text: String, size: Float = 14f, color: Int = textMain, bold: Boolean = false,
    ): TextView = TextView(this).apply {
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

    /** Full-width menu row like the Muse Deck settings screenshot. */
    private fun menuButton(text: String, action: () -> Unit): Button =
        Button(this).apply {
            this.text = text
            textSize = 15f
            gravity = Gravity.START or Gravity.CENTER_VERTICAL
            setTextColor(accentText)
            background = rounded(surface2, null, 14)
            setPadding(dp(16), dp(12), dp(16), dp(12))
            minHeight = dp(54)
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply { bottomMargin = dp(10) }
            setOnClickListener { action() }
        }

    private fun toast(text: String) =
        Toast.makeText(this, text, Toast.LENGTH_LONG).show()

    // ---------- lifecycle ----------

    /** Mode gelap/terang mengikuti HP. */
    private fun applyPhoneTheme() {
        val night = resources.configuration.uiMode and
            Configuration.UI_MODE_NIGHT_MASK
        darkMode = night == Configuration.UI_MODE_NIGHT_YES
        if (darkMode) {
            bg = Color.parseColor("#0E141C")
            surface = Color.parseColor("#141B23")
            surface2 = Color.parseColor("#1C2531")
            border = Color.parseColor("#2A3648")
            textMain = Color.parseColor("#EDF1F6")
            textDim = Color.parseColor("#94A3B5")
            accentText = Color.parseColor("#60A5FA")
        } else {
            bg = Color.parseColor("#F4F6F9")
            surface = Color.parseColor("#FFFFFF")
            surface2 = Color.parseColor("#E9EEF4")
            border = Color.parseColor("#C9D4E2")
            textMain = Color.parseColor("#14202E")
            textDim = Color.parseColor("#5B6B7D")
            accentText = Color.parseColor("#1D4ED8")
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        applyPhoneTheme()
        loadAccounts()
        loadSettings()
        systemTunnel = SystemTunnel(this)
        systemTunnel.onStateChanged = { state ->
            mainHandler.post {
                // Tunnel dropped on its own while it should be up:
                // fail closed instead of leaking to the real IP.
                if (state == Tunnel.State.DOWN && vpnEnabled &&
                    vpnStatus == VpnStatus.CONNECTED
                ) {
                    vpnStatus = VpnStatus.FAILED
                    vpnMessage = t(
                        "Tunnel VPN putus. Akun ditahan supaya IP asli tidak bocor.",
                        "VPN tunnel dropped. Accounts are held so the real IP does not leak.",
                    )
                    teardownEngine()
                    refreshStatus()
                    showBlockedOverlay()
                }
            }
        }
        createApprovalChannel()
        requestNotificationPermission()
        buildUi()
        startApprovalWatch()
        // Cek update otomatis, diam saja kalau sudah terbaru/gagal.
        mainHandler.postDelayed({ checkUpdates(manual = false) }, 5_000)
        if (vpnEnabled) vpnStatus = VpnStatus.CONNECTING
        // Ingat akun terakhir dibuka.
        val first = accounts.firstOrNull { it.id == lastAccountId && !it.sleeping }
            ?: accounts.firstOrNull { !it.sleeping }
            ?: accounts.firstOrNull()
        if (first != null) openAccount(first.id)
        if (vpnEnabled) {
            connectVpn()
        } else {
            probeDirectIpForDisplay()
        }
    }

    override fun onDestroy() {
        mainHandler.removeCallbacks(approvalWatch)
        stopWatchers()
        generation++
        vpnGen++
        // The system VPN belongs to the app; leaving it up after the
        // app closes would route a dead app. Stop it with us.
        io.execute { systemTunnel.stop() }
        engine?.destroy()
        super.onDestroy()
    }

    @Deprecated("Deprecated in Java")
    override fun onBackPressed() {
        if (fullscreenView != null) {
            exitFullscreen()
            return
        }
        if (::sidebarScrim.isInitialized && sidebarScrim.visibility == View.VISIBLE) {
            closeSidebar()
            return
        }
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


    // ---------- approval notifications ----------

    private fun createApprovalChannel() {
        if (Build.VERSION.SDK_INT < 26) return
        val channel = NotificationChannel(
            APPROVAL_CHANNEL,
            t("Persetujuan Muse", "Muse approvals"),
            NotificationManager.IMPORTANCE_HIGH,
        ).apply {
            description = t(
                "Bunyi saat kartu approval muncul di akun yang lagi dibuka.",
                "Sounds when an approval card appears on the open account.",
            )
            enableVibration(true)
        }
        getSystemService(NotificationManager::class.java)
            .createNotificationChannel(channel)
    }

    private fun requestNotificationPermission() {
        if (Build.VERSION.SDK_INT >= 33 &&
            checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS) !=
            PackageManager.PERMISSION_GRANTED
        ) {
            requestPermissions(
                arrayOf(android.Manifest.permission.POST_NOTIFICATIONS),
                REQ_NOTIFICATIONS,
            )
        }
    }

    private val approvalWatch = object : Runnable {
        override fun run() {
            pollApprovalCard()
            mainHandler.postDelayed(this, APPROVAL_POLL_MS)
        }
    }

    private fun startApprovalWatch() {
        mainHandler.removeCallbacks(approvalWatch)
        mainHandler.postDelayed(approvalWatch, APPROVAL_POLL_MS)
    }

    /**
     * Look for an approval/permission card on the open account's
     * real page: a visible Approve/Allow-style button whose nearby
     * card text talks about approval/permission. Chat history merely
     * mentioning approvals has no such button, so it stays quiet.
     * Returns a signature string, empty when no card is present.
     */
    private fun pollApprovalCard() {
        // Akun aktif + akun lain yang diawasi di belakang (badge).
        val targets = mutableListOf<Pair<Account, WebView>>()
        active()?.let { a -> engine?.let { targets.add(a to it) } }
        for ((id, wv) in watchers) {
            accounts.firstOrNull { it.id == id }?.let { targets.add(it to wv) }
        }
        for ((account, wv) in targets) {
            if (account.sleeping || vpnBlocked) continue
            wv.evaluateJavascript(APPROVAL_JS) { raw ->
                val signature = try {
                    if (raw.isNullOrBlank() || raw == "null") ""
                    else JSONObject("{\"v\":" + raw + "}").optString("v", "")
                } catch (_: Exception) {
                    ""
                }
                handleWatchSignal(account, signature)
            }
        }
    }

    private fun handleWatchSignal(account: Account, signature: String) {
        if (signature.isBlank()) {
            val empty = (approvalEmptyPolls[account.id] ?: 0) + 1
            approvalEmptyPolls[account.id] = empty
            if (empty >= 2) {
                approvalSeen.remove(account.id)
                if (badges.remove(account.id) != null) renderSidebar()
            }
            return
        }
        approvalEmptyPolls[account.id] = 0
        val isApproval = signature.startsWith("A|")
        val count = if (isApproval) 1
            else signature.removePrefix("R|").toIntOrNull() ?: 1
        if (account.id != activeId && badges[account.id] != count) {
            badges[account.id] = count
            renderSidebar()
        }
        if (!isApproval || !approvalNotify) return
        if (signature == approvalSeen[account.id]) return
        approvalSeen[account.id] = signature
        notifyApproval(account.name)
    }

    /** Halaman akun lain tetap hidup di belakang buat badge. */
    private fun startWatchers() {
        stopWatchers()
        if (!multiProfileSupported() || vpnBlocked) return
        if (!::watcherContainer.isInitialized) return
        for (a in accounts) {
            if (a.id == activeId || a.sleeping) continue
            val wv = makeWebView(a, watcher = true)
            watchers[a.id] = wv
            watcherContainer.addView(
                wv, FrameLayout.LayoutParams(dp(360), dp(640)),
            )
            wv.loadUrl("https://muse.ai/")
        }
    }

    private fun stopWatchers() {
        for ((_, wv) in watchers) {
            (wv.parent as? ViewGroup)?.removeView(wv)
            wv.stopLoading()
            wv.destroy()
        }
        watchers.clear()
    }

    private fun notifyApproval(accountName: String) {
        val intent = Intent(this, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or
                Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        val pending = PendingIntent.getActivity(
            this, 0, intent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val notification = Notification.Builder(this, APPROVAL_CHANNEL)
            .setSmallIcon(android.R.drawable.stat_notify_chat)
            .setContentTitle(
                t("Ada approval di $accountName", "Approval needed in $accountName")
            )
            .setContentText(
                t(
                    "Kartu persetujuan muncul. Ketuk buat membuka Z Deck.",
                    "An approval card appeared. Tap to open Z Deck.",
                )
            )
            .setCategory(Notification.CATEGORY_REMINDER)
            .setAutoCancel(true)
            .setContentIntent(pending)
            .build()
        try {
            getSystemService(NotificationManager::class.java)
                .notify(APPROVAL_NOTIFICATION_ID + (accountName.hashCode() and 0x3FF), notification)
        } catch (_: Exception) {
            // Permission denied: the in-app card is still there.
        }
    }

    /**
     * Tombol layar penuh: video hasil generate jadi fullscreen.
     * Orientation follows the video's own shape — vertical
     * (Shorts) stays portrait, wide rotates to landscape.
     */
    private fun requestVideoFullscreen() {
        val wv = engine
        if (wv == null) {
            toast(t("Belum ada halaman/video yang dibuka.", "No page/video open yet."))
            return
        }
        val js = """
            (function () {
              var vids = Array.prototype.slice.call(
                document.querySelectorAll('video'));
              vids.sort(function (a, b) {
                var ra = a.getBoundingClientRect();
                var rb = b.getBoundingClientRect();
                return (rb.width * rb.height) - (ra.width * ra.height);
              });
              var v = vids[0];
              if (!v) return 'none';
              var w = v.videoWidth || 0;
              var h = v.videoHeight || 0;
              if (!w || !h) {
                var r = v.getBoundingClientRect();
                w = r.width; h = r.height;
              }
              var shape = 'square';
              if (h > w) shape = 'portrait';
              else if (w > h) shape = 'landscape';
              try { v.play(); } catch (e) {}
              var req = v.requestFullscreen || v.webkitRequestFullscreen ||
                v.webkitEnterFullscreen;
              if (req) { req.call(v); return 'ok:' + shape; }
              return 'unsupported';
            })()
        """.trimIndent()
        wv.evaluateJavascript(js) { raw ->
            if (raw != null && raw.contains("none")) {
                toast(t(
                    "Tidak ada video di halaman ini. Buka video hasil generate dulu, lalu ketuk layar penuh.",
                    "No video on this page. Open a generated video first, then tap fullscreen.",
                ))
                return@evaluateJavascript
            }
            val orientation = orientationForShape(raw) ?: return@evaluateJavascript
            // onShowCustomView may not have fired yet; stash it for
            // enterFullscreen, or apply now if already fullscreen.
            pendingFullscreenOrientation = orientation
            if (fullscreenView != null) {
                requestedOrientation = orientation
                pendingFullscreenOrientation = null
            }
        }
    }

    private fun orientationForShape(raw: String?): Int? {
        if (raw == null) return null
        return when {
            raw.contains("portrait") ->
                ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
            raw.contains("landscape") ->
                ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
            raw.contains("square") ->
                ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
            else -> null
        }
    }

    /**
     * For fullscreen started from the page's own video controls
     * (no top-bar tap, so no pending orientation): read the
     * fullscreen video's intrinsic size and match it. Unknown
     * keeps whatever orientation is already set.
     */
    private fun applyFullscreenOrientation(view: View) {
        val wv = engine ?: return
        val js = """
            (function () {
              var el = document.fullscreenElement ||
                document.webkitFullscreenElement;
              var v = null;
              if (el && el.tagName === 'VIDEO') v = el;
              if (!v && el) v = el.querySelector('video');
              if (!v) {
                var vids = Array.prototype.slice.call(
                  document.querySelectorAll('video'));
                vids.sort(function (a, b) {
                  var ra = a.getBoundingClientRect();
                  var rb = b.getBoundingClientRect();
                  return (rb.width * rb.height) - (ra.width * ra.height);
                });
                v = vids[0];
              }
              if (!v) return 'unknown';
              var w = v.videoWidth || 0;
              var h = v.videoHeight || 0;
              if (!w || !h) return 'unknown';
              if (h > w) return 'portrait';
              if (w > h) return 'landscape';
              return 'square';
            })()
        """.trimIndent()
        wv.evaluateJavascript(js) { raw ->
            if (fullscreenView !== view) return@evaluateJavascript
            val orientation = orientationForShape(raw) ?: return@evaluateJavascript
            requestedOrientation = orientation
        }
    }

    private fun enterFullscreen(view: View, callback: WebChromeClient.CustomViewCallback?) {
        if (fullscreenView != null) {
            callback?.onCustomViewHidden()
            return
        }
        fullscreenView = view
        fullscreenCallback = callback
        view.setBackgroundColor(Color.BLACK)
        rootView.addView(
            view,
            FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            ),
        )
        columnView.visibility = View.GONE
        // Follow the video's shape, never force landscape:
        // vertical Shorts stay portrait. The pending value comes
        // from the top-bar button; page-started fullscreen is
        // corrected by applyFullscreenOrientation below.
        requestedOrientation = pendingFullscreenOrientation
            ?: ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
        pendingFullscreenOrientation = null
        applyFullscreenOrientation(view)
        if (Build.VERSION.SDK_INT >= 30) {
            window.insetsController?.let {
                it.hide(WindowInsets.Type.systemBars())
                it.systemBarsBehavior =
                    WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
            }
        } else {
            @Suppress("DEPRECATION")
            window.decorView.systemUiVisibility =
                View.SYSTEM_UI_FLAG_FULLSCREEN or
                    View.SYSTEM_UI_FLAG_HIDE_NAVIGATION or
                    View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY
        }
    }

    private fun exitFullscreen() {
        val view = fullscreenView ?: return
        fullscreenView = null
        pendingFullscreenOrientation = null
        (view.parent as? ViewGroup)?.removeView(view)
        columnView.visibility = View.VISIBLE
        requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
        if (Build.VERSION.SDK_INT >= 30) {
            window.insetsController?.show(WindowInsets.Type.systemBars())
        } else {
            @Suppress("DEPRECATION")
            window.decorView.systemUiVisibility = View.SYSTEM_UI_FLAG_VISIBLE
        }
        val cb = fullscreenCallback
        fullscreenCallback = null
        cb?.onCustomViewHidden()
    }

    private fun buildUi() {
        val root = FrameLayout(this).apply { setBackgroundColor(bg) }
        rootView = root
        val column = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(bg)
        }
        columnView = column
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
        topBar.addView(
            TextView(this).apply {
                text = "\u21BB"
                textSize = 20f
                setTextColor(textMain)
                gravity = Gravity.CENTER
                setPadding(dp(10), dp(2), dp(10), dp(2))
                contentDescription = t("Muat ulang", "Reload")
                setOnClickListener {
                    val wv = engine
                    if (wv != null) {
                        wv.reload()
                        toast(t("Memuat ulang halaman…", "Reloading page…"))
                    } else {
                        activeId?.let { openAccount(it) }
                    }
                }
            },
        )
        topBar.addView(
            TextView(this).apply {
                text = "\u26F6"
                textSize = 19f
                setTextColor(textMain)
                gravity = Gravity.CENTER
                setPadding(dp(10), dp(2), dp(10), dp(2))
                contentDescription = t("Layar penuh", "Fullscreen")
                setOnClickListener { requestVideoFullscreen() }
            },
        )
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
        watcherContainer = FrameLayout(this).apply {
            visibility = View.INVISIBLE
        }
        stage.addView(watcherContainer, FrameLayout.LayoutParams(dp(1), dp(1)))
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

        // Sidebar drawer: scrim + scrollable panel (accounts, then
        // Jalur internet + Pengaturan like the Muse Deck screenshot).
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
        sidebarList = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(16), dp(20), dp(16), dp(16))
        }
        sidebarPanel = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(surface)
            visibility = View.GONE
            addView(
                ScrollView(this@MainActivity).apply {
                    layoutParams = LinearLayout.LayoutParams(
                        ViewGroup.LayoutParams.MATCH_PARENT,
                        ViewGroup.LayoutParams.MATCH_PARENT,
                    )
                    addView(sidebarList)
                },
            )
        }
        root.addView(
            sidebarPanel,
            FrameLayout.LayoutParams(dp(300), ViewGroup.LayoutParams.MATCH_PARENT),
        )

        setContentView(root)
        renderSidebar()
        refreshStatus()
    }

    private fun openSidebar() {
        renderSidebar()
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

    private fun sectionTitle(text: String): TextView =
        label(text, 14f, textDim, true).apply {
            setPadding(0, dp(18), 0, dp(10))
        }

    /** Rebuild the whole sidebar: accounts, route, settings menu. */
    private fun renderSidebar() {
        nameView.text = active()?.name ?: "Z Deck"
        if (!::sidebarList.isInitialized) return
        sidebarList.removeAllViews()

        sidebarList.addView(label(t("Akun", "Accounts"), 18f, textMain, true).apply {
            setPadding(0, 0, 0, dp(12))
        })
        for (a in accounts) {
            val selected = a.id == activeId
            val row = LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                background = rounded(
                    surface2,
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
            val nameRow = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
            }
            nameRow.addView(label(a.name, 16f, textMain, true))
            val badgeCount = badges[a.id] ?: 0
            if (badgeCount > 0 && !selected) {
                nameRow.addView(
                    label(
                        badgeCount.toString(), 12f, Color.WHITE, true,
                    ).apply {
                        gravity = Gravity.CENTER
                        background = rounded(Color.parseColor("#DC2626"), null, 999)
                        setPadding(dp(8), dp(1), dp(8), dp(1))
                        layoutParams = LinearLayout.LayoutParams(
                            ViewGroup.LayoutParams.WRAP_CONTENT,
                            ViewGroup.LayoutParams.WRAP_CONTENT,
                        ).apply { leftMargin = dp(8) }
                    },
                )
            }
            row.addView(nameRow)
            row.addView(
                label(
                    when {
                        a.sleeping -> t("Tidur", "Sleeping")
                        selected -> t("Aktif", "Active")
                        (badges[a.id] ?: 0) > 0 -> t(
                            "Ada balasan/approval menunggu",
                            "Reply/approval waiting",
                        )
                        else -> t("Ketuk buat buka", "Tap to open")
                    },
                    12f, textDim,
                ),
            )
            sidebarList.addView(row)
        }
        sidebarList.addView(menuButton(t("+ Tambah akun", "+ Add account")) {
            closeSidebar(); promptAddAccount()
        })

        // ---- Jalur internet (Muse Deck settings concept) ----
        sidebarList.addView(sectionTitle(t("Jalur internet", "Internet route")))
        val (statusText, statusColor) = when (vpnStatus) {
            VpnStatus.CONNECTED -> t("VPN terhubung", "VPN connected") to green
            VpnStatus.CONNECTING -> t("VPN menyambung…", "VPN connecting…") to warn
            VpnStatus.FAILED -> t("VPN gagal", "VPN failed") to danger
            VpnStatus.DIRECT -> t("Langsung (IP asli)", "Direct (real IP)") to textMain
        }
        sidebarList.addView(label(statusText, 17f, statusColor, true))
        val ipLine = exitIp?.let { "IP: $it" }
            ?: t("IP: belum dicek", "IP: not checked yet")
        sidebarList.addView(label(ipLine, 13f, textDim).apply {
            setPadding(0, dp(4), 0, 0)
        })
        selectedProfile()?.let { p ->
            sidebarList.addView(label(p.name, 13f, textDim))
        }
        if (vpnStatus == VpnStatus.FAILED && vpnMessage.isNotBlank()) {
            sidebarList.addView(label(vpnMessage, 12.5f, danger).apply {
                setPadding(0, dp(6), 0, 0)
            })
        }

        val switchRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(0, dp(14), 0, dp(12))
        }
        switchRow.addView(label("VPN", 16f, textMain, true))
        switchRow.addView(View(this), LinearLayout.LayoutParams(0, 1, 1f))
        val vpnSwitch = Switch(this).apply {
            isChecked = vpnEnabled
            setOnCheckedChangeListener { _, checked ->
                if (checked) {
                    vpnEnabled = true
                    saveSettings()
                    connectVpn()
                } else {
                    disconnectVpn()
                }
            }
        }
        switchRow.addView(vpnSwitch)
        sidebarList.addView(switchRow)

        sidebarList.addView(menuButton(t("Impor file .conf", "Import .conf file")) {
            closeSidebar(); startImportConf()
        })
        val selectedName = selectedProfile()?.name ?: t("belum ada", "none yet")
        sidebarList.addView(
            menuButton(
                t(
                    "Kelola profil VPN (terpilih: $selectedName)",
                    "Manage VPN profiles (selected: $selectedName)",
                )
            ) {
                closeSidebar(); showProfiles()
            }
        )
        sidebarList.addView(
            label(
                t(
                    "Android hanya mengizinkan satu VPN aktif; VPN ini " +
                        "menggantikan VPN aplikasi lain selama menyala, dan " +
                        "hanya trafik Z Deck yang masuk tunnel. Semua akun " +
                        "lewat jalur VPN yang sama.",
                    "Android allows only one active VPN; this VPN replaces " +
                        "other apps' VPN while on, and only Z Deck traffic " +
                        "enters the tunnel. All accounts share this route.",
                ),
                12.5f, textDim,
            ).apply { setPadding(0, dp(2), 0, dp(4)) }
        )

        // ---- Pengaturan ----
        sidebarList.addView(sectionTitle(t("Pengaturan", "Settings")))
        sidebarList.addView(menuButton(t("Privasi", "Privacy")) {
            closeSidebar(); showPrivacy()
        })
        sidebarList.addView(menuButton(t("Tes kebocoran", "Leak test")) {
            closeSidebar(); runLeakTest()
        })
        sidebarList.addView(menuButton(t("Bahasa", "Language")) {
            closeSidebar(); showLanguage()
        })
        sidebarList.addView(menuButton(t("Pembaruan", "Updates")) {
            closeSidebar(); checkUpdates()
        })
        sidebarList.addView(menuButton(t("Diagnostik", "Diagnostics")) {
            closeSidebar(); showDiagnostics()
        })
        sidebarList.addView(menuButton(t("Unduhan", "Downloads")) {
            closeSidebar(); showDownloads()
        })
        sidebarList.addView(menuButton(t("Notifikasi", "Notifications")) {
            closeSidebar(); showNotifications()
        })
        sidebarList.addView(menuButton(t("Ulangi tour", "Replay tour")) {
            closeSidebar(); showTour()
        })
    }

    /** Top-bar VPN status, short form. */
    private fun refreshStatus() {
        nameView.text = active()?.name ?: "Z Deck"
        val (short, color) = when (vpnStatus) {
            VpnStatus.CONNECTED -> t("\u25CF VPN terhubung", "\u25CF VPN connected") to green
            VpnStatus.CONNECTING -> t("\u25CF VPN menyambung…", "\u25CF VPN connecting…") to warn
            VpnStatus.FAILED -> t("\u25CF Terblokir", "\u25CF Blocked") to danger
            VpnStatus.DIRECT -> t("\u25CF Langsung", "\u25CF Direct") to green
        }
        vpnView.text = short
        vpnView.setTextColor(color)
        if (::sidebarPanel.isInitialized &&
            sidebarPanel.visibility == View.VISIBLE
        ) {
            renderSidebar()
        }
    }

    // ---------- VPN (one system tunnel for the whole app) ----------

    private fun showBlockedOverlay() {
        val msg = vpnMessage.ifBlank {
            t(
                "VPN menyambung… akun ditahan supaya IP asli tidak bocor.",
                "VPN connecting… accounts are held so the real IP does not leak.",
            )
        }
        showOverlay(
            t(
                "VPN gagal tersambung, akun ditahan dan tidak dibuka lewat IP asli.\n\n",
                "VPN failed to connect; accounts are held and not opened over the real IP.\n\n",
            ) + msg,
            t("Coba lagi", "Try again"),
        ) { connectVpn() }
    }

    private fun probeDirectIpForDisplay() {
        io.execute {
            try {
                val ip = IpProbe.probe()
                mainHandler.post {
                    if (!vpnEnabled) {
                        directIp = ip
                        exitIp = ip
                        refreshStatus()
                    }
                }
            } catch (_: Exception) {
            }
        }
    }

    /**
     * Connect the selected profile. Fail-closed: the engine is torn
     * down first and only recreated after the exit IP is proven
     * different from the direct IP.
     */
    private fun connectVpn() {
        if (!vpnEnabled) return
        val profile = selectedProfile()
        if (profile == null) {
            vpnStatus = VpnStatus.FAILED
            vpnMessage = t(
                "Belum ada profil VPN. Impor file .conf dulu lewat sidebar.",
                "No VPN profile yet. Import a .conf file from the sidebar first.",
            )
            teardownEngine()
            refreshStatus()
            showOverlay(vpnMessage, t("Impor file .conf", "Import .conf file")) {
                startImportConf()
            }
            return
        }
        val consent = systemTunnel.prepareIntent()
        if (consent != null) {
            vpnStatus = VpnStatus.CONNECTING
            vpnMessage = t(
                "Android minta izin VPN sekali. Setujui, lalu tunnel dinyalakan.",
                "Android asks for VPN permission once. Approve it and the tunnel starts.",
            )
            teardownEngine()
            refreshStatus()
            showOverlay(vpnMessage, null, null)
            try {
                @Suppress("DEPRECATION")
                startActivityForResult(consent, REQ_VPN_CONSENT)
            } catch (e: Exception) {
                vpnStatus = VpnStatus.FAILED
                vpnMessage = t(
                    "Dialog izin VPN Android tidak bisa dibuka (${e.message}).",
                    "Android VPN permission dialog could not open (${e.message}).",
                )
                refreshStatus()
                showBlockedOverlay()
            }
            return
        }
        val gen = ++vpnGen
        vpnStatus = VpnStatus.CONNECTING
        vpnMessage = ""
        teardownEngine()
        refreshStatus()
        showOverlay(
            t(
                "Menyambungkan VPN ${profile.name}…\nAkun ditahan sampai IP keluar terbukti berubah, tidak dibuka lewat IP asli.",
                "Connecting VPN ${profile.name}…\nAccounts are held until the exit IP is proven changed.",
            ),
            null, null,
        )
        io.execute {
            try {
                if (!systemTunnel.isUp()) {
                    directIp = try {
                        IpProbe.probe()
                    } catch (_: Exception) {
                        directIp
                    }
                }
                val confText = profileFile(profile.id).readText()
                val parsed = Wg.parse(confText)
                // Restart cleanly so profile switches take effect.
                systemTunnel.stop()
                systemTunnel.start(Wg.runtimeConf(parsed, packageName))
                val exit = IpProbe.probeWithRetry()
                val direct = directIp
                if (direct != null && direct == exit) {
                    systemTunnel.stop()
                    throw IllegalStateException(
                        t(
                            "IP keluar VPN sama dengan IP langsung ($exit), rute tidak terbukti. Akun ditahan.",
                            "VPN exit IP equals the direct IP ($exit); route not proven. Accounts held.",
                        )
                    )
                }
                mainHandler.post {
                    if (gen != vpnGen || !vpnEnabled) return@post
                    vpnStatus = VpnStatus.CONNECTED
                    vpnMessage = ""
                    exitIp = exit
                    refreshStatus()
                    toast(
                        t(
                            "VPN terhubung • ${profile.name} • IP $exit",
                            "VPN connected • ${profile.name} • IP $exit",
                        )
                    )
                    activeId?.let { openAccount(it) }
                }
            } catch (e: Exception) {
                try {
                    systemTunnel.stop()
                } catch (_: Exception) {
                }
                mainHandler.post {
                    if (gen != vpnGen || !vpnEnabled) return@post
                    vpnStatus = VpnStatus.FAILED
                    vpnMessage = e.message ?: t("Gagal menyambung.", "Failed to connect.")
                    refreshStatus()
                    showBlockedOverlay()
                }
            }
        }
    }

    private fun disconnectVpn() {
        vpnGen++
        vpnEnabled = false
        vpnStatus = VpnStatus.DIRECT
        vpnMessage = ""
        saveSettings()
        teardownEngine()
        refreshStatus()
        io.execute {
            systemTunnel.stop()
            mainHandler.post {
                activeId?.let { openAccount(it) }
                probeDirectIpForDisplay()
            }
        }
    }

    // ---------- account opening ----------

    private fun multiProfileSupported(): Boolean =
        WebViewFeature.isFeatureSupported(WebViewFeature.MULTI_PROFILE)

    private fun openAccount(id: String) {
        val account = accounts.firstOrNull { it.id == id } ?: return
        generation++
        activeId = id
        lastAccountId = id
        saveSettings()
        badges.remove(id)
        teardownEngine()
        renderSidebar()
        refreshStatus()

        if (account.sleeping) {
            showOverlay(
                t(
                    "${account.name} lagi tidur.\nSesi loginnya tetap tersimpan di profilnya sendiri.",
                    "${account.name} is sleeping.\nIts login session stays in its own profile.",
                ),
                t("Bangunkan", "Wake"),
            ) {
                account.sleeping = false
                saveAccounts()
                openAccount(account.id)
            }
            return
        }

        if (!multiProfileSupported()) {
            showOverlay(
                t(
                    "WebView HP ini tidak mendukung profil terpisah per akun, jadi Z Deck menolak membuka akun daripada mencampur sesi.\n\nUpdate Android System WebView, lalu coba lagi.",
                    "This phone's WebView does not support separate per-account profiles, so Z Deck refuses to open accounts rather than mix sessions.\n\nUpdate Android System WebView, then retry.",
                ),
                t("Coba lagi", "Try again"),
            ) { openAccount(account.id) }
            return
        }

        if (vpnBlocked) {
            // Fail-closed: no page load until the route is proven.
            if (vpnStatus == VpnStatus.FAILED) {
                showBlockedOverlay()
            } else {
                showOverlay(
                    t(
                        "Menyambungkan VPN…\nAkun ditahan sampai IP keluar terbukti berubah.",
                        "Connecting VPN…\nAccounts are held until the exit IP is proven changed.",
                    ),
                    null, null,
                )
            }
            return
        }

        hideOverlay()
        createEngine(account)
        startWatchers()
    }

    private fun teardownEngine() {
        stopWatchers()
        engine?.let {
            (it.parent as? ViewGroup)?.removeView(it)
            it.stopLoading()
            it.destroy()
        }
        engine = null
        if (::engineContainer.isInitialized) {
            for (i in engineContainer.childCount - 1 downTo 0) {
                engineContainer.removeViewAt(i)
            }
        }
    }

    // ---------- engine WebView (real muse.ai page) ----------

    private fun profileName(accountId: String): String =
        "zdeck" + accountId.replace("-", "")

    @SuppressLint("SetJavaScriptEnabled")
    private fun makeWebView(account: Account, watcher: Boolean = false): WebView {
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
        if (WebViewFeature.isFeatureSupported(WebViewFeature.FORCE_DARK)) {
            WebSettingsCompat.setForceDark(
                wv.settings,
                if (darkMode) WebSettingsCompat.FORCE_DARK_ON
                else WebSettingsCompat.FORCE_DARK_OFF,
            )
        }
        wv.webViewClient = EngineClient(account.id)
        if (!watcher) {
            wv.webChromeClient = EngineChrome(account)
            wv.setDownloadListener { url, userAgent, contentDisposition, mimeType, _ ->
                startDownload(url, userAgent, contentDisposition, mimeType)
            }
            wv.addJavascriptInterface(DownloadBridge(), "ZDeckDownload")
        }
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
        wv.loadUrl("https://muse.ai/")
    }

    private var downloadToken: String? = null
    private var downloadName: String = "unduhan"

    /**
     * Downloads always land in the phone's normal Downloads folder
     * (folder Unduhan), never a custom app folder: http(s) through
     * DownloadManager's public Downloads directory, blob:/data:
     * written through MediaStore Downloads.
     */
    private fun startDownload(
        url: String, userAgent: String?, contentDisposition: String?, mimeType: String?,
    ) {
        val fileName = URLUtil.guessFileName(url, contentDisposition, mimeType)
        when {
            url.startsWith("blob:") -> {
                val token = UUID.randomUUID().toString()
                downloadToken = token
                downloadName = fileName
                val js = """
                    (function () {
                      fetch(${JSONObject.quote(url)})
                        .then(function (r) { return r.blob(); })
                        .then(function (b) {
                          var reader = new FileReader();
                          reader.onloadend = function () {
                            var s = String(reader.result || '');
                            var comma = s.indexOf(',');
                            var data = comma >= 0 ? s.slice(comma + 1) : '';
                            var mime = b.type ||
                              ${JSONObject.quote(mimeType ?: "application/octet-stream")};
                            var size = 524288;
                            if (!data) {
                              ZDeckDownload.chunk(
                                ${JSONObject.quote(token)},
                                ${JSONObject.quote(fileName)}, mime, '', true);
                              return;
                            }
                            for (var i = 0; i < data.length; i += size) {
                              ZDeckDownload.chunk(
                                ${JSONObject.quote(token)},
                                ${JSONObject.quote(fileName)}, mime,
                                data.slice(i, i + size),
                                i + size >= data.length);
                            }
                          };
                          reader.readAsDataURL(b);
                        })
                        .catch(function () {
                          ZDeckDownload.chunk(
                            ${JSONObject.quote(token)},
                            ${JSONObject.quote(fileName)}, '', '', true);
                        });
                    })()
                """.trimIndent()
                engine?.evaluateJavascript(js, null)
                toast(t("Mengunduh $fileName ke folder Unduhan…", "Downloading $fileName…"))
            }
            url.startsWith("data:") -> {
                val comma = url.indexOf(',')
                val meta = if (comma > 0) url.substring(5, comma) else ""
                val data = if (comma > 0) url.substring(comma + 1) else ""
                val mime = meta.substringBefore(';')
                    .ifBlank { mimeType ?: "application/octet-stream" }
                io.execute {
                    val bytes = try {
                        if (meta.contains("base64")) Base64.decode(data, Base64.DEFAULT)
                        else Uri.decode(data).toByteArray()
                    } catch (_: Exception) {
                        ByteArray(0)
                    }
                    saveToDownloads(fileName, mime, bytes)
                }
            }
            else -> try {
                val request = DownloadManager.Request(Uri.parse(url)).apply {
                    setMimeType(mimeType)
                    addRequestHeader("User-Agent", userAgent ?: "")
                    CookieManager.getInstance().getCookie(url)?.let {
                        addRequestHeader("Cookie", it)
                    }
                    setTitle(fileName)
                    setDescription(t("Unduhan Z Deck", "Z Deck download"))
                    setNotificationVisibility(
                        DownloadManager.Request.VISIBILITY_VISIBLE_NOTIFY_COMPLETED
                    )
                    // Folder Unduhan HP biasa, bukan folder custom.
                    setDestinationInExternalPublicDir(
                        Environment.DIRECTORY_DOWNLOADS, fileName,
                    )
                }
                getSystemService(DownloadManager::class.java).enqueue(request)
                toast(t(
                    "Mengunduh $fileName ke folder Unduhan.",
                    "Downloading $fileName to Downloads.",
                ))
            } catch (e: Exception) {
                toast(t("Unduhan gagal dimulai: ${e.message}", "Download failed: ${e.message}"))
            }
        }
    }

    /** One-time-token bridge for blob: downloads only, chunked so
     *  generated videos do not need one giant base64 string. */
    inner class DownloadBridge {
        @JavascriptInterface
        @Synchronized
        fun chunk(
            token: String, name: String, mime: String,
            base64: String, last: Boolean,
        ) {
            if (token != downloadToken) return
            val tmp = File(cacheDir, "zdeck-download-$token.tmp")
            try {
                if (base64.isNotBlank()) {
                    tmp.appendBytes(Base64.decode(base64, Base64.DEFAULT))
                }
            } catch (_: Exception) {
            }
            if (!last) return
            downloadToken = null
            val finalName = name.ifBlank { downloadName }
            val finalMime = mime.ifBlank { "application/octet-stream" }
            io.execute { saveFileToDownloads(finalName, finalMime, tmp) }
        }
    }

    private fun saveFileToDownloads(fileName: String, mime: String, tmp: File) {
        try {
            if (!tmp.exists() || tmp.length() == 0L) {
                throw IllegalStateException("file kosong")
            }
            if (tmp.length() > 256L * 1024 * 1024) {
                throw IllegalStateException("file terlalu besar")
            }
            val safeName = downloadFileName(fileName, mime)
            if (Build.VERSION.SDK_INT >= 29) {
                val values = ContentValues().apply {
                    put(MediaStore.Downloads.DISPLAY_NAME, safeName)
                    put(MediaStore.Downloads.MIME_TYPE, mime)
                    put(
                        MediaStore.Downloads.RELATIVE_PATH,
                        Environment.DIRECTORY_DOWNLOADS,
                    )
                    put(MediaStore.Downloads.IS_PENDING, 1)
                }
                val uri = contentResolver.insert(
                    MediaStore.Downloads.EXTERNAL_CONTENT_URI, values,
                ) ?: throw IllegalStateException("MediaStore menolak")
                contentResolver.openOutputStream(uri)?.use { out ->
                    tmp.inputStream().use { it.copyTo(out) }
                } ?: throw IllegalStateException("tidak bisa menulis file")
                values.clear()
                values.put(MediaStore.Downloads.IS_PENDING, 0)
                contentResolver.update(uri, values, null, null)
            } else {
                @Suppress("DEPRECATION")
                val dir = Environment.getExternalStoragePublicDirectory(
                    Environment.DIRECTORY_DOWNLOADS,
                )
                dir.mkdirs()
                tmp.copyTo(File(dir, safeName), overwrite = true)
            }
            mainHandler.post {
                toast(t(
                    "$safeName tersimpan di folder Unduhan.",
                    "$safeName saved to Downloads.",
                ))
            }
        } catch (e: Exception) {
            mainHandler.post {
                toast(t("Unduhan gagal: ${e.message}", "Download failed: ${e.message}"))
            }
        } finally {
            tmp.delete()
        }
    }

    /** Safe name with a real extension (blob names often lack one). */
    private fun downloadFileName(fileName: String, mime: String): String {
        var safe = fileName.replace(Regex("[^A-Za-z0-9._ -]"), "_")
            .trim().ifBlank { "unduhan" }
        if (!safe.contains('.')) {
            val ext = when (mime.lowercase()) {
                "image/png" -> "png"
                "image/jpeg" -> "jpg"
                "image/webp" -> "webp"
                "image/gif" -> "gif"
                "video/mp4" -> "mp4"
                "video/webm" -> "webm"
                "audio/mpeg" -> "mp3"
                "audio/wav", "audio/x-wav" -> "wav"
                "application/pdf" -> "pdf"
                else -> "bin"
            }
            safe = "$safe.$ext"
        }
        return safe
    }

    private fun saveToDownloads(fileName: String, mime: String, bytes: ByteArray) {
        val safeName = downloadFileName(fileName, mime)
        try {
            if (bytes.isEmpty()) throw IllegalStateException("file kosong")
            if (bytes.size > 64 * 1024 * 1024) {
                throw IllegalStateException("file terlalu besar")
            }
            if (Build.VERSION.SDK_INT >= 29) {
                val values = ContentValues().apply {
                    put(MediaStore.Downloads.DISPLAY_NAME, safeName)
                    put(MediaStore.Downloads.MIME_TYPE, mime)
                    put(
                        MediaStore.Downloads.RELATIVE_PATH,
                        Environment.DIRECTORY_DOWNLOADS,
                    )
                    put(MediaStore.Downloads.IS_PENDING, 1)
                }
                val uri = contentResolver.insert(
                    MediaStore.Downloads.EXTERNAL_CONTENT_URI, values,
                ) ?: throw IllegalStateException("MediaStore menolak")
                contentResolver.openOutputStream(uri)?.use { it.write(bytes) }
                    ?: throw IllegalStateException("tidak bisa menulis file")
                values.clear()
                values.put(MediaStore.Downloads.IS_PENDING, 0)
                contentResolver.update(uri, values, null, null)
            } else {
                @Suppress("DEPRECATION")
                val dir = Environment.getExternalStoragePublicDirectory(
                    Environment.DIRECTORY_DOWNLOADS,
                )
                dir.mkdirs()
                File(dir, safeName).writeBytes(bytes)
            }
            mainHandler.post {
                toast(t(
                    "$safeName tersimpan di folder Unduhan.",
                    "$safeName saved to Downloads.",
                ))
            }
        } catch (e: Exception) {
            mainHandler.post {
                toast(t("Unduhan gagal: ${e.message}", "Download failed: ${e.message}"))
            }
        }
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
    }

    private inner class EngineChrome(private val account: Account) : WebChromeClient() {
        override fun onShowCustomView(
            view: View,
            callback: CustomViewCallback?,
        ) {
            enterFullscreen(view, callback)
        }

        override fun onHideCustomView() {
            exitFullscreen()
        }

        override fun onCreateWindow(
            view: WebView,
            isDialog: Boolean,
            isUserGesture: Boolean,
            resultMsg: android.os.Message?,
        ): Boolean {
            // Auth popups reuse the account's profile.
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
            val close = smallButton(t("Tutup", "Close")).apply {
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
                if (resultCode != RESULT_OK || data?.data == null) return
                importConf(data.data!!)
            }
            REQ_VPN_CONSENT -> {
                if (resultCode == RESULT_OK) {
                    connectVpn()
                } else {
                    vpnStatus = VpnStatus.FAILED
                    vpnMessage = t(
                        "Izin VPN Android ditolak. Akun ditahan; nyalakan lagi saklar VPN dan setujui izinnya, atau matikan saklar buat jalan langsung.",
                        "Android VPN permission was denied. Accounts are held; turn the VPN switch on again and approve, or turn it off for direct access.",
                    )
                    refreshStatus()
                    showBlockedOverlay()
                }
            }
        }
    }

    // ---------- VPN profile import ----------

    private fun startImportConf() {
        val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
            type = "*/*"
            addCategory(Intent.CATEGORY_OPENABLE)
        }
        try {
            @Suppress("DEPRECATION")
            startActivityForResult(intent, REQ_IMPORT_CONF)
        } catch (_: Exception) {
            toast(t("Pemilih file tidak tersedia di HP ini.", "No file picker on this phone."))
        }
    }

    private fun displayName(uri: Uri): String? {
        return try {
            contentResolver.query(uri, null, null, null, null)?.use { cursor ->
                val idx = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                if (idx >= 0 && cursor.moveToFirst()) cursor.getString(idx) else null
            }
        } catch (_: Exception) {
            null
        }
    }

    private fun importConf(uri: Uri) {
        val rawName = displayName(uri)
            ?.removeSuffix(".conf")?.removeSuffix(".CONF")
            ?.trim()?.take(40)?.ifBlank { null }
        io.execute {
            try {
                val text = contentResolver.openInputStream(uri)?.bufferedReader()?.use {
                    it.readText()
                } ?: throw IllegalStateException(
                    t("File tidak bisa dibaca.", "File could not be read.")
                )
                val parsed = Wg.parse(text)
                mainHandler.post {
                    // Re-importing the same name replaces that profile.
                    val name = rawName ?: "Profil VPN ${profiles.size + 1}"
                    val existing = profiles.firstOrNull { it.name == name }
                    val profile = existing ?: VpnProfile(
                        UUID.randomUUID().toString(), name,
                    ).also { profiles.add(it) }
                    profileFile(profile.id).writeText(Wg.canonicalConf(parsed))
                    selectedProfileId = profile.id
                    vpnEnabled = true
                    saveSettings()
                    toast(
                        t(
                            "Profil ${profile.name} terimpor dan dipilih. Menyambungkan VPN…",
                            "Profile ${profile.name} imported and selected. Connecting VPN…",
                        )
                    )
                    profilesDialog?.dismiss()
                    connectVpn()
                }
            } catch (e: Exception) {
                mainHandler.post {
                    toast(t("Impor gagal: ${e.message}", "Import failed: ${e.message}"))
                }
            }
        }
    }

    // ---------- add account ----------

    private fun promptAddAccount() {
        val input = EditText(this).apply {
            hint = t("Nama akun, contoh: Sinta", "Account name, e.g. Sinta")
            setTextColor(textMain)
            setHintTextColor(textDim)
        }
        AlertDialog.Builder(this)
            .setTitle(t("Tambah akun", "Add account"))
            .setMessage(
                t(
                    "Akun baru minta login dari awal di profilnya sendiri. VPN-nya sama buat semua akun, diatur sekali di sidebar.",
                    "A new account signs in from scratch in its own profile. The VPN is shared by all accounts, set once in the sidebar.",
                )
            )
            .setView(input)
            .setPositiveButton(t("Tambah", "Add")) { _, _ ->
                val name = input.text.toString().trim()
                    .ifBlank { "Akun ${accounts.size + 1}" }
                val account = Account(UUID.randomUUID().toString(), name, "direct", "", false)
                accounts.add(account)
                saveAccounts()
                openAccount(account.id)
            }
            .setNegativeButton(t("Batal", "Cancel"), null)
            .show()
    }

    // ---------- manage VPN profiles ----------

    private fun profileSummary(profile: VpnProfile): String {
        return try {
            val parsed = Wg.parse(profileFile(profile.id).readText())
            parsed.endpoint
        } catch (_: Exception) {
            t("config tidak terbaca", "config unreadable")
        }
    }

    private fun showProfiles() {
        val container = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(16), dp(8), dp(16), dp(8))
            setBackgroundColor(bg)
        }
        if (profiles.isEmpty()) {
            container.addView(
                label(
                    t(
                        "Belum ada profil VPN. Impor file .conf dari provider dulu.",
                        "No VPN profiles yet. Import a provider .conf file first.",
                    ),
                    14f, textDim,
                )
            )
        }
        for (profile in profiles) {
            val selected = profile.id == selectedProfileId
            val card = LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                background = rounded(
                    surface, if (selected) accent else border, 14,
                )
                setPadding(dp(14), dp(12), dp(14), dp(12))
                layoutParams = LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                ).apply { bottomMargin = dp(12) }
            }
            card.addView(
                label(
                    profile.name + if (selected) {
                        t("  •  terpilih", "  •  selected")
                    } else {
                        ""
                    },
                    16f, textMain, true,
                )
            )
            card.addView(label(profileSummary(profile), 12.5f, textDim))
            val row = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                setPadding(0, dp(10), 0, 0)
            }
            if (!selected) {
                row.addView(smallButton(t("Pilih", "Select"), accent).apply {
                    setOnClickListener {
                        selectedProfileId = profile.id
                        saveSettings()
                        profilesDialog?.dismiss()
                        toast(
                            t(
                                "Profil ${profile.name} dipilih buat semua akun.",
                                "Profile ${profile.name} selected for all accounts.",
                            )
                        )
                        if (vpnEnabled) connectVpn() else refreshStatus()
                    }
                })
            }
            row.addView(smallButton(t("Ganti nama", "Rename")).apply {
                layoutParams = LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                ).apply { leftMargin = dp(8) }
                setOnClickListener { renameProfile(profile) }
            })
            row.addView(smallButton(t("Hapus", "Delete")).apply {
                setTextColor(danger)
                layoutParams = LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                ).apply { leftMargin = dp(8) }
                setOnClickListener {
                    AlertDialog.Builder(this@MainActivity)
                        .setTitle(t("Hapus profil ${profile.name}?", "Delete profile ${profile.name}?"))
                        .setMessage(
                            t(
                                "File .conf profil ini dihapus dari HP. Akun VPN di provider tidak terpengaruh.",
                                "This profile's .conf is deleted from the phone. Your provider account is unaffected.",
                            )
                        )
                        .setPositiveButton(t("Hapus", "Delete")) { _, _ ->
                            deleteProfile(profile)
                        }
                        .setNegativeButton(t("Batal", "Cancel"), null)
                        .show()
                }
            })
            card.addView(row)
            container.addView(card)
        }
        container.addView(menuButton(t("Impor file .conf", "Import .conf file")) {
            profilesDialog?.dismiss()
            startImportConf()
        })
        val scroll = ScrollView(this).apply {
            setBackgroundColor(bg)
            addView(container)
        }
        profilesDialog = AlertDialog.Builder(this)
            .setTitle(t("Kelola profil VPN", "Manage VPN profiles"))
            .setView(scroll)
            .setNegativeButton(t("Tutup", "Close"), null)
            .create()
        profilesDialog?.show()
    }

    private fun renameProfile(profile: VpnProfile) {
        val input = EditText(this).apply {
            setText(profile.name)
            setSelection(profile.name.length)
            setTextColor(textMain)
        }
        AlertDialog.Builder(this)
            .setTitle(t("Ganti nama profil", "Rename profile"))
            .setView(input)
            .setPositiveButton(t("Simpan", "Save")) { _, _ ->
                val name = input.text.toString().trim().take(40)
                if (name.isNotBlank()) {
                    profile.name = name
                    saveSettings()
                }
                profilesDialog?.dismiss()
                showProfiles()
                refreshStatus()
            }
            .setNegativeButton(t("Batal", "Cancel"), null)
            .show()
    }

    private fun deleteProfile(profile: VpnProfile) {
        val wasSelected = profile.id == selectedProfileId
        profiles.removeAll { it.id == profile.id }
        profileFile(profile.id).delete()
        if (wasSelected) {
            selectedProfileId = profiles.firstOrNull()?.id
        }
        saveSettings()
        profilesDialog?.dismiss()
        if (wasSelected && vpnEnabled) {
            if (selectedProfile() != null) {
                connectVpn()
            } else {
                vpnStatus = VpnStatus.FAILED
                vpnMessage = t(
                    "Profil VPN terpilih dihapus dan tidak ada profil lain. Impor file .conf, atau matikan saklar VPN.",
                    "The selected VPN profile was deleted and none remain. Import a .conf, or turn the VPN switch off.",
                )
                io.execute { systemTunnel.stop() }
                teardownEngine()
                refreshStatus()
                showBlockedOverlay()
            }
        } else {
            showProfiles()
            refreshStatus()
        }
    }

    // ---------- settings menu actions ----------

    private fun infoDialog(title: String, message: String) {
        AlertDialog.Builder(this)
            .setTitle(title)
            .setMessage(message)
            .setPositiveButton(t("Tutup", "Close"), null)
            .show()
    }

    private fun showPrivacy() {
        val account = active()
        AlertDialog.Builder(this)
            .setTitle(t("Privasi", "Privacy"))
            .setMessage(
                t(
                    "Sesi tiap akun kepisah total: cookie, storage, dan cache akun satu tidak bisa dibaca akun lain.\n\n" +
                        "VPN satu buat seluruh aplikasi dan hanya trafik Z Deck yang masuk tunnel; aplikasi lain di HP tetap IP aslinya.\n\n" +
                        "File .conf tersimpan privat di dalam aplikasi, tidak pernah ditampilkan atau dikirim ke mana pun.",
                    "Each account's session is fully separate: cookies, storage, and cache cannot be read by another account.\n\n" +
                        "One VPN for the whole app, and only Z Deck traffic enters the tunnel; other apps keep their real IP.\n\n" +
                        ".conf files stay private inside the app and are never shown or sent anywhere.",
                )
            )
            .setPositiveButton(t("Kelola akun", "Manage accounts")) { _, _ ->
                showAccountsPanel()
            }
            .setNeutralButton(
                t(
                    "Hapus sesi ${account?.name ?: "akun aktif"}",
                    "Clear ${account?.name ?: "active account"} session",
                )
            ) { _, _ ->
                if (account != null) clearAccountSession(account)
            }
            .setNegativeButton(t("Tutup", "Close"), null)
            .show()
    }

    private fun clearAccountSession(account: Account) {
        AlertDialog.Builder(this)
            .setTitle(t("Hapus sesi ${account.name}?", "Clear ${account.name} session?"))
            .setMessage(
                t(
                    "Login ${account.name} di HP ini dihapus dan akun itu minta login lagi dari awal. Akun Muse-nya sendiri tidak terhapus.",
                    "${account.name}'s login on this phone is removed and it will ask to sign in again. The Muse account itself is not deleted.",
                )
            )
            .setPositiveButton(t("Hapus sesi", "Clear session")) { _, _ ->
                teardownEngine()
                if (multiProfileSupported()) {
                    try {
                        ProfileStore.getInstance().deleteProfile(profileName(account.id))
                    } catch (_: Exception) {
                    }
                }
                openAccount(account.id)
            }
            .setNegativeButton(t("Batal", "Cancel"), null)
            .show()
    }

    private fun runLeakTest() {
        toast(t("Tes kebocoran jalan…", "Running leak test…"))
        io.execute {
            try {
                val ip = IpProbe.probe()
                mainHandler.post {
                    exitIp = ip
                    val verdict = when {
                        !vpnEnabled -> t(
                            "VPN mati, jadi IP ini memang IP asli HP. Nyalakan VPN lalu tes lagi buat membuktikan IP berubah.",
                            "VPN is off, so this is the phone's real IP. Turn VPN on and test again to prove the IP changes.",
                        )
                        vpnStatus != VpnStatus.CONNECTED -> t(
                            "VPN belum terhubung terbukti, akun masih ditahan. IP di atas belum bisa dipercaya sebagai IP keluar VPN.",
                            "VPN is not proven connected yet; accounts are still held.",
                        )
                        directIp != null && ip == directIp -> t(
                            "BOCOR: IP keluar sama dengan IP langsung. Akun dihentikan supaya tidak jalan lewat IP asli.",
                            "LEAK: exit IP equals the direct IP. Accounts are stopped.",
                        )
                        else -> t(
                            "Aman: IP keluar beda dari IP langsung" +
                                (directIp?.let { " ($it)" } ?: "") +
                                ", trafik Z Deck lewat tunnel.",
                            "Safe: exit IP differs from the direct IP; Z Deck traffic goes through the tunnel.",
                        )
                    }
                    if (vpnEnabled && vpnStatus == VpnStatus.CONNECTED &&
                        directIp != null && ip == directIp
                    ) {
                        vpnStatus = VpnStatus.FAILED
                        vpnMessage = verdict
                        io.execute { systemTunnel.stop() }
                        teardownEngine()
                        showBlockedOverlay()
                    }
                    refreshStatus()
                    infoDialog(
                        t("Tes kebocoran", "Leak test"),
                        "IP: $ip\n" +
                            t("Profil: ", "Profile: ") +
                            (selectedProfile()?.name ?: "-") +
                            "\n\n" + verdict,
                    )
                }
            } catch (e: Exception) {
                mainHandler.post {
                    infoDialog(
                        t("Tes kebocoran", "Leak test"),
                        t(
                            "Tidak bisa mengecek IP sekarang: ${e.message}",
                            "Could not check the IP right now: ${e.message}",
                        ),
                    )
                }
            }
        }
    }

    private fun showLanguage() {
        val options = arrayOf("Bahasa Indonesia", "English")
        val checked = if (language == "en") 1 else 0
        AlertDialog.Builder(this)
            .setTitle(t("Bahasa", "Language"))
            .setSingleChoiceItems(options, checked) { dialog, which ->
                language = if (which == 1) "en" else "id"
                saveSettings()
                dialog.dismiss()
                renderSidebar()
                refreshStatus()
                toast(
                    t(
                        "Bahasa aplikasi: Bahasa Indonesia. Halaman Muse mengikuti akunnya.",
                        "App language: English. The Muse page follows the account.",
                    )
                )
            }
            .setNegativeButton(t("Tutup", "Close"), null)
            .show()
    }

    private fun appVersion(): Pair<Int, String> {
        return try {
            val info = packageManager.getPackageInfo(packageName, 0)
            @Suppress("DEPRECATION")
            val code = info.versionCode
            code to (info.versionName ?: "?")
        } catch (_: Exception) {
            0 to "?"
        }
    }

    private fun checkUpdates(manual: Boolean = true) {
        if (manual) toast(t("Mengecek pembaruan…", "Checking for updates…"))
        io.execute {
            try {
                val conn = URL(
                    "https://api.github.com/repos/swnrikhy/z-deck/releases?per_page=30"
                ).openConnection() as HttpURLConnection
                conn.connectTimeout = 8_000
                conn.readTimeout = 8_000
                conn.setRequestProperty("User-Agent", "ZDeck/0.1")
                conn.setRequestProperty("Accept", "application/vnd.github+json")
                val body = conn.inputStream.bufferedReader().use { it.readText() }
                conn.disconnect()
                val releases = JSONArray(body)
                var bestRun = -1
                var bestUrl: String? = null
                var bestName = ""
                for (i in 0 until releases.length()) {
                    val rel = releases.getJSONObject(i)
                    val tag = rel.optString("tag_name")
                    val run = tag.removePrefix("android-build-").toIntOrNull()
                        ?: continue
                    if (run <= bestRun) continue
                    val assets = rel.optJSONArray("assets") ?: continue
                    for (j in 0 until assets.length()) {
                        val asset = assets.getJSONObject(j)
                        val name = asset.optString("name")
                        if (name.endsWith(".apk")) {
                            bestRun = run
                            bestName = name
                            bestUrl = asset.optString("browser_download_url")
                        }
                    }
                }
                val (code, versionName) = appVersion()
                mainHandler.post {
                    when {
                        bestRun < 0 -> if (manual) infoDialog(
                            t("Pembaruan", "Updates"),
                            t(
                                "Belum ada rilis Android yang terbaca. Versi terpasang: $versionName.",
                                "No Android release found. Installed version: $versionName.",
                            ),
                        )
                        bestRun > code -> {
                            val url = bestUrl
                            AlertDialog.Builder(this)
                                .setTitle(t("Pembaruan tersedia", "Update available"))
                                .setMessage(
                                    t(
                                        "Versi baru: $bestName\nVersi terpasang: $versionName\n\nUnduh lalu ketuk file-nya buat update, data akun dan profil VPN tetap.",
                                        "New version: $bestName\nInstalled: $versionName\n\nDownload and tap the file to update; accounts and VPN profiles stay.",
                                    )
                                )
                                .setPositiveButton(t("Unduh", "Download")) { _, _ ->
                                    if (url != null) {
                                        try {
                                            startActivity(
                                                Intent(Intent.ACTION_VIEW, Uri.parse(url))
                                            )
                                        } catch (_: Exception) {
                                        }
                                    }
                                }
                                .setNegativeButton(t("Nanti", "Later"), null)
                                .show()
                        }
                        else -> if (manual) infoDialog(
                            t("Pembaruan", "Updates"),
                            t(
                                "Sudah versi terbaru ($versionName).",
                                "Already on the latest version ($versionName).",
                            ),
                        )
                    }
                }
            } catch (e: Exception) {
                mainHandler.post {
                    if (manual) infoDialog(
                        t("Pembaruan", "Updates"),
                        t(
                            "Tidak bisa mengecek pembaruan sekarang: ${e.message}",
                            "Could not check for updates: ${e.message}",
                        ),
                    )
                }
            }
        }
    }

    private fun showDiagnostics() {
        val (code, versionName) = appVersion()
        val lines = listOf(
            "Z Deck Android $versionName (build $code)",
            t("Akun: ${accounts.size}, aktif: ${active()?.name ?: "-"}",
                "Accounts: ${accounts.size}, active: ${active()?.name ?: "-"}"),
            t(
                "Isolasi sesi per akun: " + (
                    if (multiProfileSupported()) "didukung WebView"
                    else "TIDAK didukung WebView"
                    ),
                "Per-account session isolation: " + (
                    if (multiProfileSupported()) "supported" else "NOT supported"
                    ),
            ),
            t("VPN: ${if (vpnEnabled) "nyala" else "mati"} • $vpnStatus",
                "VPN: ${if (vpnEnabled) "on" else "off"} • $vpnStatus"),
            t("Profil terpilih: ${selectedProfile()?.name ?: "-"}",
                "Selected profile: ${selectedProfile()?.name ?: "-"}"),
            "IP: ${exitIp ?: "-"}",
            t("IP langsung tercatat: ${directIp ?: "-"}",
                "Recorded direct IP: ${directIp ?: "-"}"),
            t("Tunnel sistem aktif: ${systemTunnel.isUp()}",
                "System tunnel up: ${systemTunnel.isUp()}"),
        )
        infoDialog(t("Diagnostik", "Diagnostics"), lines.joinToString("\n"))
    }

    private fun showDownloads() {
        AlertDialog.Builder(this)
            .setTitle(t("Unduhan", "Downloads"))
            .setMessage(
                t(
                    "File yang diunduh dari halaman Muse masuk folder Unduhan HP biasa (bukan folder custom), lengkap dengan notifikasi selesai dari Android.",
                    "Files downloaded from the Muse page go to the phone's Downloads folder, with Android's completion notification.",
                )
            )
            .setPositiveButton(t("Buka folder Unduhan", "Open Downloads")) { _, _ ->
                try {
                    startActivity(Intent(DownloadManager.ACTION_VIEW_DOWNLOADS))
                } catch (_: Exception) {
                    toast(t("Folder Unduhan tidak bisa dibuka.", "Downloads could not open."))
                }
            }
            .setNegativeButton(t("Tutup", "Close"), null)
            .show()
    }

    private fun showNotifications() {
        val stateText = if (approvalNotify) {
            t("Notifikasi approval: NYALA.", "Approval notifications: ON.")
        } else {
            t("Notifikasi approval: MATI.", "Approval notifications: OFF.")
        }
        AlertDialog.Builder(this)
            .setTitle(t("Notifikasi", "Notifications"))
            .setMessage(
                stateText + "\n\n" + t(
                    "Z Deck mengecek halaman Muse akun yang lagi dibuka dan akun lain yang tidak tidur. Begitu kartu approval/persetujuan muncul, HP bunyi notifikasi, dan akun lain yang ada balasan/approval menunggu dapat badge angka di sidebar. Aplikasinya jangan ditutup total. Selain itu hanya ikon VPN Android selama tunnel menyala, dan notifikasi unduhan selesai.",
                    "Z Deck watches the open account and other awake accounts. When an approval card appears, the phone sounds a notification, and other accounts with a reply/approval waiting get a number badge in the sidebar. The app must not be closed entirely. Otherwise only Android's VPN icon and download-complete notifications.",
                )
            )
            .setPositiveButton(
                if (approvalNotify) t("Matikan", "Turn off")
                else t("Nyalakan", "Turn on")
            ) { _, _ ->
                approvalNotify = !approvalNotify
                approvalSeen.clear()
                saveSettings()
                if (approvalNotify) {
                    createApprovalChannel()
                    requestNotificationPermission()
                    toast(t(
                        "Notifikasi approval nyala.",
                        "Approval notifications on.",
                    ))
                } else {
                    toast(t("Notifikasi approval mati.", "Approval notifications off."))
                }
            }
            .setNeutralButton(
                t("Pengaturan notifikasi aplikasi", "App notification settings")
            ) { _, _ ->
                try {
                    startActivity(
                        Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).apply {
                            putExtra(Settings.EXTRA_APP_PACKAGE, packageName)
                        }
                    )
                } catch (_: Exception) {
                }
            }
            .setNegativeButton(t("Tutup", "Close"), null)
            .show()
    }

    private fun showTour() {
        infoDialog(
            t("Tour Z Deck", "Z Deck tour"),
            t(
                "1. Ikon hamburger di kiri atas membuka sidebar.\n\n" +
                    "2. Ketuk nama akun buat gonta-ganti akun tanpa login ulang; sesi tiap akun kepisah.\n\n" +
                    "3. Jalur internet: satu VPN buat semua akun. Impor file .conf, pilih profilnya, nyalakan saklar VPN. Android minta izin VPN sekali.\n\n" +
                    "4. Selama VPN menyala hanya trafik Z Deck yang masuk tunnel, aplikasi lain tetap IP aslinya.\n\n" +
                    "5. Tes kebocoran membuktikan IP keluar sudah berubah.",
                "1. The hamburger icon opens the sidebar.\n\n" +
                    "2. Tap an account name to switch without signing in again; sessions stay separate.\n\n" +
                    "3. Internet route: one VPN for all accounts. Import a .conf, pick the profile, turn the VPN switch on. Android asks permission once.\n\n" +
                    "4. While VPN is on, only Z Deck traffic enters the tunnel.\n\n" +
                    "5. The leak test proves the exit IP changed.",
            ),
        )
    }

    // ---------- manage accounts (from Privasi) ----------

    private fun showAccountsPanel() {
        val drafts = accounts.map { it.copy() }.toMutableList()
        val container = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(16), dp(8), dp(16), dp(8))
            setBackgroundColor(bg)
        }
        container.addView(
            label(
                t(
                    "Nama dan status tidur tiap akun. VPN tidak diatur di sini: satu VPN buat semua akun, di sidebar.",
                    "Each account's name and sleep state. VPN is not set here: one VPN for all accounts, in the sidebar.",
                ),
                12.5f, textDim,
            ).apply { setPadding(0, 0, 0, dp(12)) }
        )
        val nameInputs = mutableListOf<EditText>()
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
            nameInputs.add(nameInput)
            card.addView(nameInput)
            val row = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                setPadding(0, dp(10), 0, 0)
            }
            row.addView(
                smallButton(
                    if (draft.sleeping) t("Bangunkan", "Wake") else t("Tidurkan", "Sleep")
                ).apply {
                    setOnClickListener {
                        draft.sleeping = !draft.sleeping
                        text = if (draft.sleeping) {
                            t("Bangunkan", "Wake")
                        } else {
                            t("Tidurkan", "Sleep")
                        }
                    }
                }
            )
            row.addView(smallButton(t("Hapus akun", "Delete account")).apply {
                setTextColor(danger)
                layoutParams = LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                ).apply { leftMargin = dp(8) }
                setOnClickListener {
                    AlertDialog.Builder(this@MainActivity)
                        .setTitle(t("Hapus ${draft.name}?", "Delete ${draft.name}?"))
                        .setMessage(
                            t(
                                "Profil login dan sesi akun ini dihapus dari HP. Akun Muse-nya sendiri tidak terhapus, profil VPN juga tetap.",
                                "This account's login profile and session are removed from the phone. The Muse account and VPN profiles stay.",
                            )
                        )
                        .setPositiveButton(t("Hapus", "Delete")) { _, _ ->
                            deleteAccount(draft.id)
                            accountsDialog?.dismiss()
                            showAccountsPanel()
                        }
                        .setNegativeButton(t("Batal", "Cancel"), null)
                        .show()
                }
            })
            card.addView(row)
            container.addView(card)
        }
        val scroll = ScrollView(this).apply {
            setBackgroundColor(bg)
            addView(container)
        }
        accountsDialog = AlertDialog.Builder(this)
            .setTitle(t("Kelola akun", "Manage accounts"))
            .setView(scroll)
            .setPositiveButton(t("Simpan semua", "Save all")) { _, _ ->
                var activeChanged = false
                for (i in drafts.indices) {
                    val draft = drafts[i]
                    draft.name = nameInputs[i].text.toString().trim()
                        .ifBlank { draft.name }
                    val real = accounts.firstOrNull { it.id == draft.id } ?: continue
                    if (real.id == activeId && real.sleeping != draft.sleeping) {
                        activeChanged = true
                    }
                    real.name = draft.name
                    real.sleeping = draft.sleeping
                }
                saveAccounts()
                renderSidebar()
                refreshStatus()
                if (activeChanged) activeId?.let { openAccount(it) }
                toast(t("Pengaturan tersimpan.", "Settings saved."))
            }
            .setNegativeButton(t("Tutup", "Close"), null)
            .create()
        accountsDialog?.show()
    }

    private fun deleteAccount(id: String) {
        val wasActive = id == activeId
        if (wasActive) {
            generation++
            teardownEngine()
            activeId = null
        }
        accounts.removeAll { it.id == id }
        legacyVaultFile(id).delete()
        if (multiProfileSupported()) {
            try {
                ProfileStore.getInstance().deleteProfile(profileName(id))
            } catch (_: Exception) {
            }
        }
        saveAccounts()
        renderSidebar()
        refreshStatus()
        if (wasActive) {
            val next = accounts.firstOrNull()
            if (next != null) {
                openAccount(next.id)
            } else {
                showOverlay(
                    t(
                        "Belum ada akun. Tambah akun lewat sidebar (ikon hamburger).",
                        "No accounts yet. Add one from the sidebar (hamburger icon).",
                    ),
                    null, null,
                )
            }
        }
    }
}
