//! Navigation policy for account webviews.
//!
//! Three buckets, decided in Rust for every navigation and new-window
//! request (the init script below is only a convenience so external
//! link clicks are not swallowed by the page — Rust re-validates
//! everything it signals):
//!
//! 1. **In-app hosts** — Muse itself plus the sign-in providers and
//!    their asset hosts. These navigate inside the account webview /
//!    auth popup. No login domain is ever sacrificed: Gmail, Facebook,
//!    Apple, and Microsoft sign-in all stay in-app, in the account's
//!    own profile and through the account's own route.
//! 2. **Tracking/pixel hosts** (`fbthirdpartypixel.com`,
//!    `connect.facebook.net`) — denied silently. They must never
//!    become a system-browser tab; that was the "tab pixel kebuka
//!    sendiri" bug class.
//! 3. **Everything else** — a plain http/https *navigation* (redirect,
//!    subframe/embed load, sign-in provider we did not list) stays
//!    in-app and is never handed to the system browser: owner report
//!    2026-12-23, adding an account threw muse.ai open in the outside
//!    browser. Only a deliberate external *link click* (signalled by
//!    the init script) opens the system browser. Non-http(s) schemes
//!    (`file:`, `javascript:`, custom protocol handlers) are refused
//!    outright so a hostile page cannot launch arbitrary apps.

use tauri::Url;

/// Path prefix the init script navigates to; intercepted in
/// `on_navigation` and never actually loaded.
pub const SIGNAL_PREFIX: &str = "/__z-deck-external/";
/// Approval/badge signal from the poll script (lib.rs): payload is
/// the percent-encoded detector signature, or "none".
pub const APPROVAL_PREFIX: &str = "/__z-deck-approval/";
/// Download filename signal from the init script, sent through a
/// hidden iframe just before a download-attribute click proceeds,
/// so blob: downloads keep their real filename.
pub const DOWNLOAD_NAME_PREFIX: &str = "/__z-deck-download-name/";
/// Toast signal (e.g. fullscreen button found no video).
pub const TOAST_PREFIX: &str = "/__z-deck-toast/";
/// Blank-page signal from the approval poll: payload "1" = page is
/// still empty after its self-heal reloads (show the shell
/// placeholder instead of a white void), "0" = content appeared.
pub const BLANK_PREFIX: &str = "/__z-deck-blank/";

/// Hosts allowed inside an account webview (plus their subdomains):
/// Muse, Google sign-in + assets, Facebook, Apple, Microsoft, Meta.
const IN_APP_HOSTS: &[&str] = &[
    "muse.ai",
    "accounts.google.com",
    "google.com",
    "gstatic.com",
    "googleapis.com",
    "googleusercontent.com",
    "facebook.com",
    "appleid.apple.com",
    "login.microsoftonline.com",
    "meta.com",
];

/// Tracking/pixel hosts denied silently, never opened externally.
const TRACKING_HOSTS: &[&str] = &["fbthirdpartypixel.com", "connect.facebook.net"];

fn host_matches(host: &str, domains: &[&str]) -> bool {
    let host = host.to_ascii_lowercase();
    domains
        .iter()
        .any(|domain| host == *domain || host.ends_with(&format!(".{domain}")))
}

pub fn is_in_app_host(host: &str) -> bool {
    host_matches(host, IN_APP_HOSTS)
}

pub fn is_tracking_url(url: &Url) -> bool {
    match url.host_str() {
        Some(host) => host_matches(host, TRACKING_HOSTS),
        None => false,
    }
}

/// May this URL load inside the account webview?
///
/// Any http/https navigation may: sign-in flows redirect through
/// provider hosts we cannot enumerate (Google country domains,
/// `idmsa.apple.com`, `login.live.com`, captcha/challenge hosts),
/// and muse.ai embeds subframes from other hosts. Denying those
/// used to hand them to the system browser, which is exactly the
/// "klik tambah akun kelempar ke browser" bug. Deliberate external
/// link *clicks* still open the system browser, via the init
/// script's signal (see `external_target` / `parse_signal`), and
/// tracking hosts are still denied silently.
pub fn navigation_allowed(url: &Url) -> bool {
    match url.scheme() {
        // In-page constructs the app itself relies on.
        "about" | "data" | "blob" => true,
        "http" | "https" => !is_tracking_url(url),
        _ => false,
    }
}

/// A URL may be handed to the system browser only when it is plain
/// http/https to a host outside the in-app and tracking sets.
pub fn external_target(url: &Url) -> Option<String> {
    if url.scheme() != "http" && url.scheme() != "https" {
        return None;
    }
    if is_tracking_url(url) {
        return None;
    }
    let host = url.host_str()?;
    if is_in_app_host(host) {
        return None;
    }
    Some(url.to_string())
}

