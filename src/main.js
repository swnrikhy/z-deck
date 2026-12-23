// Z Deck shell UI (vanilla JS, no build step).
//
// The open account's REAL muse.ai page fills the content area
// (owner correction 2026-12-22, same as Android): no recreated
// chat, no group chat, no bottom navigation. Sidebar switches
// accounts without re-login; each account keeps its isolated
// profile and its own VPN route on macOS. Settings follow the
// Muse Deck concept where it makes sense on Mac (Jalur internet,
// Privasi, Tes kebocoran, Bahasa, Pembaruan, Diagnostik, Unduhan,
// Notifikasi, Ulangi tour), with one central panel holding every
// account. Appearance matches the approved Android layout: dark
// top bar (hamburger, active account name, VPN status at right),
// hamburger opens the account sidebar, no bottom navigation.
// Android extras ported 2026-12-23: approval notifications,
// sidebar number badges, automatic update check, remember last
// account (persisted active id), reload + video-fullscreen buttons
// in the top bar, dark/light follows the system, downloads land in
// the Mac Downloads folder including blob: links.
"use strict";

const invoke = window.__TAURI__.core.invoke;
const listen = window.__TAURI__.event.listen;

const STATUS_TEXT = {
  direct: "Langsung",
  connecting: "Menghubungkan VPN…",
  connected: "VPN terhubung",
  blocked: "Terblokir",
  sleeping: "Tidur",
};

let state = { accounts: [], activeId: null, approvalNotify: true, build: 0 };
let settingsOpen = false;
let sidebarOpen = false;
let language = localStorage.getItem("zdeck-language") || "id";
let updateInfo = null;

const I18N = {
  id: { switchAccount: "Ganti akun", addAccount: "+ Tambah akun",
    internetRoute: "Jalur internet", importManageVpn: "Impor file .conf / Kelola VPN",
    settings: "Pengaturan", privacy: "Privasi", leakTest: "Tes kebocoran",
    language: "Bahasa", updates: "Pembaruan", diagnostics: "Diagnostik",
    downloads: "Unduhan", notifications: "Notifikasi", tour: "Ulangi tour",
    close: "Tutup", noAccount: "Belum ada akun" },
  en: { switchAccount: "Switch account", addAccount: "+ Add account",
    internetRoute: "Internet route", importManageVpn: "Import .conf / Manage VPN",
    settings: "Settings", privacy: "Privacy", leakTest: "Leak test",
    language: "Language", updates: "Updates", diagnostics: "Diagnostics",
    downloads: "Downloads", notifications: "Notifications", tour: "Replay tour",
    close: "Close", noAccount: "No account yet" },
};
function t(key) { return (I18N[language] || I18N.id)[key] || key; }
function applyLanguage() {
  document.querySelectorAll("[data-i18n]").forEach((node) => {
    node.textContent = t(node.dataset.i18n);
  });
  document.documentElement.lang = language;
}
let settingsSection = null;
let prevStatus = new Map();
let toastTimer = null;
const deleteArmed = new Set();

const $ = (id) => document.getElementById(id);

function activeAccount() {
  return state.accounts.find((a) => a.id === state.activeId) || null;
}

function routeBadge(account) {
  if (account.routeMode === "wireguard") {
    const label = account.routeLabel || "WireGuard";
    return account.exitIp ? `${label} • ${account.exitIp}` : label;
  }
  return "Langsung";
}

function viewable(account) {
  return account && !account.sleeping &&
    (account.status === "direct" || account.status === "connected");
}

function toast(message) {
  const el = $("toast");
  el.textContent = message;
  el.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { el.hidden = true; }, 6000);
}

async function call(command, args) {
  try {
    return await invoke(command, args);
  } catch (error) {
    toast(String(error));
    throw error;
  }
}

function reportBounds() {
  // Report layout state only; Rust computes the native account
  // view's rect from it, so the page can never paint over the
  // sidebar/topbar or keep a stale size after a window resize.
  invoke("set_layout", {
    sidebarOpen,
    settingsOpen,
    viewportW: window.innerWidth,
    viewportH: window.innerHeight,
  }).catch(() => {});
}

