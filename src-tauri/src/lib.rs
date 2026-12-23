//! Z Deck — many Muse accounts in one window, VPN per account.
//!
//! Architecture in one paragraph: the shell webview renders the
//! Indonesian UI (sidebar account list, one central settings panel)
//! and reports the content rect; each account gets one native child
//! webview placed in that rect, created lazily on first open and
//! never recreated for route changes. That webview shows the
//! account's REAL muse.ai page as the default surface (owner
//! correction 2026-12-22, same as Android): no recreated chat, no
//! group chat, no bottom navigation. Appearance matches the
//! approved Android layout (dark top bar with hamburger, active
//! account name, VPN status at right; hamburger opens the account
//! sidebar). Android extras ported 2026-12-23: approval
//! notifications + sidebar number badges (awake accounts stay alive
//! hidden as watchers, polled every 4s through a signal navigation
//! the Rust side intercepts — account pages still get zero IPC),
//! automatic update check against GitHub releases, reload and
//! video-fullscreen top-bar buttons (fullscreen follows the
//! video's own shape via the native player), downloads into the
//! Mac Downloads folder including blob: links. Each account has its own isolated browser profile
//! (`profile_identifier` on macOS/Windows, `data_directory` on Linux),
//! its own SOCKS5 forwarder (`forwarder.rs`), and — in WireGuard
//! mode — its own wireproxy tunnel (`tunnel.rs`). The webview's
//! `proxy_url` points at the account's forwarder for its whole life;
//! switching route only flips the forwarder upstream
//! (Blocked/Direct/Socks5). WireGuard mode is fail-closed: the
//! forwarder stays Blocked until the tunnel is up *and* the exit IP
//! is proven different from the direct IP. Accounts therefore exit
//! through different countries independently and never disturb each
//! other. There is deliberately no group-chat feature.
//!
//! Secrets: the sanitized WireGuard config lives only in
//! `app_data_dir/vault/<id>.conf` (0600 on unix), is never sent back
//! to the frontend, and is never logged. Account webviews have zero
//! Tauri IPC capability (capabilities/default.json is shell-only) and
//! every command additionally rejects callers that are not the shell.

mod forwarder;
mod nav;
mod tunnel;
mod wg;

use forwarder::{Forwarder, Upstream};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tauri::webview::{DownloadEvent, NewWindowResponse, WebviewBuilder};
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, Url, WebviewUrl, WindowBuilder,
};

const HOME_URL: &str = "https://muse.ai";
/// Shell chrome dimensions; account-webview bounds are clamped so a
/// frontend-reported rect can never cover the sidebar/topbar.
const TOPBAR_H: f64 = 52.0;
/// CI build number (GitHub Actions run number, stamped by
/// build.rs); the macOS release tag is `build-<run>`, so the
/// automatic update check compares against that. 0 = local build.
const BUILD_NUMBER: u64 = {
    let bytes = env!("Z_DECK_BUILD").as_bytes();
    let mut n: u64 = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] >= b'0' && bytes[i] <= b'9' {
            n = n * 10 + (bytes[i] - b'0') as u64;
        }
        i += 1;
    }
    n
};

// ------------------------------------------------------------------ model

#[derive(Clone, Serialize, Deserialize)]
struct Account {
    id: String,
    name: String,
    /// UUID whose bytes identify the isolated browser profile.
    profile: String,
    /// "direct" | "wireguard"
    route_mode: String,
    /// User label for the route, e.g. "Belanda". Display only.
    route_label: String,
    has_conf: bool,
    sleeping: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Serialize, Deserialize)]
struct Persist {
    accounts: Vec<Account>,
    /// Last opened account, restored on launch.
    active_id: Option<String>,
    #[serde(default = "default_true")]
    approval_notify: bool,
}

impl Default for Persist {
    fn default() -> Self {
        Persist {
            accounts: Vec::new(),
            active_id: None,
            approval_notify: true,
        }
    }
}

#[derive(Clone, PartialEq)]
enum Status {
    Direct,
    Connecting,
    Connected,
    Blocked,
}

struct Runtime {
    forwarder: Arc<Forwarder>,
    tunnel: Option<tunnel::Tunnel>,
    status: Status,
    exit_ip: Option<String>,
    error: Option<String>,
    /// Bumped on every route operation; a connect thread that
    /// finishes with a stale generation must not touch state (the
    /// user already changed their mind, slept, or deleted).
    generation: u64,
}

#[derive(Clone, Copy)]
struct Layout {
    sidebar_open: bool,
    settings_open: bool,
    viewport_w: f64,
    viewport_h: f64,
}

