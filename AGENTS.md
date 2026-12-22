# AGENTS.md — Z Deck

Desktop app (Tauri 2, macOS DMG via GitHub Actions) holding many
Muse accounts in one window. UI is Indonesian; code/comments/docs
(except README) are English. There is deliberately **no group-chat
feature** — do not add one, and no group-chat button in the sidebar.

## Locked decisions (chat surface + settings)

- **Custom chat is the default surface** (owner decision 2026-12-22,
  supersedes showing the muse.ai page as-is): the shell renders
  Z Deck's own per-account chat (sidebar account list, bubbles,
  composer). Clicking an account shows only that account's chat.
- **Mechanism, honestly:** no public Muse consumer chat API, so each
  account's isolated muse.ai webview stays as the hidden engine.
  `chat.rs` drives it with `eval` and reads replies/history from the
  DOM via intercepted signal navigations (`/__z-deck-chat/`). A miss
  is an error/timeout, never invented content. Rich page features
  (attachments, artifacts, approvals, widgets) are NOT recreated;
  the native page is shown only on demand (`set_engine_visible`) for
  sign-in/fallback, with a banner back to custom chat.
- **One central settings panel** (owner decision 2026-12-22): all
  accounts are configured in a single panel (one card per account
  inside it), never separate per-account settings panels.

## Locked decisions

- **VPN is per account** (owner decision, supersedes the old app's
  global route): each account owns a SOCKS5 forwarder
  (`src-tauri/src/forwarder.rs`) and, in WireGuard mode, its own
  wireproxy tunnel. One account's route change/failure must never
  disturb another account.
- **Fail-closed, per account:** while an account's WireGuard tunnel
  is connecting or unproven, its forwarder stays `Blocked` and its
  page stays hidden. "Connected" only after tunnel pong + exit-IP
  proof (exit IP readable through the tunnel and different from the
  direct IP; direct-probe failure + tunnel-probe success is accepted
  proof — see `connect_blocking`). Never fall back to the real IP.
- **Never recreate account webviews to change route.** A webview's
  `proxy_url` (its account forwarder) is fixed for its life; route
  changes flip the forwarder upstream and abort live connections.
  Sleep closes the webview, wake recreates it from the same profile.
- **Isolation:** `profile_identifier(uuid bytes)` on macOS/Windows,
  `data_directory` on Linux. Shell webview is proxy-free on
  macOS/Linux. Windows is not a target yet (per-account proxies vs
  WebView2 shared-environment rules are unresolved there).
- **Navigation:** in-app hosts are muse.ai + Google/Facebook/
  Apple/Microsoft/Meta sign-in and asset hosts (`nav.rs`) — never
  sacrifice a login domain. Pixel hosts (`fbthirdpartypixel.com`,
  `connect.facebook.net`) are denied silently and must never open
  the system browser. Other http/https opens the system browser;
  other schemes are refused. Auth popups reuse the account's profile
  + forwarder.
- **Secrets:** sanitized `.conf` only in `app_data_dir/vault/<id>.conf`
  (0600 unix), runtime wireproxy configs 0600 and deleted on stop.
  Private keys / `.conf` contents never reach the frontend, logs, or
  git. `wg.rs` whitelist is the only config entry point; do not
  loosen it. Engine stderr is never surfaced (it can echo config).
- **IPC:** capabilities are shell-only and every command rejects
  non-shell callers (`ensure_shell`). Account pages get zero Tauri
  access.
- **wireproxy** binary never enters git; version + SHA-256 pinned in
  `scripts/fetch-wireproxy.mjs` (v1.1.3). Bumping means updating
  checksums from the official release.
- **Bounds:** account-view rect is clamped in Rust (`clamp_bounds`)
  clear of sidebar (240px) / topbar (52px); frontend reports 0x0
  while settings covers the content area. Keep CSS and Rust
  constants in sync. The native view only paints when
  `engine_visible` names the active account; otherwise the custom
  chat owns the content area and engines stay hidden.
- **Chat route safety:** `send_chat_message`/`sync_chat_history`
  require an awake account on a proven route (Direct/Connected),
  same fail-closed rule as showing the page.
- **Tunnel death:** wireproxy process exit blocks that account
  immediately (monitor loop). `/readyz` pong staleness is not a
  death signal after connect (ICMP rate-limiting false alarms);
  manual Tes IP re-proves and blocks on failure.
- Dependency features are load-bearing: tauri `unstable` (child
  webviews), tauri `macos-proxy` on macOS (else `proxy_url` is
  silently ignored), ureq `socks-proxy` + `tls`.

## Verify before calling anything done

```bash
node --check src/main.js
node --check scripts/fetch-wireproxy.mjs
cargo fmt --manifest-path src-tauri/Cargo.toml --check
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml
```

Builds happen in GitHub Actions (`.github/workflows/build-macos.yml`,
arm64 + x64 DMG, no secrets); the owner does not run npm locally.
Real Gmail sign-in and a real provider tunnel can only be proven by
the owner on their Mac. Report exactly what is proven vs not; never
claim a DMG exists before the CI artifact does.

## Android app (`android/`, Kotlin native)

- **Native muse.ai page in-app** (owner decision 2026-12-22,
  supersedes the Android custom-chat preview; the macOS custom
  chat decision above is unchanged): the open account's real
  muse.ai page fills the app. Layout per owner screenshot
  2026-12-22: dark top bar (hamburger, active account name, VPN
  status green at right), hamburger opens a sidebar account list
  for switching. No bottom navigation bar (owner correction
  2026-12-22). No recreated chat, no group chat, no group-chat
  button.
- **Isolation:** AndroidX WebView `MULTI_PROFILE`, one profile per
  account, set before any load. Unsupported WebView = refuse to
  open accounts (fail-closed), never mix sessions.
- **VPN follows the open account** (Android WebView proxying is
  process-wide): only the open account's engine exists; its
  wireproxy tunnel starts and exit IP is proven before the page
  loads; switching stops the tunnel and destroys the engine
  (profile persists, no re-login). Fail-closed as on macOS.
- **wireproxy** ships as `jniLibs/arm64-v8a/libwireproxy.so`,
  fetched in CI from the pinned official linux_arm64 release
  (SHA-256 in `scripts/fetch-wireproxy.mjs`), never committed.
  APK is arm64-only.
- **One central settings panel** for all accounts, same as macOS.
- **No user-agent spoofing** for Google sign-in; default UA only.
  Gmail sign-in in Android WebView is unproven until the owner
  tries it on their phone.
- Builds: `.github/workflows/build-android.yml` (APK release
  `android-build-<run>`, signing key generated once and kept in
  the Actions cache, never committed). Owner runs no npm/Gradle.