// ------------------------------------------------------------------ render

function render() {
  for (const account of state.accounts) {
    const before = prevStatus.get(account.id);
    if (before === "connecting" && account.status === "connected") {
      toast(`VPN ${account.name} terhubung. IP keluar: ${account.exitIp || "?"}.`);
    } else if (before === "connecting" && account.status === "blocked") {
      toast(`VPN ${account.name} gagal: ${account.error || "tidak diketahui"}`);
    }
    prevStatus.set(account.id, account.status);
  }

  const list = $("account-list");
  list.textContent = "";
  for (const account of state.accounts) {
    const item = document.createElement("button");
    item.type = "button";
    item.className = "account-item"
      + (account.id === state.activeId ? " active" : "")
      + (account.sleeping ? " sleeping" : "");
    item.setAttribute("role", "option");
    item.setAttribute("aria-selected", account.id === state.activeId ? "true" : "false");

    const avatar = document.createElement("span");
    avatar.className = "avatar";
    avatar.textContent = (account.name.trim()[0] || "?").toUpperCase();

    const meta = document.createElement("span");
    meta.className = "account-meta";
    const name = document.createElement("span");
    name.className = "account-name";
    name.textContent = account.name;
    const sub = document.createElement("span");
    sub.className = "account-sub";
    const dot = document.createElement("span");
    dot.className = `dot ${account.status}`;
    const subText = document.createElement("span");
    subText.textContent = `${routeBadge(account)} · ${STATUS_TEXT[account.status] || account.status}`;
    sub.append(dot, subText);
    meta.append(name, sub);
    item.append(avatar, meta);
    if (account.badge > 0 && account.id !== state.activeId) {
      const badge = document.createElement("span");
      badge.className = "count-badge";
      badge.textContent = String(account.badge);
      badge.title = "Ada balasan/approval menunggu di akun ini";
      item.appendChild(badge);
    }
    item.addEventListener("click", async () => {
      setSidebarOpen(false);
      if (account.id !== state.activeId) {
        state = await call("switch_account", { id: account.id });
        render();
        reportBounds();
      }
    });
    list.appendChild(item);
  }

  const active = activeAccount();
  $("active-name").textContent = active ? active.name : t("noAccount");
  const statusEl = $("active-status");
  if (!active) {
    statusEl.textContent = "";
    statusEl.className = "vpn-status idle";
  } else if (active.status === "connected") {
    statusEl.textContent = "● VPN terhubung";
    statusEl.className = "vpn-status";
  } else if (active.status === "direct") {
    statusEl.textContent = "● Langsung";
    statusEl.className = "vpn-status";
  } else if (active.status === "connecting") {
    statusEl.textContent = "● VPN menyambung…";
    statusEl.className = "vpn-status warn";
  } else if (active.sleeping) {
    statusEl.textContent = "● Tidur";
    statusEl.className = "vpn-status warn";
  } else {
    statusEl.textContent = "● Terblokir";
    statusEl.className = "vpn-status bad";
  }
  $("reload").disabled = !active || active.sleeping;
  $("fullscreen").disabled = !active || active.sleeping;
  $("leak-test").disabled = !active || active.sleeping;

  // Jalur internet (akun aktif; di Mac VPN tetap per akun).
  const routeStatus = $("route-status");
  const routeDetail = $("route-detail");
  if (!active) {
    routeStatus.textContent = "Belum ada akun";
    routeStatus.className = "route-status";
    routeDetail.textContent = "Tambah akun dulu, lalu atur VPN-nya di Pengaturan.";
  } else if (active.status === "connected") {
    routeStatus.textContent = "● VPN terhubung";
    routeStatus.className = "route-status ok";
    routeDetail.textContent =
      `${active.name} · ${active.routeLabel || "WireGuard"}` +
      (active.exitIp ? ` · IP: ${active.exitIp}` : "");
  } else if (active.status === "direct") {
    routeStatus.textContent = "● Langsung";
    routeStatus.className = "route-status ok";
    routeDetail.textContent = `${active.name} tanpa VPN, IP asli. VPN per akun bisa dinyalakan di Pengaturan.`;
  } else if (active.status === "connecting") {
    routeStatus.textContent = "● VPN menyambung…";
    routeStatus.className = "route-status warn";
    routeDetail.textContent = `${active.name} ditahan sampai IP keluar terbukti, supaya IP asli tidak bocor.`;
  } else if (active.sleeping) {
    routeStatus.textContent = "● Tidur";
    routeStatus.className = "route-status warn";
    routeDetail.textContent = `${active.name} sedang tidur, tunnel-nya mati.`;
  } else {
    routeStatus.textContent = "● Terblokir";
    routeStatus.className = "route-status bad";
    routeDetail.textContent = active.error || `${active.name} ditahan, VPN belum terbukti jalan.`;
  }

  renderPlaceholder(active);
  if (settingsOpen) updateSettingsStatus();
}

