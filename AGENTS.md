# AGENTS.md — Z Deck

Desktop app (Tauri 2, macOS DMG via GitHub Actions) holding many
Muse accounts in one window. UI is Indonesian; code/comments/docs
(except README) are English. There is deliberately **no group-chat
feature** — do not add one, and no group-chat button in the sidebar.

## Locked decisions (surface + settings)

- **Native muse.ai page in-app** (owner correction 2026-12-22,
  supersedes the custom-chat build; owner clarified they meant the
  real Muse page inside the app, same as Android): the open
  account's real muse.ai page fills the content area. Sidebar
  switches accounts without re-login. No recreated chat, no group
  chat, no group-chat button, no bottom navigation.
- **Appearance matches the approved Android layout** (owner
  decision 2026-12-23, "update semua" + "mulai dari tampilannya"):
  dark top bar full width (hamburger, active account name, reload
  + video-fullscreen buttons, VPN status at right), hamburger
  opens the account sidebar drawer (content rect shrinks while
  open), no bottom navigation. Sidebar/topbar stay dark;
  settings/placeholder follow system dark/light.
- **Settings follow the Muse Deck concept where it makes sense on
  Mac** (owner decision 2026-12-22): sidebar carries "Jalur
  internet" for the active account (VPN status, exit IP, import
  .conf / manage VPN, Tes kebocoran), then Pengaturan: Privasi,
  Tes kebocoran, Bahasa, Pembaruan, Diagnostik, Unduhan,
  Notifikasi, Ulangi tour — every item does real work. Unlike
  Android, **VPN stays per account on macOS** (per-account
  wireproxy + forwarder works there), so Jalur internet is the
  active account's route, not one global tunnel.
- **Android extras on Mac** (owner approved 2026-12-23): approval
  notifications (osascript, sound; toggle in Notifikasi) +
  sidebar number badges — awake accounts stay alive hidden as
  watchers, polled every 4s by eval-ing the same detector as
  Android; the detector signals Rust through an intercepted
  `/__z-deck-approval/` navigation (account pages still get zero
  IPC). Sleeping accounts are not watched; nothing works once
  the app is closed. Automatic update check on launch against
  GitHub `build-<run>` releases (build number stamped from
  `GITHUB_RUN_NUMBER` in build.rs; local builds stamp 0 and never
  claim an update). Last opened account restored (persisted
  active id). Video fullscreen button uses the native player, so
  orientation follows the video's own shape. Downloads land in
  the Mac Downloads folder (`on_download`), blob: links included
  — the init script signals the intended filename through a
  hidden iframe before the download click proceeds; existing
  files are never overwritten.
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
  below the topbar (52px); the sidebar is a drawer and the
  frontend-reported content rect already excludes it while open,
  so x may be 0. Frontend reports 0x0 while settings covers the
  content area. Keep CSS and Rust constants in sync. The native
  view paints for the active, awake, route-proven account; other
  awake accounts stay alive hidden as watchers. **macOS titlebar
  offset (owner screenshot 2026-12-23, build-24):** the shell
  viewport starts below the window titlebar but native account
  webviews are positioned from the top of the whole window frame,
  so Rust adds the titlebar height (outer − inner window height,
  `frame_top_offset`) to the reported y — without it the account
  page paints over the topbar's lower half and cuts off the
  reload/fullscreen/VPN-status controls. A shown account sitting
  on `about:blank` is navigated home, and the 4s poll reloads a
  settled-but-empty page at most 3 times (white-void self-heal).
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
  muse.ai page fills the app. Layout per owner screenshots
  2026-12-22: dark top bar (hamburger, active account name, VPN
  status green at right), hamburger opens a sidebar account list
  for switching. No bottom navigation bar (owner correction
  2026-12-22). No recreated chat, no group chat, no group-chat
  button.