#[derive(Clone, Copy)]
struct Bounds {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

struct AppState {
    data_dir: PathBuf,
    persist: Mutex<Persist>,
    runtimes: Mutex<HashMap<String, Runtime>>,
    bounds: Mutex<Bounds>,
    /// Shell layout the account-view rect is computed from in Rust
    /// (sidebar drawer open, settings overlay open, shell viewport
    /// size in CSS px). The frontend reports layout state, never a
    /// raw rect: a stale or mis-scaled rect used to paint the native
    /// account page over the sidebar/topbar, so clicks meant for
    /// "+ Tambah akun" landed on the page underneath.
    layout: Mutex<Layout>,
    /// Accounts whose page stayed blank after the self-heal reloads:
    /// their native view hides and the shell placeholder explains,
    /// instead of a white void with no way out.
    blank_accounts: Mutex<HashSet<String>>,
    /// Last approval-detector signature per account ("" = none).
    /// Drives sidebar badges and one notification per new card.
    approval_signals: Mutex<HashMap<String, String>>,
    /// Intended filename for the account's next download, signalled
    /// by the init script as a blob: download click proceeds, with
    /// when it was signalled so a stale name never labels a later,
    /// unrelated download.
    pending_download_names: Mutex<HashMap<String, (String, Instant)>>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct AccountView {
    id: String,
    name: String,
    route_mode: String,
    route_label: String,
    has_conf: bool,
    sleeping: bool,
    /// "direct" | "connecting" | "connected" | "blocked" | "sleeping"
    status: String,
    exit_ip: Option<String>,
    error: Option<String>,
    /// Reply/approval waiting count for the sidebar badge
    /// (0 for the active or a sleeping account).
    badge: u32,
    /// Page stayed blank after self-heal reloads; shell shows its
    /// placeholder with a reload button instead of the white page.
    blank: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct StateView {
    accounts: Vec<AccountView>,
    active_id: Option<String>,
    approval_notify: bool,
    build: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UpdateInfo {
    current_build: u64,
    latest_build: u64,
    latest_name: String,
    url: Option<String>,
    update_available: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TestIp {
    direct_ip: Option<String>,
    exit_ip: Option<String>,
    ok: bool,
}

// ------------------------------------------------------------- persistence

fn state_path(state: &AppState) -> PathBuf {
    state.data_dir.join("accounts.json")
}

fn vault_path(state: &AppState, id: &str) -> PathBuf {
    state.data_dir.join("vault").join(format!("{id}.conf"))
}

fn runtime_dir(state: &AppState) -> PathBuf {
    state.data_dir.join("runtime")
}

fn profile_dir(state: &AppState, id: &str) -> PathBuf {
    state.data_dir.join("profiles").join(id)
}

fn save_persist(state: &AppState) -> Result<(), String> {
    let persist = state.persist.lock().unwrap().clone();
    let text = serde_json::to_string_pretty(&persist).map_err(|e| e.to_string())?;
    // Write-then-rename so a crash mid-write cannot truncate the file.
    let tmp = state.data_dir.join("accounts.json.tmp");
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, state_path(state)).map_err(|e| e.to_string())
}

fn load_persist(data_dir: &PathBuf) -> Persist {
    let path = data_dir.join("accounts.json");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Persist::default();
    };
    match serde_json::from_str::<Persist>(&text) {
        Ok(mut persist) => {
            // Active id must point at a real account.
            let active_ok = persist
                .active_id
                .as_ref()
                .map(|id| persist.accounts.iter().any(|a| &a.id == id))
                .unwrap_or(false);
            if !active_ok {
                persist.active_id = persist.accounts.first().map(|a| a.id.clone());
            }
            persist
        }
        Err(_) => {
            // Keep the corrupt file for manual recovery instead of
            // silently overwriting the user's account list.
            let _ = std::fs::rename(&path, data_dir.join("accounts.json.bak"));
            Persist::default()
        }
    }
}

// ----------------------------------------------------------------- helpers

/// Custom commands are not ACL-gated by default in Tauri 2, and
/// `withGlobalTauri` exposes the invoke bridge to every webview.
/// The capability file already limits core/plugin APIs to the shell;
/// this guard makes sure account pages (muse.ai and friends) can
/// never invoke app commands either.
fn ensure_shell(webview: &tauri::Webview) -> Result<(), String> {
    if webview.label() == "shell" {
        Ok(())
    } else {
        Err("Perintah ini hanya untuk antarmuka Z Deck.".to_string())
    }
}

fn account_label(id: &str) -> String {
    format!("account-{id}")
}

fn profile_bytes(account: &Account) -> [u8; 16] {
    uuid::Uuid::parse_str(&account.profile)
        .map(|u| *u.as_bytes())
        .unwrap_or([0u8; 16])
}

/// Safe account/route name: no path traversal, control chars, or
/// excess length.
fn sanitize_name(name: &str, fallback: &str) -> String {
    let mut s: String = name
        .chars()
        .map(|c| {
            if c.is_control() || "/\\:*?\"<>|".contains(c) {
                ' '
            } else {
                c
            }
        })
        .collect();
    while s.contains("..") {
        s = s.replace("..", " ");
    }
    let mut s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() > 40 {
        s = s.chars().take(40).collect::<String>().trim().to_string();
    }
    if s.is_empty() {
        fallback.to_string()
    } else {
        s
    }
}

fn get_account(app: &AppHandle, id: &str) -> Result<Account, String> {
    let state = app.state::<AppState>();
    let persist = state.persist.lock().unwrap();
    persist
        .accounts
        .iter()
        .find(|a| a.id == id)
        .cloned()
        .ok_or_else(|| "Akun itu sudah tidak ada.".to_string())
}

fn snapshot(app: &AppHandle) -> StateView {
    let state = app.state::<AppState>();
    let persist = state.persist.lock().unwrap().clone();
    let runtimes = state.runtimes.lock().unwrap();
    let signals = state.approval_signals.lock().unwrap();
    let blank = state.blank_accounts.lock().unwrap();
    let accounts = persist
        .accounts
        .iter()
        .map(|account| {
            let runtime = runtimes.get(&account.id);
            let status = if account.sleeping {
                "sleeping"
            } else {
                match runtime.map(|r| &r.status) {
                    Some(Status::Direct) => "direct",
                    Some(Status::Connecting) => "connecting",
                    Some(Status::Connected) => "connected",
                    _ => "blocked",
                }
            };
            AccountView {
                id: account.id.clone(),
                name: account.name.clone(),
                route_mode: account.route_mode.clone(),
                route_label: account.route_label.clone(),
                has_conf: account.has_conf,
                sleeping: account.sleeping,
                status: status.to_string(),
                exit_ip: runtime.and_then(|r| r.exit_ip.clone()),
                error: runtime.and_then(|r| r.error.clone()),
                blank: blank.contains(&account.id),
                badge: if account.sleeping
                    || persist.active_id.as_deref() == Some(account.id.as_str())
                {
                    0
                } else {
                    badge_count(signals.get(&account.id).map(|s| s.as_str()))
                },
            }
        })
        .collect();
    StateView {
        accounts,
        active_id: persist.active_id,
        approval_notify: persist.approval_notify,
        build: BUILD_NUMBER,
    }
}

fn emit_state(app: &AppHandle) {
    let _ = app.emit("state-changed", snapshot(app));
}

fn user_agent() -> &'static str {
    // A plain Chrome UA: Google sign-in is known to reject some
    // embedded-webview user agents, and the account pages are a
    // normal browser experience in every other respect.
    #[cfg(target_os = "windows")]
    {
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
    }
    #[cfg(target_os = "macos")]
    {
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
    }
}

fn open_external(target: &str) {
    if let Err(e) = tauri_plugin_opener::open_url(target, None::<&str>) {
        eprintln!("z-deck: could not open external link: {e}");
    }
}

/// Badge count from a detector signature: approval = 1,
/// reply marker `R|<n>` = n, none = 0.
fn badge_count(signature: Option<&str>) -> u32 {
    match signature {
        Some(sig) if sig.starts_with("A|") => 1,
        Some(sig) => sig
            .strip_prefix("R|")
            .and_then(|n| n.parse::<u32>().ok())
            .unwrap_or(0)
            .min(99),
        None => 0,
    }
}

/// macOS notification with sound via osascript (no extra plugin;
/// the account name is shell-sanitized already, and quotes are
/// escaped for the AppleScript string).
fn notify_macos(title: &str, body: &str) {
    #[cfg(target_os = "macos")]
    {
        let esc = |text: &str| text.replace('\\', "\\\\").replace('"', "\\\"");
        let script = format!(
            "display notification \"{}\" with title \"{}\" sound name \"Glass\"",
            esc(body),
            esc(title)
        );
        let _ = std::process::Command::new("osascript")
            .args(["-e", &script])
            .spawn();
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (title, body);
    }
}

/// Record a detector signature for one account: badge state plus
/// one sounding notification per newly appeared approval card.
fn handle_approval_signal(app: &AppHandle, account_id: &str, payload: &str) {
    let signature = if payload == "none" { "" } else { payload };
    let (changed, notify) = {
        let state = app.state::<AppState>();
        let mut signals = state.approval_signals.lock().unwrap();
        let old = signals.get(account_id).cloned().unwrap_or_default();
        if old == signature {
            (false, false)
        } else {
            signals.insert(account_id.to_string(), signature.to_string());
            let notify = signature.starts_with("A|")
                && state.persist.lock().unwrap().approval_notify;
            (true, notify)
        }
    };
    if !changed {
        return;
    }
    if notify {
        if let Ok(account) = get_account(app, account_id) {
            notify_macos(
                &format!("Ada approval di {}", account.name),
                "Kartu approval muncul. Buka Z Deck buat menyetujui.",
            );
            let _ = app.emit("approval-alert", account.name);
        }
    }
    emit_state(app);
}

/// Shared navigation decision for account views and auth popups.
/// Returns true when the URL may load in-app.
fn nav_decision(app: &AppHandle, account_id: Option<&str>, url: &Url) -> bool {
    if let Some(payload) = nav::signal_payload(url, nav::APPROVAL_PREFIX) {
        if let Some(id) = account_id {
            handle_approval_signal(app, id, &payload);
        }
        return false;
    }
    if let Some(name) = nav::signal_payload(url, nav::DOWNLOAD_NAME_PREFIX) {
        if let Some(id) = account_id {
            let state = app.state::<AppState>();
            state
                .pending_download_names
                .lock()
                .unwrap()
                .insert(id.to_string(), (name, Instant::now()));
        }
        return false;
    }
    if let Some(message) = nav::signal_payload(url, nav::TOAST_PREFIX) {
        let _ = app.emit("shell-toast", message);
        return false;
    }
    if let Some(payload) = nav::signal_payload(url, nav::BLANK_PREFIX) {
        if let Some(id) = account_id {
            let changed = {
                let state = app.state::<AppState>();
                let mut blank = state.blank_accounts.lock().unwrap();
                if payload == "1" {
                    blank.insert(id.to_string())
                } else {
                    blank.remove(id)
                }
            };
            if changed {
                refresh_visibility(app);
                emit_state(app);
            }
        }
        return false;
    }
    if nav::is_signal(url) {
        // Deliberate external link click, signalled by the init
        // script: this is the only path that opens the system
        // browser from an account page.
        if let Some(target) = nav::parse_signal(url) {
            open_external(&target);
        }
        return false;
    }
    // Pixel/tracking: deny silently, never a system-browser tab.
    if nav::is_tracking_url(url) {
        return false;
    }
    // Plain navigations (login redirects through unlisted provider
    // hosts, embeds/subframes) stay in-app. Handing them to the
    // system browser was the "tambah akun kelempar ke browser" bug.
    nav::navigation_allowed(url)
}

// ------------------------------------------------------------ runtime/route

/// Create the account's runtime (forwarder) if missing. The initial
/// upstream follows the persisted route: Direct accounts flow
/// immediately; WireGuard accounts start Blocked until their tunnel
/// is proven (connect is kicked off by the caller); sleeping
/// accounts stay Blocked.
fn ensure_runtime(app: &AppHandle, account: &Account) -> Result<(), String> {
    let state = app.state::<AppState>();
    let mut runtimes = state.runtimes.lock().unwrap();
    if runtimes.contains_key(&account.id) {
        return Ok(());
    }
    let forwarder = Forwarder::start()?;
    let (status, upstream) = if account.sleeping {
        (Status::Blocked, Upstream::Blocked)
    } else if account.route_mode == "wireguard" {
        (Status::Blocked, Upstream::Blocked)
    } else {
        (Status::Direct, Upstream::Direct)
    };
    forwarder.set_mode(upstream);
    runtimes.insert(
        account.id.clone(),
        Runtime {
            forwarder,
            tunnel: None,
            status,
            exit_ip: None,
            error: None,
            generation: 0,
        },
    );
    Ok(())
}

fn forwarder_of(app: &AppHandle, id: &str) -> Option<Arc<Forwarder>> {
    let state = app.state::<AppState>();
    let runtimes = state.runtimes.lock().unwrap();
    runtimes.get(id).map(|r| r.forwarder.clone())
}

/// Mark a WireGuard account as connecting: forwarder Blocked first
/// (fail-closed), old tunnel stopped, generation bumped. Returns the
/// generation the connect thread must still own when it finishes.
fn begin_connect(app: &AppHandle, id: &str) -> Option<u64> {
    let state = app.state::<AppState>();
    let (generation, old_tunnel) = {
        let mut runtimes = state.runtimes.lock().unwrap();
        let runtime = runtimes.get_mut(id)?;
        runtime.generation += 1;
        runtime.status = Status::Connecting;
        runtime.error = None;
        runtime.exit_ip = None;
        runtime.forwarder.set_mode(Upstream::Blocked);
        (runtime.generation, runtime.tunnel.take())
    };
    if let Some(mut tunnel) = old_tunnel {
        tunnel.stop();
    }
    Some(generation)
}

/// Blocking part of a WireGuard connect: read vault config, spawn
/// wireproxy, wait for the tunnel pong, then prove the exit IP.
/// Returns (direct_ip, Ok((tunnel, exit_ip)) | Err(message)).
///
/// Proof rule: the exit IP must be reachable through the tunnel AND
/// different from the direct IP. If the direct probe itself fails
/// (echo services unreachable directly, captive portal, …) but the
/// tunnel probe succeeds, that is accepted as proof — traffic is
/// demonstrably flowing through the tunnel, and refusing would lock
/// the account out for an unrelated direct-path outage. If both
/// probes succeed and the IPs are equal, the tunnel is not actually
/// carrying traffic and the account stays Blocked.
fn connect_blocking(
    app: &AppHandle,
    id: &str,
) -> (Option<String>, Result<(tunnel::Tunnel, String), String>) {
    let state = app.state::<AppState>();
    let vault = vault_path(&state, id);
    let runtime = runtime_dir(&state);
    drop(state);

    let conf_text = match std::fs::read_to_string(&vault) {
        Ok(text) => text,
        Err(_) => {
            return (
                None,
                Err("Konfigurasi WireGuard akun ini tidak ditemukan. Impor ulang file .conf-nya.".to_string()),
            )
        }
    };
    let parsed = match wg::parse_wireguard_conf(&conf_text) {
        Ok(parsed) => parsed,
        Err(e) => return (None, Err(e.0)),
    };
    let socks_port = match tunnel::free_port() {
        Ok(port) => port,
        Err(e) => return (None, Err(e)),
    };
    let wireproxy_conf = match wg::build_wireproxy_conf(&parsed, socks_port) {
        Ok(conf) => conf,
        Err(e) => return (None, Err(e.0)),
    };
    let mut tunnel = match tunnel::Tunnel::start(app, &runtime, id, &wireproxy_conf, socks_port) {
        Ok(tunnel) => tunnel,
        Err(e) => return (None, Err(e)),
    };

    let direct_ip = tunnel::probe_ip(None).ok();
    let exit_ip = match tunnel::probe_ip(Some(&format!("socks5://127.0.0.1:{socks_port}"))) {
        Ok(ip) => ip,
        Err(_) => {
            tunnel.stop();
            return (
                direct_ip,
                Err("Tunnel tersambung tapi IP keluar tidak bisa dibuktikan lewat VPN. Akun tetap diblokir demi keamanan — coba Tes IP lagi, atau ganti lokasi/provider.".to_string()),
            );
        }
    };
    if let Some(direct) = &direct_ip {
        if *direct == exit_ip {
            tunnel.stop();
            return (
                direct_ip,
                Err("IP keluar lewat VPN sama dengan IP langsung, jadi tunnel dianggap tidak membawa trafik. Akun tetap diblokir — coba konfigurasi/lokasi lain.".to_string()),
            );
        }
    }
    (direct_ip, Ok((tunnel, exit_ip)))
}

/// Apply a finished connect attempt, unless it went stale meanwhile.
/// Returns (exit_ip, ok) for callers that report a test result.
fn apply_connect(
    app: &AppHandle,
    id: &str,
    generation: u64,
    result: Result<(tunnel::Tunnel, String), String>,
) -> (Option<String>, bool) {
    let state = app.state::<AppState>();
    let outcome = {
        let mut runtimes = state.runtimes.lock().unwrap();
        let Some(runtime) = runtimes.get_mut(id) else {
            // Account deleted while connecting; drop stops tunnel.
            return (None, false);
        };
        if runtime.generation != generation {
            // Superseded (route changed / slept / re-imported).
            return (None, false);
        }
        match result {
            Ok((tunnel, exit_ip)) => {
                let port = tunnel.socks_port;
                runtime.tunnel = Some(tunnel);
                runtime.status = Status::Connected;
                runtime.exit_ip = Some(exit_ip.clone());
                runtime.error = None;
                runtime.forwarder.set_mode(Upstream::Socks5 { port });
                (Some(exit_ip), true)
            }
            Err(message) => {
                runtime.status = Status::Blocked;
                runtime.error = Some(message);
                runtime.exit_ip = None;
                runtime.forwarder.set_mode(Upstream::Blocked);
                (None, false)
            }
        }
    };
    if outcome.1 {
        // Connections were cut when the route flipped; reload so the
        // page actually loads through the tunnel.
        if let Some(webview) = app.get_webview(&account_label(id)) {
            let _ = webview.reload();
        }
    }
    refresh_visibility(app);
    emit_state(app);
    outcome
}

/// Kick off an asynchronous WireGuard connect for one account.
fn spawn_connect(app: &AppHandle, id: &str) {
    let Some(generation) = begin_connect(app, id) else {
        return;
    };
    refresh_visibility(app);
    emit_state(app);
    let app_thread = app.clone();
    let id_thread = id.to_string();
    std::thread::spawn(move || {
        let (_direct, result) = connect_blocking(&app_thread, &id_thread);
        apply_connect(&app_thread, &id_thread, generation, result);
    });
}

/// Fail-closed block: cut traffic, stop the tunnel, record why.
fn block_account(app: &AppHandle, id: &str, message: String) {
    let state = app.state::<AppState>();
    let old_tunnel = {
        let mut runtimes = state.runtimes.lock().unwrap();
        let Some(runtime) = runtimes.get_mut(id) else {
            return;
        };
        runtime.generation += 1;
        runtime.status = Status::Blocked;
        runtime.error = Some(message);
        runtime.exit_ip = None;
        runtime.forwarder.set_mode(Upstream::Blocked);
        runtime.tunnel.take()
    };
    if let Some(mut tunnel) = old_tunnel {
        tunnel.stop();
    }
    refresh_visibility(app);
    emit_state(app);
}

/// Watchdog: a wireproxy process exit is proof its tunnel died.
/// Only that account is blocked; the others keep flowing.
fn monitor_loop(app: AppHandle) {
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_secs(5));
        let dead: Vec<String> = {
            let state = app.state::<AppState>();
            let mut runtimes = state.runtimes.lock().unwrap();
            let mut dead = Vec::new();
            for (id, runtime) in runtimes.iter_mut() {
                if runtime.status == Status::Connected {
                    if let Some(tunnel) = runtime.tunnel.as_mut() {
                        if tunnel.process_exited() {
                            dead.push(id.clone());
                        }
                    }
                }
            }
            dead
        };
        for id in dead {
            block_account(
                &app,
                &id,
                "Tunnel VPN berhenti di tengah jalan. Akun diblokir supaya IP asli tidak bocor — tekan Tes IP untuk menyambung lagi.".to_string(),
            );
        }
    });
}