function renderPlaceholder(active) {
  const box = $("placeholder");
  box.textContent = "";
  const add = (tag, text, className) => {
    const el = document.createElement(tag);
    el.textContent = text;
    if (className) el.className = className;
    box.appendChild(el);
    return el;
  };
  const addButton = (text, onClick, primary) => {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.textContent = text;
    if (primary) btn.className = "primary";
    btn.addEventListener("click", onClick);
    box.appendChild(btn);
    return btn;
  };

  let show = true;
  if (!active) {
    add("h2", "Selamat datang di Z Deck");
    add("p", "Tambah akun pertama kamu, login Gmail di halaman Muse aslinya " +
      "yang tampil di sini. Akun berikutnya tinggal klik di sidebar — " +
      "tidak perlu login ulang, dan tiap akun bisa punya VPN negaranya sendiri.");
    addButton("+ Tambah akun", () => $("add-account").click(), true);
  } else if (active.sleeping) {
    add("h2", `${active.name} sedang tidur`);
    add("p", "Halaman dan tunnel-nya dimatikan buat hemat memori. Login-nya tetap tersimpan.");
    addButton("Bangunkan", async () => {
      state = await call("set_sleeping", { id: active.id, sleeping: false });
      render(); reportBounds();
    }, true);
  } else if (active.status === "connecting") {
    add("h2", "Menghubungkan VPN…");
    add("p", `Tunnel WireGuard untuk ${active.name} sedang disambungkan dan IP keluarnya dibuktikan. ` +
      "Selama belum terbukti, halaman akun ini ditahan supaya IP asli tidak bocor.");
  } else if (active.status === "blocked") {
    add("h2", "Akun terblokir demi keamanan");
    add("p", active.error || "Tunnel VPN belum terbukti jalan, jadi halaman akun ini ditahan.", "error");
    add("p", "Akun lain tidak ikut terpengaruh. Coba sambung ulang, atau ganti rute akun ini jadi Langsung di Pengaturan.");
    addButton("Tes IP / sambung ulang", async (event) => {
      event.target.disabled = true;
      try {
        const result = await call("test_ip", { id: active.id });
        toast(result.ok
          ? `VPN terhubung. IP keluar: ${result.exitIp}.`
          : "Masih belum bisa dibuktikan lewat VPN.");
        state = await invoke("get_state");
      } catch (_) { /* toast already shown */ }
      render(); reportBounds();
    }, true);
  } else if (active.blank) {
    add("h2", "Halaman Muse belum tampil");
    add("p", `Halaman ${active.name} masih kosong setelah dimuat ulang ` +
      "beberapa kali. Coba muat ulang — login-nya tetap di dalam " +
      "Z Deck, tidak dilempar ke browser luar.");
    addButton("Muat ulang halaman Muse", async (event) => {
      event.target.disabled = true;
      try {
        state = await call("reload_account", { id: active.id });
      } catch (_) { /* toast already shown */ }
      render(); reportBounds();
    }, true);
  } else {
    show = false; // halaman Muse asli akun aktif yang tampil
  }
  box.hidden = !show;
}

