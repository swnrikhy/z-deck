// Z Deck shell UI (vanilla JS, no build step).
//
// The chat surface is Z Deck's own: sidebar account list, per-account
// message bubbles and composer rendered here. There is no group chat.
// Each account's muse.ai page still exists as a hidden native
// webview (own isolated profile, own VPN forwarder) acting as the
// engine; Rust drives it via eval and it reports back as `chat-event`s
// (see src-tauri/src/chat.rs). The native page is only shown on demand
// for sign-in / page-only features. Settings are ONE central panel
// holding every account, not a panel per account.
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
let engineVisibleId = null; // native page shown for this account
let prevStatus = new Map();
let toastTimer = null;
const deleteArmed = new Set();

// Per-account custom-chat state (shell-side only; the real
// conversation lives in the account's own Muse session).
const chats = new Map(); // id -> [{role, text, pending?}]
const chatStatus = new Map(); // id -> status line under composer
const sending = new Set(); // ids waiting for a reply
const chunkBuffers = new Map(); // `${id}:${kind}` -> {parts:[], total}

const $ = (id) => document.getElementById(id);

function activeAccount() {
  return state.accounts.find((a) => a.id === state.activeId) || null;
}

function accountById(id) {
  return state.accounts.find((a) => a.id === id) || null;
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

// ------------------------------------------------------------------- chat

function messagesOf(id) {
  if (!chats.has(id)) chats.set(id, []);
  return chats.get(id);
}

function renderChat() {
  const active = activeAccount();
  const box = $("messages");
  box.textContent = "";
  const notice = $("chat-notice");
  notice.hidden = true;
  notice.textContent = "";

  if (active) {
    const msgs = messagesOf(active.id);
    if (!msgs.length) {
      const empty = document.createElement("div");
      empty.className = "chat-empty";
      empty.textContent = viewable(active)
        ? `Chat ${active.name} tampil di sini, tampilan Z Deck sendiri. ` +
          "Tulis pesan di bawah buat mulai. Kalau akun ini belum login, " +
          "buka Halaman Muse asli dulu buat masuk."
        : "Akun ini belum siap chat.";
      box.appendChild(empty);
    }
    for (const msg of msgs) {
      const row = document.createElement("div");
      row.className = `msg-row ${msg.role}`;
      const bubble = document.createElement("div");
      bubble.className = "msg-bubble" + (msg.pending ? " pending" : "");
      bubble.textContent = msg.text || "…";
      row.appendChild(bubble);
      box.appendChild(row);
    }
    box.scrollTop = box.scrollHeight;
  }

  const canChat = viewable(active) && engineVisibleId !== (active && active.id);
  $("composer-input").disabled = !canChat;
  $("composer-send").disabled = !canChat || sending.has(active && active.id);
  $("composer-input").placeholder = active
    ? `Tulis pesan buat ${active.name}… (Enter kirim, Shift+Enter baris baru)`
    : "Tambah akun dulu…";
  $("chat-status").textContent = active ? (chatStatus.get(active.id) || "") : "";
}

function setChatStatus(id, text) {
  chatStatus.set(id, text);
  if (state.activeId === id) $("chat-status").textContent = text;
}

function showChatNotice(id, text, withEngineButton) {
  if (state.activeId !== id) return;
  const notice = $("chat-notice");
  notice.textContent = "";
  const span = document.createElement("span");
  span.textContent = text;
  notice.appendChild(span);
  if (withEngineButton) {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "primary";
    btn.textContent = "Buka halaman Muse asli";
    btn.addEventListener("click", () => setEngineVisible(id, true));
    notice.appendChild(btn);
  }
  notice.hidden = false;
}

async function syncHistory(id) {
  const account = accountById(id);
  if (!viewable(account) || sending.has(id)) return;
  try {
    await invoke("sync_chat_history", { id });
  } catch (_) {
    // Engine not ready yet; the empty-state text already explains
    // the sign-in fallback. No toast spam on every account switch.
  }
}

async function sendMessage() {
  const active = activeAccount();
  const input = $("composer-input");
  const text = input.value.trim();
  if (!active || !text || sending.has(active.id)) return;
  const id = active.id;
  messagesOf(id).push({ role: "user", text });
  messagesOf(id).push({ role: "assistant", text: "", pending: true });
  sending.add(id);
  input.value = "";
  setChatStatus(id, "Mengirim…");
  renderChat();
  try {
    await invoke("send_chat_message", { id, message: text });
  } catch (error) {
    sending.delete(id);
    const msgs = messagesOf(id);
    if (msgs.length && msgs[msgs.length - 1].pending) msgs.pop();
    setChatStatus(id, "");
    toast(String(error));
    renderChat();
  }
}

// Chunked chat-event payloads (partial / reply / history) arrive as
// seq/total pieces; assemble before applying.
function assemble(event) {
  const key = `${event.accountId}:${event.kind}`;
  if (!event.total || event.total <= 1) return event.text;
  let buf = chunkBuffers.get(key);
  if (!buf || buf.total !== event.total) {
    buf = { parts: new Array(event.total).fill(null), total: event.total };
    chunkBuffers.set(key, buf);
  }
  buf.parts[event.seq] = event.text;
  if (buf.parts.some((p) => p === null)) return null;
  chunkBuffers.delete(key);
  return buf.parts.join("");
}

function pendingBubble(id) {
  const msgs = messagesOf(id);
  const last = msgs[msgs.length - 1];
  return last && last.pending ? last : null;
}

function onChatEvent(event) {
  const id = event.accountId;
  const account = accountById(id);
  if (!account) return;

  if (event.kind === "sent") {
    setChatStatus(id, `Terkirim ke ${account.name}, menunggu balasan…`);
    return;
  }
  if (event.kind === "partial" || event.kind === "reply") {
    const text = assemble(event);
    if (text === null) return;
    let bubble = pendingBubble(id);
    if (!bubble) {
      bubble = { role: "assistant", text: "", pending: true };
      messagesOf(id).push(bubble);
    }
    bubble.text = text;
    if (event.kind === "reply") {
      bubble.pending = false;
      sending.delete(id);
      setChatStatus(id, "");
    }
    if (state.activeId === id) renderChat();
    return;
  }
  if (event.kind === "history") {
    const text = assemble(event);
    if (text === null || sending.has(id)) return;
    try {
      const msgs = JSON.parse(text)
        .filter((m) => m && typeof m.text === "string" && m.text.trim())
        .map((m) => ({
          role: m.role === "user" ? "user" : "assistant",
          text: m.text,
        }));
      if (msgs.length) {
        chats.set(id, msgs);
        setChatStatus(id, "");
        if (state.activeId === id) renderChat();
      }
    } catch (_) { /* malformed history: keep local view */ }
    return;
  }
  if (event.kind === "error" || event.kind === "timeout") {
    const wasSending = sending.has(id);
    sending.delete(id);
    const bubble = pendingBubble(id);
    if (bubble && !bubble.text) {
      messagesOf(id).pop();
    } else if (bubble) {
      bubble.pending = false;
    }
    if (event.detail === "chat-input-not-found") {
      setChatStatus(id, "");
      showChatNotice(
        id,
        `Kotak chat ${account.name} tidak ketemu — kemungkinan belum login ` +
          "atau belum membuka chat. Login dulu di halaman aslinya, lalu balik ke sini.",
        true,
      );
    } else if (event.detail === "history-empty") {
      // Nothing readable yet (fresh login page / empty chat): keep
      // the local view, no scary error.
      if (!wasSending) setChatStatus(id, "");
    } else if (event.kind === "timeout") {
      setChatStatus(id, "Balasan belum terbaca dalam 5 menit. " +
        "Cek halaman Muse asli — mungkin balasannya ada di sana.");
    } else if (wasSending) {
      setChatStatus(id, "Gagal membaca balasan dari halaman akun. " +
        "Cek halaman Muse asli.");
    }
    if (state.activeId === id) renderChat();
  }
}

// ------------------------------------------------------------ engine page

async function setEngineVisible(id, visible) {
  state = await call("set_engine_visible", { id, visible });
  engineVisibleId = visible ? id : null;
  render();
  reportBounds();
  if (!visible) syncHistory(id);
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
    item.addEventListener("click", async () => {
      if (account.id !== state.activeId) {
        engineVisibleId = null; // switching lands on custom chat
        state = await call("switch_account", { id: account.id });
        render();
        reportBounds();
        syncHistory(account.id);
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
  const engineShown = active && engineVisibleId === active.id;
  $("engine-bar").hidden = !engineShown;
  $("toggle-engine").disabled = !active || active.sleeping;
  $("toggle-engine").textContent = engineShown
    ? "Chat Z Deck"
    : "Halaman Muse asli";
  $("reload").disabled = !active || active.sleeping;

  renderPlaceholder(active);
  renderChat();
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
    add("p", "Tambah akun pertama kamu, login Gmail di halaman Muse-nya, " +
      "lalu ngobrolnya dari chat Z Deck di sini. Akun berikutnya tinggal " +
      "klik di sidebar — tidak perlu login ulang, dan tiap akun bisa " +
      "punya VPN negaranya sendiri.");
    addButton("+ Tambah akun", () => $("add-account").click(), true);
  } else if (active.sleeping) {
    add("h2", `${active.name} sedang tidur`);
    add("p", "Mesin chat dan tunnel-nya dimatikan buat hemat memori. Login-nya tetap tersimpan.");
    addButton("Bangunkan", async () => {
      state = await call("set_sleeping", { id: active.id, sleeping: false });
      render(); reportBounds(); syncHistory(active.id);
    }, true);
  } else if (active.status === "connecting") {
    add("h2", "Menghubungkan VPN…");
    add("p", `Tunnel WireGuard untuk ${active.name} sedang disambungkan dan IP keluarnya dibuktikan. ` +
      "Selama belum terbukti, chat akun ini ditahan supaya IP asli tidak bocor.");
  } else if (active.status === "blocked") {
    add("h2", "Akun terblokir demi keamanan");
    add("p", active.error || "Tunnel VPN belum terbukti jalan, jadi chat akun ini ditahan.", "error");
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
  } else {
    show = false; // custom chat (or native page) is the surface
  }
  box.hidden = !show;
  $("chat").hidden = show;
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

// Build the single panel: one card per account, all in here.
function renderSettings() {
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

// Refresh only status lines so typed names / pasted .conf survive
// background state changes while the panel is open.
function updateSettingsStatus() {
  for (const account of state.accounts) {
    const line = document.querySelector(`[data-status-for="${account.id}"]`);
    if (line) line.textContent = statusLine(account);
  }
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
  routeField.appendChild(el("legend", null, "Rute akun ini"));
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
    chats.delete(account.id);
    if (engineVisibleId === account.id) engineVisibleId = null;
    state = await call("remove_account", { id: account.id });
    render(); renderSettings(); reportBounds();
    toast("Akun dihapus.");
  });
  danger.append(deleteBtn,
    el("span", "hint", "Login, profil, dan konfigurasi VPN akun ini ikut dihapus."));
  card.appendChild(danger);

  return card;
}

function setSettingsOpen(open) {
  settingsOpen = open;
  $("settings").hidden = !open;
  deleteArmed.clear();
  if (open) renderSettings();
  reportBounds();
}

// ------------------------------------------------------------------- wiring

async function addAccount() {
  const name = `Akun ${state.accounts.length + 1}`;
  state = await call("add_account", { name });
  // Rust shows the native page for first sign-in; open the one
  // settings panel first so name/VPN can be set, closing it reveals
  // the sign-in page.
  engineVisibleId = state.activeId;
  render();
  setSettingsOpen(true);
  const firstInput = document.querySelector(
    `#settings-accounts [data-account-id="${state.activeId}"] input[type="text"]`);
  if (firstInput) firstInput.select();
}

$("add-account").addEventListener("click", addAccount);
$("settings-add-account").addEventListener("click", addAccount);
$("open-settings").addEventListener("click", () => setSettingsOpen(true));
$("close-settings").addEventListener("click", () => setSettingsOpen(false));

$("toggle-engine").addEventListener("click", async () => {
  const active = activeAccount();
  if (!active) return;
  await setEngineVisible(active.id, engineVisibleId !== active.id);
});
$("back-to-chat").addEventListener("click", async () => {
  const active = activeAccount();
  if (active) await setEngineVisible(active.id, false);
});

$("reload").addEventListener("click", async () => {
  const active = activeAccount();
  if (active) {
    await call("reload_account", { id: active.id });
    toast("Mesin akun dimuat ulang.");
    setTimeout(() => syncHistory(active.id), 2500);
  }
});

$("composer-send").addEventListener("click", sendMessage);
$("composer-input").addEventListener("keydown", (event) => {
  if (event.key === "Enter" && !event.shiftKey) {
    event.preventDefault();
    sendMessage();
  }
});

window.addEventListener("resize", reportBounds);
new ResizeObserver(reportBounds).observe($("content"));

listen("state-changed", (event) => {
  state = event.payload;
  render();
  reportBounds();
});
listen("chat-event", (event) => onChatEvent(event.payload));
listen("refit-bounds", reportBounds);

(async () => {
  state = await invoke("get_state");
  render();
  reportBounds();
  if (state.activeId) syncHistory(state.activeId);
})();
