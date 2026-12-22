//! Z Deck — many Muse accounts in one window, VPN per account.
//!
//! Architecture in one paragraph: the shell webview renders the
//! Indonesian UI (sidebar, Z Deck's own per-account chat, one central
//! settings panel) and reports the content rect; each account gets
//! one native child webview placed in that rect, created lazily on
//! first open and never recreated for route changes. That webview is
//! the hidden engine behind the custom chat (see `chat.rs`): it is
//! only shown on demand for sign-in or as a native-page fallback,
//! never as the default chat surface. There is no group chat. Each account has its own isolated browser profile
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

mod chat;
mod forwarder;
mod nav;
mod tunnel;
mod wg;

use forwarder::{Forwarder, Upstream};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::webview::{NewWindowResponse, WebviewBuilder};
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, Url, WebviewUrl, WindowBuilder,
};

const HOME_URL: &str = "https://muse.ai";
/// Shell chrome dimensions; account-webview bounds are clamped so a
/// frontend-reported rect can never cover the sidebar/topbar.
const SIDEBAR_W: f64 = 240.0;
const TOPBAR_H: f64 = 52.0;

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

#[derive(Clone, Default, Serialize, Deserialize)]
struct Persist {
    accounts: Vec<Account>,
    active_id: Option<String>,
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
    /// True while the settings panel (or any shell overlay) covers
    /// the content area: the native account view must hide, or it
    /// would paint over the panel.
    bounds_hidden: Mutex<bool>,
    /// Account whose native page is explicitly shown (sign-in /
    /// fallback). None = custom chat surface for everyone; the
    /// account webviews stay hidden engines.
    engine_visible: Mutex<Option<String>>,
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
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct StateView {
    accounts: Vec<AccountView>,
    active_id: Option<String>,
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
            }
        })
        .collect();
    StateView {
        accounts,
        active_id: persist.active_id,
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

/// Shared navigation decision for account views and auth popups.
/// Returns true when the URL may load in-app. Chat-bridge signals
/// from an account page are turned into `chat-event`s for the shell
/// and denied (never loaded).
fn nav_decision(app: &AppHandle, account_id: Option<&str>, url: &Url) -> bool {
    if chat::is_signal(url) {
        if let Some(id) = account_id {
            if let Some(event) = chat::parse_signal(url, id) {
                let _ = app.emit("chat-event", event);
            }
        }
        return false;
    }
    if nav::is_signal(url) {
        if let Some(target) = nav::parse_signal(url) {
            open_external(&target);
        }
        return false;
    }
    // Pixel/tracking: deny silently, never a system-browser tab.
    if nav::is_tracking_url(url) {
        return false;
    }
    if nav::navigation_allowed(url) {
        return true;
    }
    if let Some(target) = nav::external_target(url) {
        open_external(&target);
    }
    false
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

// ----------------------------------------------------------------- webviews

/// Show the native page only for the active, awake, route-proven
/// account the user explicitly asked to see (sign-in / fallback);
/// hide everything else. The default surface is the shell's custom
/// chat. Connecting/blocked accounts stay hidden (fail-closed: the
/// page neither shows nor loads on the wrong route).
fn refresh_visibility(app: &AppHandle) {
    let state = app.state::<AppState>();
    let persist = state.persist.lock().unwrap().clone();
    let bounds = *state.bounds.lock().unwrap();
    let hidden = *state.bounds_hidden.lock().unwrap();
    let engine_visible = state.engine_visible.lock().unwrap().clone();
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
                    && engine_visible.as_deref() == Some(account.id.as_str())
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
            } else {
                let _ = webview.hide();
            }
        }
    }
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
    let nav_account_id = account.id.clone();
    let mut builder = WebviewBuilder::new(
        account_label(&account.id),
        WebviewUrl::External(Url::parse(HOME_URL).unwrap()),
    )
    .user_agent(user_agent())
    .initialization_script(nav::init_script())
    .zoom_hotkeys_enabled(true)
    .on_navigation(move |url| nav_decision(&app_nav, Some(&nav_account_id), url))
    .on_new_window(move |url, features| {
        // Pixel popups die silently; other external links go to the
        // system browser; only in-app (auth) popups open, with the
        // same profile + same forwarder as the account.
        if nav::is_tracking_url(&url) {
            return NewWindowResponse::Deny;
        }
        if !nav::navigation_allowed(&url) {
            if let Some(target) = nav::external_target(&url) {
                open_external(&target);
            }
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
        let visited_auth = Arc::new(AtomicBool::new(false));
        let visited_nav = visited_auth.clone();
        let app_close = app_popup.clone();
        let auth_label_close = auth_label.clone();
        let account_label_reload = account_label(&popup_account.id);
        let popup_chat_id = popup_account.id.clone();
        let mut window_builder = tauri::WebviewWindowBuilder::new(
            &app_popup,
            &auth_label,
            WebviewUrl::External(url),
        )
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
            nav_decision(&app_close, Some(&popup_chat_id), url)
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

/// Clamp the frontend-reported content rect inside the window and
/// clear of the sidebar/topbar, so the native account view can never
/// cover the shell chrome or spill past the window edge.
fn clamp_bounds(x: f64, y: f64, width: f64, height: f64, inner_w: f64, inner_h: f64) -> Bounds {
    let x = x.clamp(SIDEBAR_W, (inner_w - 50.0).max(SIDEBAR_W));
    let y = y.clamp(TOPBAR_H, (inner_h - 50.0).max(TOPBAR_H));
    Bounds {
        x,
        y,
        width: width.clamp(50.0, (inner_w - x).max(50.0)),
        height: height.clamp(50.0, (inner_h - y).max(50.0)),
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
    ensure_webview(&app, &account)?;
    // A brand-new account must sign in on the native page first;
    // afterwards the custom chat is the default surface.
    {
        let state = app.state::<AppState>();
        *state.engine_visible.lock().unwrap() = Some(account.id.clone());
    }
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
    {
        let state = app.state::<AppState>();
        let mut visible = state.engine_visible.lock().unwrap();
        if visible.as_deref() == Some(id.as_str()) {
            *visible = None;
        }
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
    ensure_webview(&app, &account)?;
    // Switching accounts always lands on that account's custom chat;
    // the native page only appears when explicitly requested.
    {
        let state = app.state::<AppState>();
        *state.engine_visible.lock().unwrap() = None;
    }
    refresh_visibility(&app);
    emit_state(&app);
    Ok(snapshot(&app))
}

#[tauri::command]
fn set_bounds(
    app: AppHandle,
    webview: tauri::Webview,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> Result<(), String> {
    ensure_shell(&webview)?;
    let state = app.state::<AppState>();
    if width < 10.0 || height < 10.0 {
        // Shell overlay (settings) covers the content area.
        *state.bounds_hidden.lock().unwrap() = true;
    } else {
        let (inner_w, inner_h) = app
            .get_window("main")
            .and_then(|w| {
                let size = w.inner_size().ok()?;
                let scale = w.scale_factor().unwrap_or(1.0);
                Some((size.width as f64 / scale, size.height as f64 / scale))
            })
            .unwrap_or((1280.0, 800.0));
        *state.bounds.lock().unwrap() = clamp_bounds(x, y, width, height, inner_w, inner_h);
        *state.bounds_hidden.lock().unwrap() = false;
    }
    drop(state);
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
    if let Some(webview) = app.get_webview(&account_label(&id)) {
        webview
            .reload()
            .map_err(|e| format!("Tidak bisa memuat ulang: {e}"))?;
    }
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
        let is_active = {
            let state = app.state::<AppState>();
            let persist = state.persist.lock().unwrap();
            persist.active_id.as_deref() == Some(id.as_str())
        };
        if is_active {
            ensure_webview(&app, &account)?;
        }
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

// ------------------------------------------------------------- custom chat

/// The account must be awake and on a proven route before its hidden
/// engine page may be driven; otherwise chat would leak onto the
/// wrong route exactly like showing the page would.
fn ensure_chat_ready(app: &AppHandle, id: &str) -> Result<Account, String> {
    let account = get_account(app, id)?;
    if account.sleeping {
        return Err("Akun sedang tidur. Bangunkan dulu di Pengaturan.".to_string());
    }
    ensure_runtime(app, &account)?;
    let viewable = {
        let state = app.state::<AppState>();
        let runtimes = state.runtimes.lock().unwrap();
        matches!(
            runtimes.get(id).map(|r| &r.status),
            Some(Status::Direct) | Some(Status::Connected)
        )
    };
    if !viewable {
        return Err(
            "Rute akun ini belum terbukti aman (VPN belum terhubung), jadi chat ditahan."
                .to_string(),
        );
    }
    ensure_webview(app, &account)?;
    Ok(account)
}

#[tauri::command]
fn send_chat_message(
    app: AppHandle,
    webview: tauri::Webview,
    id: String,
    message: String,
) -> Result<(), String> {
    ensure_shell(&webview)?;
    let message = message.trim().to_string();
    if message.is_empty() {
        return Err("Pesan kosong.".to_string());
    }
    if message.chars().count() > 20000 {
        return Err("Pesan terlalu panjang.".to_string());
    }
    ensure_chat_ready(&app, &id)?;
    let engine = app
        .get_webview(&account_label(&id))
        .ok_or_else(|| "Mesin chat akun belum siap. Coba lagi sebentar.".to_string())?;
    engine
        .eval(chat::send_script(&message))
        .map_err(|e| format!("Tidak bisa mengirim ke akun ini: {e}"))
}

#[tauri::command]
fn sync_chat_history(
    app: AppHandle,
    webview: tauri::Webview,
    id: String,
) -> Result<(), String> {
    ensure_shell(&webview)?;
    ensure_chat_ready(&app, &id)?;
    let engine = app
        .get_webview(&account_label(&id))
        .ok_or_else(|| "Mesin chat akun belum siap. Coba lagi sebentar.".to_string())?;
    engine
        .eval(chat::history_script())
        .map_err(|e| format!("Tidak bisa membaca riwayat akun ini: {e}"))
}

/// Show/hide the native muse.ai page for one account (sign-in and
/// fallback for page-only features). Hiding returns to custom chat.
#[tauri::command]
fn set_engine_visible(
    app: AppHandle,
    webview: tauri::Webview,
    id: String,
    visible: bool,
) -> Result<StateView, String> {
    ensure_shell(&webview)?;
    let account = get_account(&app, &id)?;
    if visible {
        ensure_runtime(&app, &account)?;
        ensure_webview(&app, &account)?;
    }
    {
        let state = app.state::<AppState>();
        *state.engine_visible.lock().unwrap() =
            if visible { Some(id.clone()) } else { None };
    }
    refresh_visibility(&app);
    if visible && !account.sleeping {
        if let Some(engine) = app.get_webview(&account_label(&id)) {
            let _ = engine.set_focus();
        }
    }
    Ok(snapshot(&app))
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
                    x: SIDEBAR_W,
                    y: TOPBAR_H,
                    width: 1280.0 - SIDEBAR_W,
                    height: 800.0 - TOPBAR_H,
                }),
                bounds_hidden: Mutex::new(false),
                engine_visible: Mutex::new(None),
            });

            let window = WindowBuilder::new(app, "main")
                .title("Z Deck")
                .inner_size(1280.0, 800.0)
                .min_inner_size(900.0, 600.0)
                .build()?;

            // Shell webview: no proxy on macOS/Linux (each account
            // has its own data store and its own forwarder; proxying
            // the shell would route the local UI through one
            // account's tunnel). See AGENTS.md for the Windows note.
            let shell = WebviewBuilder::new("shell", WebviewUrl::App("index.html".into()));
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
                    }
                });
            }

            // Runtimes for every account; WireGuard tunnels for awake
            // accounts connect in the background (fail-closed until
            // proven), account webviews stay lazy — only the active
            // one is created now.
            for account in &accounts {
                let _ = ensure_runtime(app.handle(), account);
                if !account.sleeping && account.route_mode == "wireguard" && account.has_conf {
                    spawn_connect(app.handle(), &account.id);
                }
            }
            if let Some(active) = accounts
                .iter()
                .find(|a| Some(&a.id) == active_id.as_ref())
            {
                let _ = ensure_webview(app.handle(), active);
            }
            refresh_visibility(app.handle());
            monitor_loop(app.handle().clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_state,
            add_account,
            rename_account,
            remove_account,
            switch_account,
            set_bounds,
            reload_account,
            set_sleeping,
            set_route_direct,
            set_route_wireguard,
            import_wireguard,
            test_ip,
            send_chat_message,
            sync_chat_history,
            set_engine_visible,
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
    fn bounds_never_cover_chrome_or_leave_window() {
        let b = clamp_bounds(0.0, 0.0, 4000.0, 4000.0, 1280.0, 800.0);
        assert_eq!(b.x, SIDEBAR_W);
        assert_eq!(b.y, TOPBAR_H);
        assert_eq!(b.x + b.width, 1280.0);
        assert_eq!(b.y + b.height, 800.0);
        // A correct rect passes through unchanged.
        let b = clamp_bounds(240.0, 52.0, 1040.0, 748.0, 1280.0, 800.0);
        assert_eq!((b.x, b.y, b.width, b.height), (240.0, 52.0, 1040.0, 748.0));
    }

    #[test]
    fn sanitize_names() {
        assert_eq!(sanitize_name("../../etc/passwd", "Akun"), "etc passwd");
        assert_eq!(sanitize_name("  Akun   kerja ", "Akun"), "Akun kerja");
        assert_eq!(sanitize_name("", "Akun"), "Akun");
        assert!(sanitize_name(&"x".repeat(100), "Akun").chars().count() <= 40);
    }
}
