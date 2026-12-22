// Z Deck shell UI (vanilla JS, no build step).
// Talks to Rust through Tauri commands; account pages themselves are
// native webviews placed by Rust over #content — this script only
// reports the content rect via set_bounds (0x0 while settings is open,
// which hides the native view so the panel is visible).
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

let state = { accounts: [], activeId: null };
let settingsOpen = false;
let deleteArmed = false;
let prevStatus = new Map();
let toastTimer = null;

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

// ------------------------------------------------------------- bounds sync

function reportBounds() {
  if (settingsOpen) {
    invoke("set_bounds", { x: 0, y: 0, width: 0, height: 0 }).catch(() => {});
    return;
  }
  const rect = $("content").getBoundingClientRect();
  invoke("set_bounds", {
    x: rect.x,
    y: rect.y,
    width: rect.width,
    height: rect.height,
  }).catch(() => {});
}

// ------------------------------------------------------------------ render

function render() {
  // Toast on VPN transitions so the result of an import/reconnect is
  // visible even after the settings panel is closed.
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
    item.addEventListener("click", async () => {
      if (account.id !== state.activeId) {
        state = await call("switch_account", { id: account.id });
        render();
        reportBounds();
      }
    });
    list.appendChild(item);
  }

  const active = activeAccount();
  $("active-name").textContent = active ? active.name : "Belum ada akun";
  const badge = $("active-badge");
  if (active) {
    badge.hidden = false;
    badge.textContent = routeBadge(active);
    badge.className = "badge"
      + (active.routeMode !== "wireguard" ? " direct" : "")
      + (active.status === "blocked" ? " blocked" : "");
    $("active-status").textContent = STATUS_TEXT[active.status] || "";
  } else {
    badge.hidden = true;
    $("active-status").textContent = "";
  }
  $("reload").disabled = !active || active.sleeping;
  $("sleep-toggle").disabled = !active;
  $("sleep-toggle").textContent = active && active.sleeping ? "Bangunkan" : "Tidurkan";
  $("open-settings").disabled = !active;

  renderPlaceholder(active);
  if (settingsOpen) renderSettings(active);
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

  if (!active) {
    add("h2", "Selamat datang di Z Deck");
    add("p", "Tambah akun pertama kamu, lalu login Gmail di halaman Muse-nya. " +
      "Akun berikutnya tinggal klik di sidebar — tidak perlu login ulang, " +
      "dan tiap akun bisa punya VPN negaranya sendiri.");
    addButton("+ Tambah akun", () => $("add-account").click(), true);
    return;
  }
  if (active.sleeping) {
    add("h2", `${active.name} sedang tidur`);
    add("p", "Webview dan tunnel-nya dimatikan buat hemat memori. Login-nya tetap tersimpan.");
    addButton("Bangunkan", async () => {
      state = await call("set_sleeping", { id: active.id, sleeping: false });
      render(); reportBounds();
    }, true);
    return;
  }
  if (active.status === "connecting") {
    add("h2", "Menghubungkan VPN…");
    add("p", `Tunnel WireGuard untuk ${active.name} sedang disambungkan dan IP keluarnya dibuktikan. ` +
      "Selama belum terbukti, halaman akun ditahan supaya IP asli tidak bocor.");
    return;
  }
  if (active.status === "blocked") {
    add("h2", "Akun terblokir demi keamanan");
    add("p", active.error || "Tunnel VPN belum terbukti jalan, jadi halaman akun ditahan.", "error");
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
    return;
  }
  // direct / connected: native webview covers this placeholder.
  add("p", "Memuat Muse…");
}

// ---------------------------------------------------------------- settings

function renderSettings(active) {
  if (!active) return;
  $("settings-title").textContent = `Pengaturan — ${active.name}`;
  if (document.activeElement !== $("set-name")) $("set-name").value = active.name;
  if (document.activeElement !== $("set-label")) $("set-label").value = active.routeLabel || "";
  $("route-direct").checked = active.routeMode !== "wireguard";
  $("route-wireguard").checked = active.routeMode === "wireguard";
  $("route-wireguard").disabled = !active.hasConf;
  $("route-hint").textContent = active.hasConf
    ? "Konfigurasi WireGuard sudah tersimpan untuk akun ini. Impor file baru di bawah kalau mau ganti negara/provider."
    : "Belum ada konfigurasi WireGuard. Impor file .conf di bawah untuk menyalakan VPN akun ini.";
  const statusLine = active.sleeping
    ? "Akun sedang tidur."
    : `${STATUS_TEXT[active.status] || active.status}`
      + (active.exitIp ? ` — IP keluar ${active.exitIp}` : "")
      + (active.error ? ` — ${active.error}` : "");
  $("set-status").textContent = statusLine;
}