// ------------------------------------------- one central settings panel

function el(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

function statusLine(account) {
  return account.sleeping
    ? "Akun sedang tidur."
    : `${STATUS_TEXT[account.status] || account.status}`
      + (account.exitIp ? ` — IP keluar ${account.exitIp}` : "")
      + (account.error ? ` — ${account.error}` : "");
}

function renderSettingsInfo() {
  const wrap = $("settings-info");
  wrap.textContent = "";
  if (settingsSection === "privacy") {
    const box = el("div", "info-box");
    box.appendChild(el("strong", null, "Privasi"));
    box.appendChild(el("p", "hint",
      "Login tiap akun kepisah total (profil browser sendiri-sendiri), " +
      "VPN tiap akun juga sendiri-sendiri di Mac. File .conf berisi kunci " +
      "privat, disimpan izin 0600 di Mac ini saja dan tidak pernah " +
      "ditampilkan lagi. Pixel pelacak ditolak diam-diam, tidak membuka " +
      "tab browser. Akun yang VPN-nya belum terbukti ditahan, tidak " +
      "dibuka lewat IP asli."));
    wrap.appendChild(box);
  } else if (settingsSection === "diagnostics") {
    const box = el("div", "info-box");
    box.appendChild(el("strong", null, "Diagnostik"));
    if (!state.accounts.length) {
      box.appendChild(el("p", "hint", "Belum ada akun."));
    }
    for (const account of state.accounts) {
      box.appendChild(el("p", "hint",
        `${account.name}: ${statusLine(account)} Rute: ${routeBadge(account)}.`));
    }
    wrap.appendChild(box);
  } else if (settingsSection === "language") {
    const box = el("div", "info-box");
    box.appendChild(el("strong", null, t("language")));
    box.appendChild(el("p", "hint",
      "Bahasa tampilan Z Deck (menu dan sidebar). Isi halaman Muse " +
      "mengikuti pengaturan akun Muse masing-masing."));
    const row = el("span", "field-row");
    for (const [value, label] of [["id", "Bahasa Indonesia"], ["en", "English"]]) {
      const btn = el("button", language === value ? "primary" : null, label);
      btn.type = "button";
      btn.addEventListener("click", () => {
        language = value;
        localStorage.setItem("zdeck-language", value);
        applyLanguage(); render(); renderSettings();
      });
      row.appendChild(btn);
    }
    box.appendChild(row);
    wrap.appendChild(box);
  } else if (settingsSection === "notifications") {
    const box = el("div", "info-box");
    box.appendChild(el("strong", null, t("notifications")));
    box.appendChild(el("p", "hint",
      `Notifikasi approval: ${state.approvalNotify ? "NYALA" : "MATI"}. ` +
      "Kalau kartu approval muncul di akun yang lagi dibuka atau akun " +
      "lain yang tidak tidur, Mac bunyi notifikasi. Akun tidur tidak " +
      "dicek, dan kalau Z Deck ditutup total notifikasinya ikut mati. " +
      "Balasan biasa tidak bunyi, cuma badge angka di sidebar."));
    const btn = el("button", "primary",
      state.approvalNotify ? "Matikan notifikasi approval" : "Nyalakan notifikasi approval");
    btn.type = "button";
    btn.addEventListener("click", async () => {
      state = await call("set_approval_notify", { enabled: !state.approvalNotify });
      render(); renderSettings();
      toast(state.approvalNotify
        ? "Notifikasi approval nyala." : "Notifikasi approval mati.");
    });
    box.appendChild(btn);
    wrap.appendChild(box);
  } else if (settingsSection === "downloads") {
    const box = el("div", "info-box");
    box.appendChild(el("strong", null, t("downloads")));
    box.appendChild(el("p", "hint",
      "File yang diunduh dari halaman Muse — gambar, video, dokumen, " +
      "termasuk link blob — masuk folder Unduhan Mac biasa (Downloads), " +
      "bukan folder custom. Nama file yang sudah ada tidak ditimpa."));
    const btn = el("button", "primary", "Buka folder Unduhan");
    btn.type = "button";
    btn.addEventListener("click", async () => {
      await call("open_downloads_folder");
    });
    box.appendChild(btn);
    wrap.appendChild(box);
  } else if (settingsSection === "updates") {
    const box = el("div", "info-box");
    box.appendChild(el("strong", null, t("updates")));
    const line = el("p", "hint", updateInfo
      ? (updateInfo.updateAvailable
          ? `Versi baru tersedia: ${updateInfo.latestName} (build ${updateInfo.latestBuild}). Versi terpasang build ${updateInfo.currentBuild || "?"}. Unduh DMG-nya, pasang berdampingan, jangan menimpa versi lama; data akun dan VPN tetap sama.`
          : `Sudah versi terbaru (build ${updateInfo.currentBuild || updateInfo.latestBuild}).`)
      : "Mengecek pembaruan…");
    box.appendChild(line);
    const row = el("span", "field-row");
    const checkBtn = el("button", null, "Cek lagi");
    checkBtn.type = "button";
    checkBtn.addEventListener("click", () => checkForUpdates(true));
    row.appendChild(checkBtn);
    if (updateInfo && updateInfo.updateAvailable && updateInfo.url) {
      const dlBtn = el("button", "primary", "Unduh DMG baru");
      dlBtn.type = "button";
      dlBtn.addEventListener("click", async () => {
        await call("open_update_url", { url: updateInfo.url });
        toast("Unduhan DMG dibuka di browser.");
      });
      row.appendChild(dlBtn);
    }
    box.appendChild(row);
    wrap.appendChild(box);
  } else if (settingsSection === "tour") {
    const box = el("div", "info-box");
    box.appendChild(el("strong", null, "Tour singkat"));
    box.appendChild(el("p", "hint",
      "1) Tambah akun lewat hamburger di kiri atas. 2) Login Gmail di " +
      "halaman Muse asli yang tampil. 3) Ganti akun tinggal klik " +
      "namanya di sidebar, tidak login ulang. 4) VPN per akun diatur " +
      "di panel ini: impor file .conf, lalu Tes kebocoran buat " +
      "membuktikan IP keluarnya. 5) Tombol ⛶ di bar atas bikin video " +
      "layar penuh mengikuti bentuk videonya."));
    wrap.appendChild(box);
  }
}

function renderSettings() {
  renderSettingsInfo();
  const wrap = $("settings-accounts");
  wrap.textContent = "";
  if (!state.accounts.length) {
    wrap.appendChild(el("p", "hint",
      "Belum ada akun. Tambah akun pertama di bawah, lalu login Gmail " +
      "di halaman Muse aslinya."));
    return;
  }
  for (const account of state.accounts) {
    wrap.appendChild(settingsCard(account));
  }
}

function updateSettingsStatus() {
  for (const account of state.accounts) {
    const line = document.querySelector(`[data-status-for="${account.id}"]`);
    if (line) line.textContent = statusLine(account);
  }
  if (settingsSection === "diagnostics") renderSettingsInfo();
}
function settingsCard(account) {
  const card = el("div", "account-settings");
  card.dataset.accountId = account.id;

  const head = el("div", "account-settings-head");
  const avatar = el("span", "avatar", (account.name.trim()[0] || "?").toUpperCase());
  const title = el("strong", null,
    account.name + (account.id === state.activeId ? " (aktif)" : ""));
  const sleepBtn = el("button", null, account.sleeping ? "Bangunkan" : "Tidurkan");
  sleepBtn.type = "button";
  sleepBtn.addEventListener("click", async () => {
    state = await call("set_sleeping",
      { id: account.id, sleeping: !account.sleeping });
    render(); renderSettings(); reportBounds();
  });
  head.append(avatar, title, sleepBtn);
  card.appendChild(head);

  // Name
  const nameField = el("label", "field");
  nameField.appendChild(el("span", null, "Nama akun"));
  const nameRow = el("span", "field-row");
  const nameInput = document.createElement("input");
  nameInput.type = "text";
  nameInput.maxLength = 40;
  nameInput.value = account.name;
  const saveName = el("button", null, "Simpan");
  saveName.type = "button";
  saveName.addEventListener("click", async () => {
    state = await call("rename_account", { id: account.id, name: nameInput.value });
    render(); renderSettings();
    toast("Nama akun disimpan.");
  });
  nameRow.append(nameInput, saveName);
  nameField.appendChild(nameRow);
  card.appendChild(nameField);

  // Route
  const routeField = el("fieldset", "field");
  routeField.appendChild(el("legend", null, "Jalur internet — rute akun ini"));
  for (const [value, label, desc] of [
    ["direct", "Langsung", "tanpa VPN, IP asli kamu."],
    ["wireguard", "WireGuard", "lewat tunnel VPN khusus akun ini saja."],
  ]) {
    const row = el("label", "radio-row");
    const radio = document.createElement("input");
    radio.type = "radio";
    radio.name = `route-${account.id}`;
    radio.value = value;
    radio.checked = account.routeMode === value;
    radio.disabled = value === "wireguard" && !account.hasConf;
    radio.addEventListener("change", async () => {
      if (account.routeMode === value) return;
      state = await call(
        value === "direct" ? "set_route_direct" : "set_route_wireguard",
        { id: account.id });
      render(); renderSettings(); reportBounds();
      toast(value === "direct"
        ? `${account.name} sekarang Langsung (tanpa VPN).`
        : `Menyambungkan VPN ${account.name}…`);
    });
    const text = el("span");
    const strong = el("strong", null, label);
    text.append(strong, document.createTextNode(` — ${desc}`));
    row.append(radio, text);
    routeField.appendChild(row);
  }
  routeField.appendChild(el("p", "hint", account.hasConf
    ? "Konfigurasi WireGuard sudah tersimpan untuk akun ini. Impor file baru di bawah kalau mau ganti negara/provider."
    : "Belum ada konfigurasi WireGuard. Impor file .conf di bawah untuk menyalakan VPN akun ini."));
  card.appendChild(routeField);

  // WireGuard import
  const confField = el("div", "field");
  confField.appendChild(el("span", null, "Konfigurasi WireGuard (.conf)"));
  const labelField = el("label", "field");
  labelField.appendChild(el("span", null, "Label negara/lokasi"));
  const labelInput = document.createElement("input");
  labelInput.type = "text";
  labelInput.maxLength = 40;
  labelInput.placeholder = "Mis. Belanda";
  labelInput.value = account.routeLabel || "";
  labelField.appendChild(labelInput);
  confField.appendChild(labelField);

  const fileField = el("label", "field");
  fileField.appendChild(el("span", null, "File .conf dari provider"));
  const fileInput = document.createElement("input");
  fileInput.type = "file";
  fileInput.accept = ".conf,text/plain";
  fileField.appendChild(fileInput);
  confField.appendChild(fileField);

  const details = document.createElement("details");
  details.appendChild(el("summary", null, "Atau tempel isi .conf di sini"));
  const confText = document.createElement("textarea");
  confText.rows = 6;
  confText.spellcheck = false;
  confText.placeholder = "[Interface]\nPrivateKey = ...\nAddress = ...";
  details.appendChild(confText);
  confField.appendChild(details);

  const importBtn = el("button", "primary", "Impor & hubungkan");
  importBtn.type = "button";
  importBtn.addEventListener("click", async () => {
    const file = fileInput.files[0];
    let text = confText.value.trim();
    if (file) text = await file.text();
    if (!text) {
      toast("Pilih file .conf dulu, atau tempel isinya.");
      return;
    }
    importBtn.disabled = true;
    try {
      state = await call("import_wireguard", {
        id: account.id,
        label: labelInput.value.trim() || "WireGuard",
        confText: text,
      });
      // Never keep key material sitting in the shell DOM.
      confText.value = "";
      fileInput.value = "";
      render(); renderSettings(); reportBounds();
      toast(account.sleeping
        ? "Konfigurasi tersimpan. VPN menyambung saat akun dibangunkan."
        : `Menyambungkan VPN ${account.name}…`);
    } catch (_) {
      // Rejection already toasted; keep input for fixing.
    } finally {
      importBtn.disabled = false;
    }
  });
  confField.appendChild(importBtn);
  confField.appendChild(el("p", "hint",
    "File .conf berisi kunci privat — perlakukan seperti password. " +
    "Isinya disimpan dengan izin file 0600 di komputer ini saja, tidak " +
    "pernah ditampilkan lagi. Provider yang bisa: Proton (termasuk " +
    "gratis), Windscribe, Surfshark, NordVPN, Mullvad. ExpressVPN dan " +
    "PIA tidak menyediakan .conf WireGuard manual, jadi tidak bisa."));
  card.appendChild(confField);

  // Status + test + delete
  const statusField = el("div", "field");
  statusField.appendChild(el("span", null, "Status"));
  const line = el("p", "status-line", statusLine(account));
  line.dataset.statusFor = account.id;
  statusField.appendChild(line);
  const testRow = el("span", "field-row");
  const testBtn = el("button", null, "Tes IP");
  testBtn.type = "button";
  const testResult = el("span", "hint");
  testBtn.addEventListener("click", async () => {
    testBtn.disabled = true;
    testResult.textContent = "Mengecek…";
    try {
      const result = await call("test_ip", { id: account.id });
      testResult.textContent = result.ok
        ? `IP langsung: ${result.directIp || "tidak terbaca"} · IP keluar akun ini: ${result.exitIp}`
        : `Belum terbukti lewat VPN. IP langsung: ${result.directIp || "tidak terbaca"} · IP keluar: ${result.exitIp || "tidak terbaca"}`;
      state = await invoke("get_state");
      render();
    } catch (_) {
      testResult.textContent = "";
    } finally {
      testBtn.disabled = false;
    }
  });
  testRow.append(testBtn, testResult);
  statusField.appendChild(testRow);
  card.appendChild(statusField);

  const danger = el("div", "danger-zone");
  const deleteBtn = el("button", "danger",
    deleteArmed.has(account.id)
      ? `Yakin hapus ${account.name}? Klik lagi`
      : "Hapus akun");
  deleteBtn.type = "button";
  if (deleteArmed.has(account.id)) deleteBtn.classList.add("armed");
  deleteBtn.addEventListener("click", async () => {
    if (!deleteArmed.has(account.id)) {
      deleteArmed.add(account.id);
      renderSettings();
      return;
    }
    deleteArmed.delete(account.id);
    state = await call("remove_account", { id: account.id });
    render(); renderSettings(); reportBounds();
    toast("Akun dihapus.");
  });
  danger.append(deleteBtn,
    el("span", "hint", "Login, profil, dan konfigurasi VPN akun ini ikut dihapus."));
  card.appendChild(danger);

  return card;
}


function setSettingsOpen(open, section) {
  settingsOpen = open;
  settingsSection = open ? (section || null) : null;
  $("settings").hidden = !open;
  deleteArmed.clear();
  if (open) renderSettings();
  reportBounds();
  requestAnimationFrame(reportBounds);
}

function setSidebarOpen(open) {
  sidebarOpen = open;
  $("sidebar").hidden = !open;
  reportBounds();
  // Re-report after layout settles so the native view never keeps
  // a stale rect from before the drawer opened/closed.
  requestAnimationFrame(reportBounds);
}

async function checkForUpdates(manual) {
  try {
    updateInfo = await invoke("check_updates");
    $("update-dot").hidden = !updateInfo.updateAvailable;
    if (updateInfo.updateAvailable) {
      toast(`Pembaruan Z Deck tersedia: ${updateInfo.latestName}. ` +
        "Buka hamburger → Pembaruan buat unduh DMG barunya.");
    } else if (manual) {
      toast("Sudah versi terbaru.");
    }
    if (settingsOpen && settingsSection === "updates") renderSettings();
  } catch (error) {
    if (manual) toast(`Tidak bisa mengecek pembaruan: ${error}`);
  }
}

// ------------------------------------------------------------------- wiring

async function addAccount() {
  const name = `Akun ${state.accounts.length + 1}`;
  state = await call("add_account", { name });
  // Langsung ke halaman Muse asli akun baru buat login, di dalam
  // aplikasi — bukan panel pengaturan, bukan browser luar. Nama
  // dan VPN diatur belakangan lewat hamburger → Pengaturan.
  settingsOpen = false;
  $("settings").hidden = true;
  sidebarOpen = false;
  $("sidebar").hidden = true;
  render();
  reportBounds();
  requestAnimationFrame(reportBounds);
  toast("Akun baru dibuat. Login Gmail di halaman Muse ini — " +
    "tetap di dalam Z Deck. Nama/VPN diatur lewat hamburger → Pengaturan.");
}

$("hamburger").addEventListener("click", () => setSidebarOpen(!sidebarOpen));
document.addEventListener("keydown", (event) => {
  if (event.key === "Escape") {
    if (settingsOpen) setSettingsOpen(false);
    else if (sidebarOpen) setSidebarOpen(false);
  }
});
$("add-account").addEventListener("click", addAccount);
$("settings-add-account").addEventListener("click", addAccount);
$("open-settings").addEventListener("click", () => setSettingsOpen(true));
$("close-settings").addEventListener("click", () => setSettingsOpen(false));
$("menu-privacy").addEventListener("click", () => setSettingsOpen(true, "privacy"));
$("menu-diagnostics").addEventListener("click", () => setSettingsOpen(true, "diagnostics"));
$("menu-language").addEventListener("click", () => setSettingsOpen(true, "language"));
$("menu-downloads").addEventListener("click", () => setSettingsOpen(true, "downloads"));
$("menu-notifications").addEventListener("click", () => setSettingsOpen(true, "notifications"));
$("menu-tour").addEventListener("click", () => setSettingsOpen(true, "tour"));
$("menu-updates").addEventListener("click", () => {
  setSettingsOpen(true, "updates");
  checkForUpdates(false);
});
$("leak-test").addEventListener("click", async (event) => {
  const active = activeAccount();
  if (!active) return;
  event.target.disabled = true;
  try {
    const result = await call("test_ip", { id: active.id });
    toast(result.ok
      ? `Tes kebocoran aman. IP langsung: ${result.directIp || "?"} · IP keluar ${active.name}: ${result.exitIp}.`
      : "Tes kebocoran: belum terbukti lewat VPN, akun ditahan.");
    state = await invoke("get_state");
  } catch (_) { /* toast already shown */ }
  render(); reportBounds();
});
$("reload").addEventListener("click", async () => {
  const active = activeAccount();
  if (active) {
    await call("reload_account", { id: active.id });
    toast("Halaman akun dimuat ulang.");
  }
});
$("fullscreen").addEventListener("click", async () => {
  const active = activeAccount();
  if (active) await call("video_fullscreen", { id: active.id });
});

window.addEventListener("resize", reportBounds);
new ResizeObserver(reportBounds).observe($("content"));

listen("state-changed", (event) => {
  state = event.payload;
  render();
  reportBounds();
});
listen("refit-bounds", reportBounds);
listen("shell-toast", (event) => toast(String(event.payload)));
listen("approval-alert", (event) => {
  toast(`Ada approval di ${event.payload}. Buka akun itu buat menyetujui.`);
});

(async () => {
  applyLanguage();
  state = await invoke("get_state");
  render();
  reportBounds();
  // Cek update otomatis, diam saja kalau sudah terbaru/gagal.
  setTimeout(() => checkForUpdates(false), 5000);
})();