/// Approval-card detector, same logic as Android: a visible
/// approve/allow button plus approval wording in the surrounding
/// card, else an unread/reply marker. Signals Rust through an
/// intercepted navigation only when the signature changes, so the
/// page is left alone otherwise. Account pages get no IPC.
const APPROVAL_POLL_JS: &str = r#"(function () {
  function signal(path) {
    // Hidden iframe, never location.assign: signalling must not
    // disturb the account page's own navigation/load.
    try {
      var frame = document.createElement('iframe');
      frame.style.display = 'none';
      frame.src = path;
      (document.documentElement || document.body).appendChild(frame);
      setTimeout(function () { frame.remove(); }, 1000);
    } catch (e) {}
  }
  try {
    // Blank-page self-heal (owner screenshot 2026-12-23: account
    // page painted white and empty): if the document finished
    // loading (or has been loading for 20s+) and still has no
    // visible text or controls, reload — at most 3 times per tab
    // session, counter reset as soon as real content appears.
    var bodyText = document.body
      ? (document.body.innerText || '').trim() : '';
    var hasControls = !!document.querySelector(
      'button,input,textarea,[role="button"]');
    if (bodyText.length < 5 && !hasControls) {
      var age = Date.now() - performance.timeOrigin;
      var settled = document.readyState === 'complete' && age > 6000;
      var stalled = document.readyState !== 'complete' && age > 20000;
      if ((settled || stalled) && location.protocol === 'https:') {
        var tries = 0;
        try {
          tries = parseInt(
            sessionStorage.getItem('__zDeckBlankReloads') || '0', 10) || 0;
        } catch (e) {}
        if (tries < 3) {
          try {
            sessionStorage.setItem(
              '__zDeckBlankReloads', String(tries + 1));
          } catch (e) {}
          location.reload();
          return;
        }
        // Still blank after the self-heal reloads: tell the shell
        // once, so it hides this white page and shows its
        // placeholder with a reload button instead.
        var signalled = false;
        try {
          signalled = !!sessionStorage.getItem('__zDeckBlankSignalled');
        } catch (e) {}
        if (!signalled) {
          try {
            sessionStorage.setItem('__zDeckBlankSignalled', '1');
          } catch (e) {}
          signal('/__z-deck-blank/1');
        }
        return;
      }
    } else {
      try {
        if (sessionStorage.getItem('__zDeckBlankSignalled')) {
          sessionStorage.removeItem('__zDeckBlankSignalled');
          signal('/__z-deck-blank/0');
        }
        sessionStorage.removeItem('__zDeckBlankReloads');
      } catch (e) {}
    }
    var strong = ['approve','allow once','allow','always allow',
      'setujui','izinkan sekali','izinkan','selalu izinkan',
      'ya, izinkan','yes, allow'];
    var words = ['approval','approve','permission','allow',
      'persetujuan','setujui','izin','izinkan'];
    var sig = '';
    var els = document.querySelectorAll(
      'button,[role="button"],input[type="button"],input[type="submit"]');
    for (var i = 0; i < els.length && !sig; i++) {
      var el = els[i];
      var r = el.getBoundingClientRect();
      if (r.width < 8 || r.height < 8) continue;
      var st = window.getComputedStyle(el);
      if (st.display === 'none' || st.visibility === 'hidden') continue;
      var label = (el.innerText || el.value ||
        el.getAttribute('aria-label') || '')
        .trim().toLowerCase().replace(/\s+/g, ' ');
      if (!label || label.length > 40) continue;
      if (strong.indexOf(label) < 0) continue;
      var node = el, ctx = '';
      for (var d = 0; d < 7 && node; d++) {
        node = node.parentElement;
        if (!node) break;
        var txt = (node.innerText || '').trim()
          .toLowerCase().replace(/\s+/g, ' ');
        if (txt.length > 30 && txt.length < 2500) { ctx = txt; break; }
      }
      var hasWord = words.some(function (w) { return ctx.indexOf(w) >= 0; });
      if (hasWord || label === 'allow once' || label === 'izinkan sekali') {
        sig = 'A|' + label + '|' + ctx.slice(0, 180);
      }
    }
    if (!sig) {
      var m = (document.title || '').match(/^\((\d+)\)/);
      if (m) sig = 'R|' + m[1];
    }
    if (!sig) {
      var un = document.querySelectorAll(
        '[aria-label*="unread" i],[class*="unread" i]');
      for (var k = 0; k < un.length; k++) {
        var ur = un[k].getBoundingClientRect();
        if (ur.width < 4 || ur.height < 4) continue;
        var n = parseInt((un[k].innerText || '').trim(), 10);
        sig = 'R|' + (isNaN(n) ? 1 : n);
        break;
      }
    }
    if (window.__zDeckApprovalSig !== sig) {
      window.__zDeckApprovalSig = sig;
      signal('/__z-deck-approval/' +
        encodeURIComponent(sig || 'none'));
    }
  } catch (e) {}
})();"#;