function setSettingsOpen(open) {
  settingsOpen = open;
  $("settings").hidden = !open;
  deleteArmed = false;
  const del = $("delete-account");
  del.textContent = "Hapus akun";
  del.classList.remove("armed");
  if (open) renderSettings(activeAccount());
  reportBounds();
}

// ------------------------------------------------------------------- wiring

$("add-account").addEventListener("click", async () => {
  const name = `Akun ${state.accounts.length + 1}`;
  state = await call("add_account", { name });
  render();
  reportBounds();
  setSettingsOpen(true);
  $("set-name").select();
});

$("reload").addEventListener("click", async () => {
  const active = activeAccount();
  if (active) await call("reload_account", { id: active.id });
});

$("sleep-toggle").addEventListener("click", async () => {
  const active = activeAccount();
  if (!active) return;
  state = await call("set_sleeping", { id: active.id, sleeping: !active.sleeping });
  render();
  reportBounds();
});

$("open-settings").addEventListener("click", () => setSettingsOpen(true));
$("close-settings").addEventListener("click", () => setSettingsOpen(false));

$("save-name").addEventListener("click", async () => {
  const active = activeAccount();
  if (!active) return;
  state = await call("rename_account", { id: active.id, name: $("set-name").value });
  render();
  toast("Nama akun disimpan.");
});

$("route-direct").addEventListener("change", async () => {
  const active = activeAccount();
  if (!active || active.routeMode === "direct") return;
  state = await call("set_route_direct", { id: active.id });
  render();
  toast(`${active.name} sekarang Langsung (tanpa VPN).`);
});

$("route-wireguard").addEventListener("change", async () => {
  const active = activeAccount();
  if (!active || active.routeMode === "wireguard") return;
  state = await call("set_route_wireguard", { id: active.id });
  render();
  toast(`Menyambungkan VPN ${active.name}…`);
});

$("import-conf").addEventListener("click", async (event) => {
  const active = activeAccount();
  if (!active) return;
  const file = $("set-conf-file").files[0];
  const pasted = $("set-conf-text").value.trim();
  let confText = pasted;
  if (file) {
    confText = await file.text();
  }
  if (!confText) {
    toast("Pilih file .conf dulu, atau tempel isinya.");
    return;
  }
  event.target.disabled = true;
  try {
    state = await call("import_wireguard", {
      id: active.id,
      label: $("set-label").value.trim() || "WireGuard",
      confText,
    });
    // Never keep key material sitting in the shell DOM.
    $("set-conf-text").value = "";
    $("set-conf-file").value = "";
    render();
    toast(active.sleeping
      ? "Konfigurasi tersimpan. VPN menyambung saat akun dibangunkan."
      : `Menyambungkan VPN ${active.name}…`);
  } catch (_) {
    // Rejection message already toasted; keep the input for fixing.
  } finally {
    event.target.disabled = false;
  }
});

$("test-ip").addEventListener("click", async (event) => {
  const active = activeAccount();
  if (!active) return;
  event.target.disabled = true;
  $("test-result").textContent = "Mengecek…";
  try {
    const result = await call("test_ip", { id: active.id });
    $("test-result").textContent = result.ok
      ? `IP langsung: ${result.directIp || "tidak terbaca"} · IP keluar akun ini: ${result.exitIp}`
      : `Belum terbukti lewat VPN. IP langsung: ${result.directIp || "tidak terbaca"} · IP keluar: ${result.exitIp || "tidak terbaca"}`;
    state = await invoke("get_state");
    render();
  } catch (_) {
    $("test-result").textContent = "";
  } finally {
    event.target.disabled = false;
  }
});

$("delete-account").addEventListener("click", async (event) => {
  const active = activeAccount();
  if (!active) return;
  if (!deleteArmed) {
    deleteArmed = true;
    event.target.textContent = `Yakin hapus ${active.name}? Klik lagi`;
    event.target.classList.add("armed");
    return;
  }
  state = await call("remove_account", { id: active.id });
  setSettingsOpen(false);
  render();
  reportBounds();
  toast("Akun dihapus.");
});

window.addEventListener("resize", reportBounds);
new ResizeObserver(reportBounds).observe($("content"));

listen("state-changed", (event) => {
  state = event.payload;
  render();
  reportBounds();
});
listen("refit-bounds", reportBounds);

(async () => {
  state = await invoke("get_state");
  render();
  reportBounds();
})();