- **Settings follow the Muse Deck concept** (owner decision
  2026-12-22, screenshot): the sidebar carries, below the account
  list, "Jalur internet" (VPN status, exit IP, selected profile
  name, VPN switch, Impor file .conf, Kelola profil VPN, the
  one-VPN/app-traffic-only note), then "Pengaturan": Privasi, Tes
  kebocoran, Bahasa, Pembaruan, Diagnostik, Unduhan, Notifikasi,
  Ulangi tour. Every menu item does real work; no fake buttons.
- **Isolation:** AndroidX WebView `MULTI_PROFILE`, one profile per
  account, set before any load. Unsupported WebView = refuse to
  open accounts (fail-closed), never mix sessions.
- **VPN is ONE system tunnel for the whole app** (owner decision
  2026-12-22, supersedes the per-account wireproxy route; settings
  are NOT per user): all accounts share the selected profile.
  Engine is the official WireGuard embeddable tunnel library
  (`com.wireguard.android:tunnel`, GoBackend behind `VpnService`,
  the route the owner's Muse Deck proved on their phone). The
  runtime config always injects `IncludedApplications=<own
  package>` (`Wg.runtimeConf`); imported files cannot choose apps
  (parser strips those keys), so only Z Deck traffic enters the
  tunnel. Android allows one active VPN; ours replaces another
  app's while on. Fail-closed: while VPN is on but exit IP is not
  proven different from the direct IP, account pages stay blocked;
  tunnel drop while connected blocks immediately. Never fall back
  to the real IP silently.
- **Why not wireproxy on Android:** the official linux_arm64
  wireproxy binary is a non-PIE `ET_EXEC` executable and Android
  refuses to exec it ("Mesin VPN berhenti langsung" on the owner's
  phone, 2026-12-22). Do not reintroduce it as the Android engine.
  The Android workflow still fetches/bundles it as
  `libwireproxy.so` (unused, ~9 MB) because the workflow file
  cannot be pushed through the GitHub connector (no `workflows`
  permission); removing that step needs a browser edit of
  `.github/workflows/build-android.yml`. APK is arm64-only.
- **Profiles:** imported `.conf` files become named global VPN
  profiles (name from the file name), stored sanitized in
  app-private `vault/vpn-<id>.conf`; per-account configs from the
  old build migrate to profiles on first run. Private keys never
  reach UI/logs/git; engine errors are classified, never echoed.
- **Approval notifications + sidebar badges** (owner approved
  2026-12-22): poll every 4s for a visible approve/allow button
  with approval wording in the surrounding card; on appearance post
  a high-importance sounding notification (channel
  `zdeck-approvals`, POST_NOTIFICATIONS requested). Other awake
  accounts stay alive as hidden watcher WebViews (own profile) so
  a reply/approval waiting there shows a red number badge in the
  sidebar; sleeping accounts are not watched, and nothing works
  once the app is closed entirely — tell the owner those limits.
  Toggle in Notifikasi; re-arm after two empty polls.
- **Owner-approved Android extras (2026-12-22):** automatic update
  check on launch (silent unless a newer android-build exists),
  remember last opened account, reload button in the top bar,
  dark/light follows the phone (palette + WebView force-dark),
  fullscreen button in the top bar for generated videos (HTML5
  custom-view fullscreen + immersive, Back exits; orientation
  follows the video's own shape — vertical Shorts stay portrait,
  wide videos rotate to landscape, owner correction 2026-12-23),
  downloads land in the phone's normal Downloads folder (public
  DIRECTORY_DOWNLOADS / MediaStore Downloads for blob/data, never
  a custom app folder).
- **No user-agent spoofing** for Google sign-in; default UA only.
  Gmail sign-in in Android WebView is unproven until the owner
  tries it on their phone.
- Builds: `.github/workflows/build-android.yml` (APK release
  `android-build-<run>`, signing key generated once and kept in
  the Actions cache, never committed). Owner runs no npm/Gradle.