/// Poll awake, route-proven accounts every 4s for approval cards /
/// waiting replies. Sleeping accounts are not watched; nothing
/// works once the app is closed — same limits as Android.
fn approval_poll_loop(app: AppHandle) {
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_secs(4));
        let ids: Vec<String> = {
            let state = app.state::<AppState>();
            let persist = state.persist.lock().unwrap();
            let runtimes = state.runtimes.lock().unwrap();
            persist
                .accounts
                .iter()
                .filter(|account| {
                    !account.sleeping
                        && matches!(
                            runtimes.get(&account.id).map(|r| &r.status),
                            Some(Status::Direct) | Some(Status::Connected)
                        )
                })
                .map(|account| account.id.clone())
                .collect()
        };
        for id in ids {
            if let Some(webview) = app.get_webview(&account_label(&id)) {
                let _ = webview.eval(APPROVAL_POLL_JS);
            }
        }
    });
}

/// Keep every awake account's page alive (hidden when not active)
/// so approval notifications and sidebar badges work for accounts
/// that are not open, like Android's watcher WebViews.
fn ensure_watchers(app: &AppHandle) {
    let accounts = {
        let state = app.state::<AppState>();
        let persist = state.persist.lock().unwrap();
        persist.accounts.clone()
    };
    for account in &accounts {
        if !account.sleeping {
            let _ = ensure_webview(app, account);
        }
    }
    refresh_visibility(app);
}

// ----------------------------------------------------------------- webviews

/// Show the REAL muse.ai page of the active, awake, route-proven
/// account; hide everything else. Connecting/blocked accounts stay
/// hidden (fail-closed: the page neither shows nor loads on the
/// wrong route).
fn refresh_visibility(app: &AppHandle) {
    let state = app.state::<AppState>();
    let persist = state.persist.lock().unwrap().clone();
    // Bounds are computed here, from the shell layout + viewport,
    // every time — never trusted from a frontend-reported rect.
    let bounds = {
        let layout = *state.layout.lock().unwrap();
        let top_offset = app
            .get_window("main")
            .map(|w| frame_top_offset(&w))
            .unwrap_or(0.0);
        let computed = compute_bounds(
            layout.viewport_w,
            layout.viewport_h,
            layout.sidebar_open,
            top_offset,
        );
        *state.bounds.lock().unwrap() = computed;
        computed
    };
    let hidden = state.layout.lock().unwrap().settings_open;
    let blank = state.blank_accounts.lock().unwrap().clone();
    let decisions: Vec<(String, bool)> = {
        let runtimes = state.runtimes.lock().unwrap();
        persist
            .accounts
            .iter()
            .map(|account| {
                let viewable = matches!(
                    runtimes.get(&account.id).map(|r| &r.status),
                    Some(Status::Direct) | Some(Status::Connected)
                );
                let show = !hidden
                    && !account.sleeping
                    && viewable
                    && !blank.contains(&account.id)
                    && persist.active_id.as_deref() == Some(account.id.as_str());
                (account_label(&account.id), show)
            })
            .collect()
    };
    drop(state);
    for (label, show) in decisions {
        if let Some(webview) = app.get_webview(&label) {
            if show {
                let _ = webview.set_position(LogicalPosition::new(bounds.x, bounds.y));
                let _ = webview.set_size(LogicalSize::new(bounds.width, bounds.height));
                let _ = webview.show();
                // A watcher created hidden can sit on about:blank
                // without ever loading; showing it must load the
                // real muse.ai page, not a white void.
                let blank = webview
                    .url()
                    .map(|url| url.as_str() == "about:blank")
                    .unwrap_or(false);
                if blank {
                    if let Ok(home) = Url::parse(HOME_URL) {
                        let _ = webview.navigate(home);
                    }
                }
            } else {
                let _ = webview.hide();
            }
        }
    }
}

/// Safe download filename: basename only, no separators/control.
fn sanitize_download_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let cleaned: String = base
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let cleaned = cleaned.trim().trim_start_matches('.').trim().to_string();
    if cleaned.is_empty() {
        "unduhan".to_string()
    } else {
        cleaned.chars().take(180).collect()
    }
}

/// Never overwrite an existing file in Downloads: `name (1).ext`.
fn unique_download_path(dir: &std::path::Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem.to_string(), format!(".{ext}")),
        _ => (name.to_string(), String::new()),
    };
    for n in 1..1000 {
        let candidate = dir.join(format!("{stem} ({n}){ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!("{stem} ({}){ext}", uuid::Uuid::new_v4()))
}

/// Download handler shared by account views and auth popups:
/// files land in the Mac Downloads folder, blob: links included,
/// existing files never overwritten. The intended filename was
/// signalled by the init script as the click proceeded; it is
/// only honoured while fresh, so a name that lost the race
/// against its own download cannot mislabel the next one.
fn download_handler(
    app: AppHandle,
    account_id: String,
) -> impl Fn(tauri::Webview, DownloadEvent<'_>) -> bool + Send + Sync {
    let last_name: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    move |_webview, event| match event {
        DownloadEvent::Requested { url, destination } => {
            let pending = {
                let state = app.state::<AppState>();
                let value = state
                    .pending_download_names
                    .lock()
                    .unwrap()
                    .remove(&account_id);
                value.and_then(|(name, at)| {
                    (at.elapsed().as_secs() < 15).then_some(name)
                })
            };
            let fallback = url
                .path_segments()
                .and_then(|mut parts| parts.next_back())
                .filter(|part| !part.is_empty() && part.contains('.'))
                .map(|part| percent_decode_lossy(part));
            let name = sanitize_download_name(
                pending.as_deref().or(fallback.as_deref()).unwrap_or("unduhan"),
            );
            if let Ok(dir) = app.path().download_dir() {
                let _ = std::fs::create_dir_all(&dir);
                let path = unique_download_path(&dir, &name);
                *last_name.lock().unwrap() = path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string());
                *destination = path;
            }
            true
        }
        DownloadEvent::Finished { path, success, .. } => {
            // macOS reports no saved path (API limitation), so the
            // toast names the file from the Requested event.
            let saved = path
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().to_string())
                .or_else(|| last_name.lock().unwrap().take());
            let message = if success {
                match saved {
                    Some(name) => format!("{name} tersimpan di folder Unduhan."),
                    None => "Unduhan selesai, tersimpan di folder Unduhan.".to_string(),
                }
            } else {
                "Unduhan gagal.".to_string()
            };
            let _ = app.emit("shell-toast", message);
            true
        }
        _ => true,
    }
}