pub fn is_signal(url: &Url) -> bool {
    url.path().starts_with(SIGNAL_PREFIX)
}

/// Percent-encoded payload of a signal path with the given prefix.
pub fn signal_payload(url: &Url, prefix: &str) -> Option<String> {
    let encoded = url.path().strip_prefix(prefix)?;
    if encoded.len() > 4096 {
        return None;
    }
    percent_decode(encoded)
}

/// Parse the signal navigation back into the external URL to open.
/// Returns None for non-signal URLs and for targets that fail
/// validation (the navigation is still denied by the caller).
pub fn parse_signal(url: &Url) -> Option<String> {
    let encoded = url.path().strip_prefix(SIGNAL_PREFIX)?;
    let decoded = percent_decode(encoded)?;
    let target = Url::parse(&decoded).ok()?;
    external_target(&target)
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = input.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Init script for account (and auth popup) webviews. The native
/// navigation/new-window callbacks alone can miss `target="_blank"`
/// clicks and script `window.open` calls, making external links look
/// dead. This intercepts external-link clicks in the capture phase
/// and signals the shell through a same-origin path (the page has no
/// IPC), which Rust validates before opening the system browser.
/// In-app links — including every sign-in flow — keep native
/// behaviour, and tracking hosts are left to the Rust callbacks,
/// which deny them silently.
pub fn init_script() -> &'static str {
    r#"(function () {
  if (window.__zDeckExternalLinks) return;
  window.__zDeckExternalLinks = true;
  var IN_APP = ['muse.ai', 'accounts.google.com', 'google.com',
    'gstatic.com', 'googleapis.com', 'googleusercontent.com',
    'facebook.com', 'appleid.apple.com', 'login.microsoftonline.com',
    'meta.com'];
  var TRACKING = ['fbthirdpartypixel.com', 'connect.facebook.net'];
  function hostIn(host, list) {
    for (var i = 0; i < list.length; i++) {
      if (host === list[i] || host.endsWith('.' + list[i])) return true;
    }
    return false;
  }
  function isExternal(raw) {
    try {
      var u = new URL(raw, location.href);
      if (u.protocol !== 'http:' && u.protocol !== 'https:') return null;
      var host = u.hostname.toLowerCase();
      if (hostIn(host, IN_APP) || hostIn(host, TRACKING)) return null;
      return u.href;
    } catch (e) { return null; }
  }
  function signal(href) {
    // Hidden iframe, never location.assign: signalling must not
    // disturb the account page's own navigation.
    var frame = document.createElement('iframe');
    frame.style.display = 'none';
    frame.src = '/__z-deck-external/' + encodeURIComponent(href);
    (document.documentElement || document.body).appendChild(frame);
    setTimeout(function () { frame.remove(); }, 1000);
  }
  document.addEventListener('click', function (event) {
    if (event.defaultPrevented || event.button !== 0) return;
    var node = event.target;
    while (node && node.tagName !== 'A') node = node.parentElement;
    if (!node || !node.href) return;
    if (node.hasAttribute('download')) {
      // Blob/data downloads: signal the intended filename through
      // a hidden iframe, then let the ORIGINAL click proceed
      // untouched. Never preventDefault + re-click later (owner
      // report 2026-12-23: downloads did nothing): pages revoke
      // the blob URL right after their click, so a delayed
      // synthetic click pointed at a dead blob, and WKWebView
      // only treats the real click as a download
      // (shouldPerformDownload). The filename signal is queued
      // before the download destination is decided; if it ever
      // loses that race the file still downloads, just with a
      // fallback name.
      var name = node.getAttribute('download') || '';
      if (!name) {
        try {
          var parts = new URL(node.href, location.href).pathname.split('/');
          name = decodeURIComponent(parts[parts.length - 1] || '');
        } catch (e) { name = ''; }
      }
      var frame = document.createElement('iframe');
      frame.style.display = 'none';
      frame.src = '/__z-deck-download-name/' +
        encodeURIComponent(name || 'unduhan');
      document.documentElement.appendChild(frame);
      setTimeout(function () { frame.remove(); }, 1000);
      return;
    }
    var href = isExternal(node.href);
    if (!href) return;
    event.preventDefault();
    event.stopPropagation();
    signal(href);
  }, true);
  var nativeOpen = window.open;
  window.open = function (url) {
    if (url) {
      var href = isExternal(String(url));
      if (href) { signal(href); return null; }
    }
    return nativeOpen.apply(window, arguments);
  };
})();"#
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(raw: &str) -> Url {
        Url::parse(raw).unwrap()
    }

    #[test]
    fn muse_and_login_hosts_stay_in_app() {
        for raw in [
            "https://muse.ai/",
            "https://muse.ai/chat/123",
            "https://accounts.google.com/signin",
            "https://www.google.com/",
            "https://fonts.gstatic.com/s/font.woff2",
            "https://lh3.googleusercontent.com/a/photo",
            "https://www.facebook.com/login",
            "https://appleid.apple.com/auth/authorize",
            "https://login.microsoftonline.com/common/oauth2",
            "https://www.meta.com/",
        ] {
            assert!(navigation_allowed(&url(raw)), "{raw}");
            assert_eq!(external_target(&url(raw)), None, "{raw}");
        }
    }

    #[test]
    fn lookalike_hosts_are_not_in_app_hosts() {
        // They may still *navigate* in-app (redirects/embeds stay
        // inside, never thrown to the system browser), but they are
        // not trusted in-app hosts, so a deliberate click on one is
        // treated as an external link.
        for raw in [
            "https://muse.ai.evil.com/",
            "https://notmuse.ai/",
            "https://google.com.evil.com/",
        ] {
            let u = url(raw);
            assert!(!is_in_app_host(u.host_str().unwrap()), "{raw}");
            assert!(navigation_allowed(&u), "{raw}");
            assert_eq!(external_target(&u), Some(raw.to_string()), "{raw}");
        }
    }

    #[test]
    fn unlisted_signin_and_embed_hosts_stay_in_app() {
        // Provider/challenge hosts a login flow can redirect through;
        // none of these may be handed to the system browser by a
        // plain navigation.
        for raw in [
            "https://accounts.google.co.id/signin",
            "https://idmsa.apple.com/appleauth/auth/signin",
            "https://login.live.com/oauth20_authorize.srf",
            "https://challenges.cloudflare.com/turnstile",
            "https://www.youtube.com/embed/abc",
        ] {
            assert!(navigation_allowed(&url(raw)), "{raw}");
        }
    }

    #[test]
    fn pixel_hosts_are_denied_silently() {
        for raw in [
            "https://fbthirdpartypixel.com/tr?id=123",
            "https://connect.facebook.net/en_US/fbevents.js",
            "https://www.connect.facebook.net/signals",
        ] {
            let u = url(raw);
            assert!(is_tracking_url(&u), "{raw}");
            assert!(!navigation_allowed(&u), "{raw}");
            // Crucially: never handed to the system browser.
            assert_eq!(external_target(&u), None, "{raw}");
        }
    }

    #[test]
    fn external_https_link_opens_in_system_browser() {
        assert_eq!(
            external_target(&url("https://example.com/artikel?x=1")),
            Some("https://example.com/artikel?x=1".to_string())
        );
        // A plain navigation to it stays in-app; only the click
        // signal above opens the system browser.
        assert!(navigation_allowed(&url("https://example.com/")));
    }

    #[test]
    fn dangerous_schemes_are_refused() {
        for raw in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "ms-msdt:/id",
            "intent://scan/#Intent;scheme=zxing;end",
        ] {
            if let Ok(parsed) = Url::parse(raw) {
                assert_eq!(external_target(&parsed), None, "{raw}");
                assert!(!navigation_allowed(&parsed), "{raw}");
            }
        }
    }

    #[test]
    fn signal_round_trips() {
        let target = "https://example.com/artikel?a=1&b=2";
        let encoded = target
            .replace('%', "%25")
            .replace(':', "%3A")
            .replace('/', "%2F")
            .replace('?', "%3F")
            .replace('&', "%26")
            .replace('=', "%3D");
        let signal = url(&format!("https://muse.ai{SIGNAL_PREFIX}{encoded}"));
        assert!(is_signal(&signal));
        assert_eq!(parse_signal(&signal), Some(target.to_string()));
    }

    #[test]
    fn approval_and_download_signals_parse() {
        let u = url("https://muse.ai/__z-deck-approval/A%7Capprove%7Cctx");
        assert_eq!(
            signal_payload(&u, APPROVAL_PREFIX).as_deref(),
            Some("A|approve|ctx")
        );
        let u = url("https://muse.ai/__z-deck-download-name/gambar%20saya.png");
        assert_eq!(
            signal_payload(&u, DOWNLOAD_NAME_PREFIX).as_deref(),
            Some("gambar saya.png")
        );
        assert_eq!(signal_payload(&u, APPROVAL_PREFIX), None);
    }

    #[test]
    fn signal_to_internal_pixel_or_scheme_is_refused() {
        for target in [
            "https%3A%2F%2Fmuse.ai%2Fchat",
            "https%3A%2F%2Ffbthirdpartypixel.com%2Ftr",
            "file%3A%2F%2F%2Fetc%2Fpasswd",
        ] {
            let signal = url(&format!("https://muse.ai{SIGNAL_PREFIX}{target}"));
            assert!(is_signal(&signal));
            assert_eq!(parse_signal(&signal), None, "{target}");
        }
    }
}