/// Percent-decode a URL path segment for a download filename;
/// invalid sequences stay literal instead of failing the name.
fn percent_decode_lossy(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let decoded = if bytes[i] == b'%' && i + 2 < bytes.len() {
            u8::from_str_radix(&input[i + 1..i + 3], 16).ok()
        } else {
            None
        };
        if let Some(byte) = decoded {
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

/// Create the account's native webview once (lazily, on first open).
/// Route changes never recreate it; only sleep/wake closes and
/// recreates it, always from the same isolated profile.
fn ensure_webview(app: &AppHandle, account: &Account) -> Result<(), String> {
    if account.sleeping || app.get_webview(&account_label(&account.id)).is_some() {
        return Ok(());
    }
    ensure_runtime(app, account)?;
    let forwarder = forwarder_of(app, &account.id)
        .ok_or_else(|| "Forwarder akun belum siap.".to_string())?;
    let proxy_url = forwarder.proxy_url();
    let window = app
        .get_window("main")
        .ok_or_else(|| "Jendela utama belum siap.".to_string())?;
    let bounds = {
        let state = app.state::<AppState>();
        let bounds = *state.bounds.lock().unwrap();
        bounds
    };

    let popup_account = account.clone();
    let app_popup = app.clone();
    let app_nav = app.clone();
    let app_download = app.clone();
    let download_account_id = account.id.clone();
    let nav_account_id = account.id.clone();
    let mut builder = WebviewBuilder::new(
        account_label(&account.id),
        WebviewUrl::External(Url::parse(HOME_URL).unwrap()),
    )
    .user_agent(user_agent())
    .initialization_script(nav::init_script())
    .zoom_hotkeys_enabled(true)
    // Tauri's native drag-drop handler intercepts OS file drags
    // before the page sees them, so dropping a file on muse.ai
    // did nothing (owner report 2026-12-23). Disabling it lets
    // WKWebView deliver HTML5 dragover/drop with real File
    // objects to the page, exactly like a browser. Nothing here
    // consumes Tauri DragDropEvents, so nothing is lost.
    .disable_drag_drop_handler()
    .on_download(download_handler(app_download, download_account_id))
    .on_navigation(move |url| nav_decision(&app_nav, Some(&nav_account_id), url))
    .on_new_window(move |url, features| {
        // Pixel popups die silently. Every http/https popup opens
        // in-app with the same profile + same forwarder as the
        // account: sign-in popups go to provider hosts we cannot
        // enumerate, and handing them to the system browser was the
        // "tambah akun kelempar ke browser" bug. Deliberate external
        // link clicks never reach here — the init script intercepts
        // them and signals the system browser itself.
        if nav::is_tracking_url(&url) || !nav::navigation_allowed(&url) {
            return NewWindowResponse::Deny;
        }
        let auth_label = format!("auth-{}", uuid::Uuid::new_v4());
        let (popup_w, popup_h) = app_popup
            .get_window("main")
            .and_then(|w| {
                let size = w.inner_size().ok()?;
                let scale = w.scale_factor().unwrap_or(1.0);
                Some((
                    (size.width as f64 / scale * 0.9).min(520.0),
                    (size.height as f64 / scale * 0.9).min(720.0),
                ))
            })
            .unwrap_or((520.0, 720.0));
        // Close the popup and reload the account once auth returns
        // to muse.ai — but only if the popup actually visited an
        // auth host first, so a plain muse.ai popup is not killed.
        // A popup that starts anywhere but muse.ai is an auth flow:
        // when it returns to muse.ai, close it and reload the
        // account. A plain muse.ai popup is left alone.
        let starts_on_muse = url
            .host_str()
            .map(|host| host == "muse.ai" || host.ends_with(".muse.ai"))
            .unwrap_or(false);
        let visited_auth = Arc::new(AtomicBool::new(!starts_on_muse));
        let visited_nav = visited_auth.clone();
        let app_close = app_popup.clone();
        let auth_label_close = auth_label.clone();
        let account_label_reload = account_label(&popup_account.id);
        let popup_account_id = popup_account.id.clone();
        let mut window_builder = tauri::WebviewWindowBuilder::new(
            &app_popup,
            &auth_label,
            WebviewUrl::External(url),
        )
        .disable_drag_drop_handler()
        .on_download(download_handler(
            app_popup.clone(),
            popup_account.id.clone(),
        ))
        .title("Masuk")
        .inner_size(popup_w.max(320.0), popup_h.max(420.0))
        .user_agent(user_agent())
        .initialization_script(nav::init_script())
        .window_features(features)
        .on_navigation(move |url| {
            let host = url.host_str().unwrap_or("");
            if host == "muse.ai" || host.ends_with(".muse.ai") {
                if visited_nav.load(Ordering::SeqCst) {
                    if let Some(win) = app_close.get_webview_window(&auth_label_close) {
                        let _ = win.close();
                    }
                    if let Some(webview) = app_close.get_webview(&account_label_reload) {
                        let _ = webview.reload();
                    }
                    return false;
                }
                return true;
            }
            if nav::navigation_allowed(url) {
                visited_nav.store(true, Ordering::SeqCst);
                return true;
            }
            nav_decision(&app_close, Some(&popup_account_id), url)
        });
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        {
            window_builder =
                window_builder.profile_identifier(profile_bytes(&popup_account));
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            let state = app_popup.state::<AppState>();
            window_builder =
                window_builder.data_directory(profile_dir(&state, &popup_account.id));
        }
        if let Ok(proxy) = Url::parse(&proxy_url) {
            window_builder = window_builder.proxy_url(proxy);
        }
        match window_builder.build() {
            Ok(window) => NewWindowResponse::Create { window },
            Err(_) => NewWindowResponse::Deny,
        }
    });

    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        builder = builder.profile_identifier(profile_bytes(account));
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let state = app.state::<AppState>();
        builder = builder.data_directory(profile_dir(&state, &account.id));
    }
    if let Ok(proxy) = Url::parse(&forwarder.proxy_url()) {
        builder = builder.proxy_url(proxy);
    }

    window
        .add_child(
            builder,
            LogicalPosition::new(bounds.x, bounds.y),
            LogicalSize::new(bounds.width, bounds.height),
        )
        .map_err(|e| format!("Tidak bisa membuat tampilan akun: {e}"))?;
    refresh_visibility(app);
    Ok(())
}

fn fit_shell(app: &AppHandle, window: &tauri::window::Window) {
    // Physical pixels, no scale-factor arithmetic: converting through
    // LogicalSize can shrink the shell below the window on some
    // platforms when the reported scale factor disagrees.
    if let Ok(size) = window.inner_size() {
        if let Some(shell) = app.get_webview("shell") {
            let _ = shell.set_position(tauri::PhysicalPosition::new(0, 0));
            let _ = shell.set_size(size);
        }
    }
    // The content rect changed with the window; ask the shell to
    // re-measure and resend bounds.
    let _ = app.emit("refit-bounds", ());
}

/// Vertical offset between the shell viewport and the native
/// account-webview coordinate space. On macOS the shell starts
/// below the window titlebar, but child account webviews are
/// positioned from the top of the whole window frame (titlebar
/// included) — owner screenshot 2026-12-23: content rect y=52
/// painted at frame y=52, overlapping the topbar's lower half and
/// cutting off the reload/fullscreen/VPN-status controls. The
/// titlebar height is outer minus inner window height.
fn frame_top_offset(window: &tauri::window::Window) -> f64 {
    #[cfg(target_os = "macos")]
    {
        // Owner screenshots 2026-12-23 (build-24 and build-26): the
        // account page painted 28px too high, over the topbar's
        // lower half. outer-inner can report 0 on macOS, so never
        // go below the standard 28px titlebar.
        let scale = window.scale_factor().unwrap_or(1.0);
        if let (Ok(outer), Ok(inner)) = (window.outer_size(), window.inner_size()) {
            let offset = (outer.height as f64 - inner.height as f64) / scale;
            return offset.clamp(28.0, 64.0);
        }
        28.0
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = window;
        0.0
    }
}

/// Sidebar drawer width; must match styles.css
/// (`width: min(280px, 38vw)`), so the native account view starts
/// exactly where the shell content area starts at any window size.
fn sidebar_width(viewport_w: f64) -> f64 {
    (viewport_w * 0.38).min(280.0)
}

/// Account-view rect computed in Rust from the shell layout +
/// viewport (CSS px), so it is responsive by construction: resize
/// the window, open/close the drawer, and the rect follows. The
/// reported viewport is the shell's, the native view is placed in
/// window-frame coordinates (see frame_top_offset), hence
/// `y = TOPBAR_H + top_offset` and the bottom flush with the frame.
fn compute_bounds(
    viewport_w: f64,
    viewport_h: f64,
    sidebar_open: bool,
    top_offset: f64,
) -> Bounds {
    let viewport_w = viewport_w.max(320.0);
    let viewport_h = viewport_h.max(320.0);
    let x = if sidebar_open {
        sidebar_width(viewport_w)
    } else {
        0.0
    };
    Bounds {
        x,
        y: TOPBAR_H + top_offset,
        width: (viewport_w - x).max(50.0),
        height: (viewport_h - TOPBAR_H).max(50.0),
    }
}

// ----------------------------------------------------------------- commands

#[tauri::command]
fn get_state(app: AppHandle, webview: tauri::Webview) -> Result<StateView, String> {
    ensure_shell(&webview)?;
    Ok(snapshot(&app))
}

#[tauri::command]
fn add_account(
    app: AppHandle,
    webview: tauri::Webview,
    name: String,
) -> Result<StateView, String> {
    ensure_shell(&webview)?;
    let account = {
        let state = app.state::<AppState>();
        let mut persist = state.persist.lock().unwrap();
        let fallback = format!("Akun {}", persist.accounts.len() + 1);
        let account = Account {
            id: uuid::Uuid::new_v4().to_string(),
            name: sanitize_name(&name, &fallback),
            profile: uuid::Uuid::new_v4().to_string(),
            route_mode: "direct".to_string(),
            route_label: String::new(),
            has_conf: false,
            sleeping: false,
        };
        persist.accounts.push(account.clone());
        persist.active_id = Some(account.id.clone());
        drop(persist);
        save_persist(&state)?;
        account
    };
    ensure_runtime(&app, &account)?;
    ensure_watchers(&app);
    // The new account's real muse.ai page is the surface; sign-in
    // happens right there.
    refresh_visibility(&app);
    emit_state(&app);
    Ok(snapshot(&app))
}

#[tauri::command]
fn rename_account(
    app: AppHandle,
    webview: tauri::Webview,
    id: String,
    name: String,
) -> Result<StateView, String> {
    ensure_shell(&webview)?;
    {
        let state = app.state::<AppState>();
        let mut persist = state.persist.lock().unwrap();
        let account = persist
            .accounts
            .iter_mut()
            .find(|a| a.id == id)
            .ok_or_else(|| "Akun itu sudah tidak ada.".to_string())?;
        let fallback = account.name.clone();
        account.name = sanitize_name(&name, &fallback);
        drop(persist);
        save_persist(&state)?;
    }
    emit_state(&app);
    Ok(snapshot(&app))
}

#[tauri::command]
async fn remove_account(
    app: AppHandle,
    webview: tauri::Webview,
    id: String,
) -> Result<StateView, String> {
    ensure_shell(&webview)?;
    let (removed, next_active) = {
        let state = app.state::<AppState>();
        let mut persist = state.persist.lock().unwrap();
        let Some(index) = persist.accounts.iter().position(|a| a.id == id) else {
            return Err("Akun itu sudah tidak ada.".to_string());
        };
        let removed = persist.accounts.remove(index);
        if persist.active_id.as_deref() == Some(id.as_str()) {
            persist.active_id = persist.accounts.first().map(|a| a.id.clone());
        }
        let next = persist.active_id.clone();
        drop(persist);
        save_persist(&state)?;
        // Dropping the runtime stops the tunnel (Drop) and ends the
        // forwarder's usefulness; any in-flight connect thread will
        // find no runtime and discard its tunnel.
        let mut runtimes = state.runtimes.lock().unwrap();
        if let Some(runtime) = runtimes.remove(&id) {
            runtime.forwarder.set_mode(Upstream::Blocked);
        }
        (removed, next)
    };
    if let Some(webview) = app.get_webview(&account_label(&id)) {
        let _ = webview.close();
    }
    // Delete the stored WireGuard config (private key) and, on Linux,
    // the profile directory; on macOS/Windows ask the OS webview
    // store to drop the isolated profile.
    {
        let state = app.state::<AppState>();
        let _ = std::fs::remove_file(vault_path(&state, &id));
        let _ = std::fs::remove_dir_all(profile_dir(&state, &id));
    }
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        let _ = app.remove_profile(profile_bytes(&removed)).await;
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let _ = &removed;
    if let Some(next) = next_active {
        if let Ok(account) = get_account(&app, &next) {
            let _ = ensure_webview(&app, &account);
        }
    }
    refresh_visibility(&app);
    emit_state(&app);
    Ok(snapshot(&app))
}

#[tauri::command]
fn switch_account(
    app: AppHandle,
    webview: tauri::Webview,
    id: String,
) -> Result<StateView, String> {
    ensure_shell(&webview)?;
    let account = get_account(&app, &id)?;
    {
        let state = app.state::<AppState>();
        let mut persist = state.persist.lock().unwrap();
        persist.active_id = Some(id.clone());
        drop(persist);
        save_persist(&state)?;
    }
    ensure_runtime(&app, &account)?;
    ensure_watchers(&app);
    // Switching accounts lands on that account's real muse.ai page.
    refresh_visibility(&app);
    emit_state(&app);
    Ok(snapshot(&app))
}

/// Shell reports layout state (drawer/settings open + its viewport
/// size); Rust computes the native account-view rect from it.
#[tauri::command]
fn set_layout(
    app: AppHandle,
    webview: tauri::Webview,
    sidebar_open: bool,
    settings_open: bool,
    viewport_w: f64,
    viewport_h: f64,
) -> Result<(), String> {
    ensure_shell(&webview)?;
    {
        let state = app.state::<AppState>();
        *state.layout.lock().unwrap() = Layout {
            sidebar_open,
            settings_open,
            viewport_w,
            viewport_h,
        };
    }
    refresh_visibility(&app);
    Ok(())
}

#[tauri::command]
fn reload_account(
    app: AppHandle,
    webview: tauri::Webview,
    id: String,
) -> Result<StateView, String> {
    ensure_shell(&webview)?;
    let account = get_account(&app, &id)?;
    ensure_webview(&app, &account)?;
    {
        let state = app.state::<AppState>();
        state.blank_accounts.lock().unwrap().remove(&id);
    }
    if let Some(webview) = app.get_webview(&account_label(&id)) {
        // Reload means "show me this account's Muse page": if the
        // page wandered off muse.ai (redirect, blank void), go home
        // instead of reloading the wrong page.
        let on_muse = webview
            .url()
            .map(|url| {
                url.host_str()
                    .map(|host| host == "muse.ai" || host.ends_with(".muse.ai"))
                    .unwrap_or(false)
            })
            .unwrap_or(false);
        if on_muse {
            webview
                .reload()
                .map_err(|e| format!("Tidak bisa memuat ulang: {e}"))?;
        } else if let Ok(home) = Url::parse(HOME_URL) {
            let _ = webview.navigate(home);
        }
    }
    refresh_visibility(&app);
    emit_state(&app);
    Ok(snapshot(&app))
}

#[tauri::command]
fn set_sleeping(
    app: AppHandle,
    webview: tauri::Webview,
    id: String,
    sleeping: bool,
) -> Result<StateView, String> {
    ensure_shell(&webview)?;
    let account = {
        let state = app.state::<AppState>();
        let mut persist = state.persist.lock().unwrap();
        let account = persist
            .accounts
            .iter_mut()
            .find(|a| a.id == id)
            .ok_or_else(|| "Akun itu sudah tidak ada.".to_string())?;
        account.sleeping = sleeping;
        let account = account.clone();
        drop(persist);
        save_persist(&state)?;
        account
    };
    ensure_runtime(&app, &account)?;
    if sleeping {
        // Close the webview (frees memory; profile stays on disk),
        // stop the tunnel, block the forwarder.
        let state = app.state::<AppState>();
        let old_tunnel = {
            let mut runtimes = state.runtimes.lock().unwrap();
            match runtimes.get_mut(&id) {
                Some(runtime) => {
                    runtime.generation += 1;
                    runtime.status = Status::Blocked;
                    runtime.exit_ip = None;
                    runtime.error = None;
                    runtime.forwarder.set_mode(Upstream::Blocked);
                    runtime.tunnel.take()
                }
                None => None,
            }
        };
        drop(state);
        if let Some(mut tunnel) = old_tunnel {
            tunnel.stop();
        }
        if let Some(webview) = app.get_webview(&account_label(&id)) {
            let _ = webview.close();
        }
        {
            let state = app.state::<AppState>();
            state.approval_signals.lock().unwrap().remove(&id);
        }
    } else if account.route_mode == "wireguard" {
        spawn_connect(&app, &id);
    } else {
        let state = app.state::<AppState>();
        let mut runtimes = state.runtimes.lock().unwrap();
        if let Some(runtime) = runtimes.get_mut(&id) {
            runtime.generation += 1;
            runtime.status = Status::Direct;
            runtime.error = None;
            runtime.forwarder.set_mode(Upstream::Direct);
        }
        drop(runtimes);
        drop(state);
    }
    if !sleeping {
        let state = app.state::<AppState>();
        state.blank_accounts.lock().unwrap().remove(&id);
        drop(state);
        // Awake accounts stay alive as watchers for badges/approval.
        ensure_watchers(&app);
    }
    refresh_visibility(&app);
    emit_state(&app);
    Ok(snapshot(&app))
}

#[tauri::command]
fn set_route_direct(
    app: AppHandle,
    webview: tauri::Webview,
    id: String,
) -> Result<StateView, String> {
    ensure_shell(&webview)?;
    let account = {
        let state = app.state::<AppState>();
        let mut persist = state.persist.lock().unwrap();
        let account = persist
            .accounts
            .iter_mut()
            .find(|a| a.id == id)
            .ok_or_else(|| "Akun itu sudah tidak ada.".to_string())?;
        // Keep has_conf/label: the stored config stays in the vault
        // so WireGuard can be switched back on without re-import.
        account.route_mode = "direct".to_string();
        let account = account.clone();
        drop(persist);
        save_persist(&state)?;
        account
    };
    ensure_runtime(&app, &account)?;
    if !account.sleeping {
        let state = app.state::<AppState>();
        let old_tunnel = {
            let mut runtimes = state.runtimes.lock().unwrap();
            match runtimes.get_mut(&id) {
                Some(runtime) => {
                    runtime.generation += 1;
                    runtime.status = Status::Direct;
                    runtime.exit_ip = None;
                    runtime.error = None;
                    runtime.forwarder.set_mode(Upstream::Direct);
                    runtime.tunnel.take()
                }
                None => None,
            }
        };
        drop(state);
        if let Some(mut tunnel) = old_tunnel {
            tunnel.stop();
        }
        if let Some(webview) = app.get_webview(&account_label(&id)) {
            let _ = webview.reload();
        }
    }
    refresh_visibility(&app);
    emit_state(&app);
    Ok(snapshot(&app))
}

/// Switch back to the stored WireGuard config without re-importing.
/// (Small addition beyond the core command list; without it, going
/// Direct → WireGuard would force a pointless re-import.)
#[tauri::command]
fn set_route_wireguard(
    app: AppHandle,
    webview: tauri::Webview,
    id: String,
) -> Result<StateView, String> {
    ensure_shell(&webview)?;
    let account = {
        let state = app.state::<AppState>();
        let mut persist = state.persist.lock().unwrap();
        let account = persist
            .accounts
            .iter_mut()
            .find(|a| a.id == id)
            .ok_or_else(|| "Akun itu sudah tidak ada.".to_string())?;
        if !account.has_conf {
            return Err("Akun ini belum punya konfigurasi WireGuard. Impor file .conf dulu.".to_string());
        }
        account.route_mode = "wireguard".to_string();
        let account = account.clone();
        drop(persist);
        save_persist(&state)?;
        account
    };
    ensure_runtime(&app, &account)?;
    if !account.sleeping {
        spawn_connect(&app, &id);
    }
    refresh_visibility(&app);
    emit_state(&app);
    Ok(snapshot(&app))
}

#[tauri::command]
fn import_wireguard(
    app: AppHandle,
    webview: tauri::Webview,
    id: String,
    label: String,
    conf_text: String,
) -> Result<StateView, String> {
    ensure_shell(&webview)?;
    // Validate the account and parse first: a rejected import must
    // change nothing (and never write a vault file for a bogus id).
    get_account(&app, &id)?;
    let parsed = wg::parse_wireguard_conf(&conf_text).map_err(|e| e.0)?;
    let account = {
        let state = app.state::<AppState>();
        // Store only the sanitized canonical rebuild, 0600, in the
        // vault. It is never sent back to the frontend or logged.
        tunnel::write_private(&vault_path(&state, &id), &wg::canonical_conf(&parsed))?;
        let mut persist = state.persist.lock().unwrap();
        let account = persist
            .accounts
            .iter_mut()
            .find(|a| a.id == id)
            .ok_or_else(|| "Akun itu sudah tidak ada.".to_string())?;
        account.route_mode = "wireguard".to_string();
        account.route_label = sanitize_name(&label, "WireGuard");
        account.has_conf = true;
        let account = account.clone();
        drop(persist);
        save_persist(&state)?;
        account
    };
    ensure_runtime(&app, &account)?;
    if !account.sleeping {
        spawn_connect(&app, &id);
    }
    refresh_visibility(&app);
    emit_state(&app);
    Ok(snapshot(&app))
}

#[tauri::command]
async fn test_ip(
    app: AppHandle,
    webview: tauri::Webview,
    id: String,
) -> Result<TestIp, String> {
    ensure_shell(&webview)?;
    let account = get_account(&app, &id)?;
    if account.sleeping {
        return Err("Akun sedang tidur. Bangunkan dulu, baru tes IP.".to_string());
    }
    ensure_runtime(&app, &account)?;

    if account.route_mode != "wireguard" {
        let direct = tauri::async_runtime::spawn_blocking(|| tunnel::probe_ip(None).ok())
            .await
            .map_err(|e| e.to_string())?;
        return Ok(TestIp {
            ok: direct.is_some(),
            exit_ip: direct.clone(),
            direct_ip: direct,
        });
    }

    // Already connected: re-prove. A failed proof blocks the account
    // (fail-closed) instead of quietly trusting a dead tunnel.
    let connected_port = {
        let state = app.state::<AppState>();
        let runtimes = state.runtimes.lock().unwrap();
        runtimes.get(&id).and_then(|runtime| {
            if runtime.status == Status::Connected {
                runtime.tunnel.as_ref().map(|t| t.socks_port)
            } else {
                None
            }
        })
    };
    if let Some(port) = connected_port {
        let (direct_ip, exit_ip) = tauri::async_runtime::spawn_blocking(move || {
            let direct = tunnel::probe_ip(None).ok();
            let exit = tunnel::probe_ip(Some(&format!("socks5://127.0.0.1:{port}"))).ok();
            (direct, exit)
        })
        .await
        .map_err(|e| e.to_string())?;
        let ok = match (&direct_ip, &exit_ip) {
            (Some(direct), Some(exit)) => direct != exit,
            (None, Some(_)) => true, // same proof rule as connect
            _ => false,
        };
        if ok {
            let state = app.state::<AppState>();
            let mut runtimes = state.runtimes.lock().unwrap();
            if let Some(runtime) = runtimes.get_mut(&id) {
                runtime.exit_ip = exit_ip.clone();
            }
            drop(runtimes);
            drop(state);
            emit_state(&app);
        } else {
            block_account(
                &app,
                &id,
                "Tes IP gagal membuktikan trafik lewat VPN. Akun diblokir demi keamanan — tekan Tes IP lagi untuk menyambung ulang.".to_string(),
            );
        }
        return Ok(TestIp {
            direct_ip,
            exit_ip,
            ok,
        });
    }

    // Not connected (blocked/connecting): (re)connect synchronously
    // so the test result is the real outcome, not a promise.
    let Some(generation) = begin_connect(&app, &id) else {
        return Err("Akun itu sudah tidak ada.".to_string());
    };
    refresh_visibility(&app);
    emit_state(&app);
    let app_blocking = app.clone();
    let id_blocking = id.clone();
    let (direct_ip, result) = tauri::async_runtime::spawn_blocking(move || {
        connect_blocking(&app_blocking, &id_blocking)
    })
    .await
    .map_err(|e| e.to_string())?;
    let (exit_ip, ok) = apply_connect(&app, &id, generation, result);
    Ok(TestIp {
        direct_ip,
        exit_ip,
        ok,
    })
}

#[tauri::command]
fn set_approval_notify(
    app: AppHandle,
    webview: tauri::Webview,
    enabled: bool,
) -> Result<StateView, String> {
    ensure_shell(&webview)?;
    {
        let state = app.state::<AppState>();
        state.persist.lock().unwrap().approval_notify = enabled;
        save_persist(&state)?;
    }
    emit_state(&app);
    Ok(snapshot(&app))
}

/// Top-bar fullscreen button: the largest visible video (playing
/// first) goes fullscreen through the native player, which follows
/// the video's own shape — vertical Shorts stay portrait.
#[tauri::command]
fn video_fullscreen(
    app: AppHandle,
    webview: tauri::Webview,
    id: String,
) -> Result<(), String> {
    ensure_shell(&webview)?;
    let account = get_account(&app, &id)?;
    ensure_webview(&app, &account)?;
    if let Some(view) = app.get_webview(&account_label(&id)) {
        view.eval(
            r#"(function () {
              var videos = Array.prototype.slice.call(
                document.querySelectorAll('video'));
              videos = videos.filter(function (v) {
                var r = v.getBoundingClientRect();
                return r.width > 40 && r.height > 40;
              });
              videos.sort(function (a, b) {
                var pa = a.paused ? 0 : 1, pb = b.paused ? 0 : 1;
                if (pa !== pb) return pb - pa;
                return b.clientWidth * b.clientHeight -
                  a.clientWidth * a.clientHeight;
              });
              var v = videos[0];
              if (!v) {
                (function(m){var f=document.createElement('iframe');f.style.display='none';f.src='/__z-deck-toast/'+encodeURIComponent(m);document.documentElement.appendChild(f);setTimeout(function(){f.remove();},1000);})(
                  'Tidak ada video di halaman ini. Buka video hasil generate dulu, lalu tekan layar penuh.');
                return;
              }
              try {
                if (v.webkitEnterFullscreen) { v.webkitEnterFullscreen(); return; }
                var req = v.requestFullscreen || v.webkitRequestFullscreen;
                if (req) {
                  var p = req.call(v);
                  if (p && p.catch) p.catch(function () {});
                  return;
                }
                throw new Error('no fullscreen');
              } catch (e) {
                (function(m){var f=document.createElement('iframe');f.style.display='none';f.src='/__z-deck-toast/'+encodeURIComponent(m);document.documentElement.appendChild(f);setTimeout(function(){f.remove();},1000);})(
                  'Video ini tidak bisa layar penuh dari tombol Z Deck. Coba tombol layar penuh di videonya sendiri.');
              }
            })();"#,
        )
        .map_err(|e| format!("Tidak bisa layar penuh: {e}"))?;
    }
    Ok(())
}

#[tauri::command]
fn open_downloads_folder(app: AppHandle, webview: tauri::Webview) -> Result<(), String> {
    ensure_shell(&webview)?;
    let dir = app
        .path()
        .download_dir()
        .map_err(|e| format!("Folder Unduhan tidak ketemu: {e}"))?;
    let _ = std::fs::create_dir_all(&dir);
    tauri_plugin_opener::open_path(&dir, None::<&str>)
        .map_err(|e| format!("Folder Unduhan tidak bisa dibuka: {e}"))
}

/// Automatic update check: newest `build-<run>` GitHub release with
/// a DMG asset vs this build's stamped run number.
#[tauri::command]
async fn check_updates(webview: tauri::Webview) -> Result<UpdateInfo, String> {
    ensure_shell(&webview)?;
    tauri::async_runtime::spawn_blocking(|| {
        let response = ureq::get(
            "https://api.github.com/repos/swnrikhy/z-deck/releases?per_page=30",
        )
        .set("User-Agent", "ZDeck/0.1")
        .set("Accept", "application/vnd.github+json")
        .timeout(std::time::Duration::from_secs(8))
        .call()
        .map_err(|e| e.to_string())?;
        let text = response.into_string().map_err(|e| e.to_string())?;
        let body: serde_json::Value =
            serde_json::from_str(&text).map_err(|e| e.to_string())?;
        let mut latest_build = 0u64;
        let mut latest_name = String::new();
        let mut url = None;
        if let Some(releases) = body.as_array() {
            for release in releases {
                let Some(tag) = release.get("tag_name").and_then(|v| v.as_str()) else {
                    continue;
                };
                let Some(run) = tag
                    .strip_prefix("build-")
                    .and_then(|n| n.parse::<u64>().ok())
                else {
                    continue;
                };
                if run <= latest_build {
                    continue;
                }
                if let Some(assets) = release.get("assets").and_then(|v| v.as_array()) {
                    for asset in assets {
                        let name = asset.get("name").and_then(|v| v.as_str()).unwrap_or("");
                        if name.ends_with(".dmg") {
                            latest_build = run;
                            latest_name = name.to_string();
                            url = asset
                                .get("browser_download_url")
                                .and_then(|v| v.as_str())
                                .map(|s| s.to_string());
                        }
                    }
                }
            }
        }
        Ok(UpdateInfo {
            current_build: BUILD_NUMBER,
            latest_build,
            latest_name,
            url,
            update_available: latest_build > BUILD_NUMBER && BUILD_NUMBER > 0,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn open_update_url(webview: tauri::Webview, url: String) -> Result<(), String> {
    ensure_shell(&webview)?;
    // Only this repo's release downloads, nothing arbitrary.
    if !url.starts_with("https://github.com/swnrikhy/z-deck/releases/download/") {
        return Err("Link pembaruan tidak dikenal.".to_string());
    }
    open_external(&url);
    Ok(())
}

/// Pembaruan: open the GitHub releases page in the system browser
/// (owner downloads the DMG for their Mac from there).
#[tauri::command]
fn open_updates(webview: tauri::Webview) -> Result<(), String> {
    ensure_shell(&webview)?;
    open_external("https://github.com/swnrikhy/z-deck/releases");
    Ok(())
}

// -------------------------------------------------------------------- setup

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(data_dir.join("vault"))?;
            std::fs::create_dir_all(data_dir.join("runtime"))?;
            std::fs::create_dir_all(data_dir.join("profiles"))?;
            let persist = load_persist(&data_dir);
            let accounts = persist.accounts.clone();
            let active_id = persist.active_id.clone();
            app.manage(AppState {
                data_dir,
                persist: Mutex::new(persist),
                runtimes: Mutex::new(HashMap::new()),
                bounds: Mutex::new(Bounds {
                    x: 0.0,
                    y: TOPBAR_H,
                    width: 1280.0,
                    height: 800.0 - TOPBAR_H,
                }),
                layout: Mutex::new(Layout {
                    sidebar_open: false,
                    settings_open: false,
                    viewport_w: 1280.0,
                    viewport_h: 800.0,
                }),
                blank_accounts: Mutex::new(HashSet::new()),
                approval_signals: Mutex::new(HashMap::new()),
                pending_download_names: Mutex::new(HashMap::new()),
            });

            let window = WindowBuilder::new(app, "main")
                .title("Z Deck 2")
                .inner_size(1280.0, 800.0)
                .min_inner_size(760.0, 540.0)
                .build()?;
            // Account webviews are placed in window-frame
            // coordinates (titlebar included); seed the default
            // bounds with the titlebar offset so watchers created
            // below do not paint over the topbar before the shell
            // first reports its content rect.
            {
                let state = app.state::<AppState>();
                let mut bounds = state.bounds.lock().unwrap();
                *bounds = compute_bounds(1280.0, 800.0, false, frame_top_offset(&window));
            }

            // Shell webview: no proxy on macOS/Linux (each account
            // has its own data store and its own forwarder; proxying
            // the shell would route the local UI through one
            // account's tunnel). See AGENTS.md for the Windows note.
            let shell = WebviewBuilder::new("shell", WebviewUrl::App("index.html".into()))
                .disable_drag_drop_handler();
            window.add_child(
                shell,
                LogicalPosition::new(0.0, 0.0),
                LogicalSize::new(1280.0, 800.0),
            )?;
            fit_shell(app.handle(), &window);
            {
                let app_handle = app.handle().clone();
                let window_clone = window.clone();
                window.on_window_event(move |event| {
                    if matches!(
                        event,
                        tauri::WindowEvent::Resized(_)
                            | tauri::WindowEvent::ScaleFactorChanged { .. }
                    ) {
                        fit_shell(&app_handle, &window_clone);
                        // Account rect follows the window immediately;
                        // the shell's refit report then refines the
                        // viewport numbers.
                        refresh_visibility(&app_handle);
                    }
                });
            }

            // Runtimes for every account; WireGuard tunnels for awake
            // accounts connect in the background (fail-closed until
            // proven). Every awake account's page stays alive hidden
            // as a watcher (approval notifications + sidebar badges),
            // the last opened account is the one shown.
            for account in &accounts {
                let _ = ensure_runtime(app.handle(), account);
                if !account.sleeping && account.route_mode == "wireguard" && account.has_conf {
                    spawn_connect(app.handle(), &account.id);
                }
            }
            let _ = active_id;
            ensure_watchers(app.handle());
            refresh_visibility(app.handle());
            monitor_loop(app.handle().clone());
            approval_poll_loop(app.handle().clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_state,
            add_account,
            rename_account,
            remove_account,
            switch_account,
            set_layout,
            reload_account,
            set_sleeping,
            set_route_direct,
            set_route_wireguard,
            import_wireguard,
            test_ip,
            open_updates,
            set_approval_notify,
            video_fullscreen,
            open_downloads_folder,
            check_updates,
            open_update_url,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Z Deck")
        .run(|app, event| {
            // Stop every wireproxy explicitly on exit instead of
            // relying on destructors during process teardown.
            if matches!(
                event,
                tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit
            ) {
                if let Some(state) = app.try_state::<AppState>() {
                    let mut runtimes = state.runtimes.lock().unwrap();
                    for runtime in runtimes.values_mut() {
                        runtime.forwarder.set_mode(Upstream::Blocked);
                        if let Some(mut tunnel) = runtime.tunnel.take() {
                            tunnel.stop();
                        }
                    }
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_follow_layout_and_viewport() {
        // Drawer closed, macOS titlebar offset: full width below
        // the topbar, bottom flush with the frame (800 + 28).
        let b = compute_bounds(1280.0, 800.0, false, 28.0);
        assert_eq!((b.x, b.y, b.width, b.height), (0.0, 80.0, 1280.0, 748.0));
        assert_eq!(b.y + b.height, 828.0);
        // Drawer open: starts exactly at the sidebar's right edge.
        let b = compute_bounds(1280.0, 800.0, true, 28.0);
        assert_eq!((b.x, b.y, b.width, b.height), (280.0, 80.0, 1000.0, 748.0));
        // Narrow window: sidebar shrinks with the viewport
        // (min(280px, 38vw) in styles.css), content keeps the rest.
        let b = compute_bounds(700.0, 540.0, true, 28.0);
        assert_eq!(b.x, 266.0);
        assert_eq!(b.x + b.width, 700.0);
        assert_eq!(b.height, 488.0);
        // No titlebar offset off macOS.
        let b = compute_bounds(1280.0, 800.0, false, 0.0);
        assert_eq!(b.y, TOPBAR_H);
    }

    #[test]
    fn badge_counts_from_signatures() {
        assert_eq!(badge_count(None), 0);
        assert_eq!(badge_count(Some("")), 0);
        assert_eq!(badge_count(Some("A|approve|ctx")), 1);
        assert_eq!(badge_count(Some("R|3")), 3);
        assert_eq!(badge_count(Some("R|500")), 99);
        assert_eq!(badge_count(Some("junk")), 0);
    }

    #[test]
    fn download_names_are_safe() {
        assert_eq!(sanitize_download_name("gambar.png"), "gambar.png");
        assert_eq!(sanitize_download_name("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_download_name(""), "unduhan");
        assert_eq!(sanitize_download_name(".hidden"), "hidden");
    }

    #[test]
    fn sanitize_names() {
        assert_eq!(sanitize_name("../../etc/passwd", "Akun"), "etc passwd");
        assert_eq!(sanitize_name("  Akun   kerja ", "Akun"), "Akun kerja");
        assert_eq!(sanitize_name("", "Akun"), "Akun");
        assert!(sanitize_name(&"x".repeat(100), "Akun").chars().count() <= 40);
    }
}
