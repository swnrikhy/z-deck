//! Custom per-account chat UI bridge.
//!
//! The shell renders Z Deck's own chat (sidebar account list, message
//! bubbles, composer, one central settings panel). There is no group
//! chat: selecting an account shows only that account's chat.
//!
//! Honest mechanism: Muse consumer accounts have no public chat API
//! this app can call, so each account still owns one isolated
//! muse.ai webview (own profile, own VPN forwarder) acting as the
//! hidden engine. The shell drives that page with `eval` (fill the
//! composer, click send) and the page reports back by navigating to a
//! same-origin signal path that `on_navigation` intercepts and denies.
//! The native page is only shown on demand (sign-in / fallback), never
//! as the default chat surface.
//!
//! Limits: replies are read from the DOM of the chat currently open
//! in that account, so the account must be signed in and sitting on
//! the intended chat. muse.ai's DOM can change at any time; the
//! selectors are broad fallbacks and a miss is reported as an
//! error/timeout, never invented. Rich page features (attachments,
//! artifacts, approvals, widgets) are not recreated in the custom
//! chat; the native-page fallback exists for those.

use serde::Serialize;
use tauri::Url;

/// Path prefix the injected script navigates to; intercepted in
/// `on_navigation` and never actually loaded.
pub const SIGNAL_PREFIX: &str = "/__z-deck-chat/";

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatEvent {
    pub account_id: String,
    /// "sent" | "partial" | "reply" | "history" | "error" | "timeout"
    pub kind: String,
    pub text: String,
    pub detail: String,
    /// Chunking for long payloads: 0-based index and total count.
    pub seq: u32,
    pub total: u32,
}

pub fn is_signal(url: &Url) -> bool {
    url.path().starts_with(SIGNAL_PREFIX)
}

pub fn parse_signal(url: &Url, account_id: &str) -> Option<ChatEvent> {
    let encoded = url.path().strip_prefix(SIGNAL_PREFIX)?;
    let decoded = percent_decode(encoded)?;
    let value: serde_json::Value = serde_json::from_str(&decoded).ok()?;
    let kind = value.get("kind")?.as_str()?.to_string();
    if !matches!(
        kind.as_str(),
        "sent" | "partial" | "reply" | "history" | "error" | "timeout"
    ) {
        return None;
    }
    Some(ChatEvent {
        account_id: account_id.to_string(),
        kind,
        text: value
            .get("text")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        detail: value
            .get("detail")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        seq: value.get("seq").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
        total: value.get("total").and_then(|v| v.as_u64()).unwrap_or(1) as u32,
    })
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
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

/// Shared page helpers: signal channel, composer finder, message
/// extraction. Kept as one string so send/history scripts agree on
/// selectors.
const PAGE_HELPERS: &str = r#"
  function signal(obj) {
    try {
      location.href = location.origin + "__SIGNAL_PREFIX__" +
        encodeURIComponent(JSON.stringify(obj));
    } catch (e) {}
  }
  function signalChunks(kind, text) {
    var chunks = [];
    for (var i = 0; i < text.length; i += 1200) {
      chunks.push(text.slice(i, i + 1200));
    }
    if (!chunks.length) chunks.push("");
    chunks.forEach(function (chunk, idx) {
      setTimeout(function () {
        signal({ kind: kind, text: chunk, seq: idx, total: chunks.length });
      }, idx * 350);
    });
  }
  function visible(el) {
    if (!el) return false;
    var r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0 &&
      getComputedStyle(el).visibility !== "hidden" &&
      getComputedStyle(el).display !== "none";
  }
  function findInput() {
    var candidates = document.querySelectorAll(
      'textarea, [contenteditable="true"], [role="textbox"]');
    var best = null;
    for (var i = 0; i < candidates.length; i++) {
      var el = candidates[i];
      if (!visible(el) || el.disabled || el.readOnly) continue;
      // The composer sits at the bottom; search boxes sit at the top.
      if (!best ||
          el.getBoundingClientRect().top >= best.getBoundingClientRect().top) {
        best = el;
      }
    }
    return best;
  }
  function roleOf(el) {
    var node = el;
    for (var depth = 0; node && depth < 6; depth++) {
      var role = (node.getAttribute && (
        node.getAttribute("data-message-author-role") ||
        node.getAttribute("data-role") ||
        node.getAttribute("data-testid") || "")) || "";
      role = String(role).toLowerCase();
      if (role.indexOf("assistant") !== -1) return "assistant";
      if (role.indexOf("user") !== -1 || role.indexOf("human") !== -1) return "user";
      node = node.parentElement;
    }
    return "";
  }
  function extractMessages() {
    var sels = [
      '[data-message-author-role]',
      '[data-role="assistant"], [data-role="user"]',
      '[data-testid*="message"]',
      'main article'
    ];
    for (var s = 0; s < sels.length; s++) {
      var nodes = document.querySelectorAll(sels[s]);
      var out = [];
      var seen = [];
      for (var i = 0; i < nodes.length; i++) {
        var text = (nodes[i].innerText || "").trim();
        if (!text || seen.indexOf(text) !== -1) continue;
        seen.push(text);
        out.push({ role: roleOf(nodes[i]) || "assistant", text: text });
      }
      if (out.length) return out;
    }
    return [];
  }
  function lastAssistant() {
    var msgs = extractMessages();
    for (var i = msgs.length - 1; i >= 0; i--) {
      if (msgs[i].role === "assistant") return msgs[i].text;
    }
    return "";
  }
"#;

fn helpers() -> String {
    PAGE_HELPERS.replace("__SIGNAL_PREFIX__", SIGNAL_PREFIX)
}

/// Read the currently open conversation and signal it back as chunked
/// JSON: [{role:"user"|"assistant", text:"..."}, ...]
pub fn history_script() -> String {
    format!(
        r#"(function () {{
{helpers}
  try {{
    var msgs = extractMessages();
    if (!msgs.length) {{
      signal({{ kind: "error", detail: "history-empty" }});
      return;
    }}
    signalChunks("history", JSON.stringify(msgs.slice(-60)));
  }} catch (e) {{
    signal({{ kind: "error", detail: "history-failed" }});
  }}
}})();"#,
        helpers = helpers()
    )
}

/// Fill the account page composer, send, then watch for the reply.
/// Emits "partial" while the reply text is still changing and one
/// final chunked "reply" once it is stable across two polls.
/// Gives up after 5 minutes with a timeout signal.
pub fn send_script(message: &str) -> String {
    let message_json =
        serde_json::to_string(message).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        r#"(function () {{
  var MESSAGE = {message_json};
{helpers}
  if (window.__zDeckChatWatcher) {{
    clearInterval(window.__zDeckChatWatcher);
    window.__zDeckChatWatcher = null;
  }}
  var input = findInput();
  if (!input) {{
    signal({{ kind: "error", detail: "chat-input-not-found" }});
    return;
  }}
  var baseline = lastAssistant();
  input.focus();
  if (input.tagName === "TEXTAREA" || input.tagName === "INPUT") {{
    var proto = input.tagName === "TEXTAREA"
      ? window.HTMLTextAreaElement.prototype
      : window.HTMLInputElement.prototype;
    var setter = Object.getOwnPropertyDescriptor(proto, "value").set;
    setter.call(input, MESSAGE);
    input.dispatchEvent(new Event("input", {{ bubbles: true }}));
    input.dispatchEvent(new Event("change", {{ bubbles: true }}));
  }} else {{
    document.execCommand("selectAll", false, null);
    document.execCommand("insertText", false, MESSAGE);
    input.dispatchEvent(new InputEvent("input", {{ bubbles: true }}));
  }}
  function findSendButton() {{
    var buttons = document.querySelectorAll("button");
    var fallback = null;
    for (var i = 0; i < buttons.length; i++) {{
      var b = buttons[i];
      if (!visible(b) || b.disabled) continue;
      var label = ((b.getAttribute("aria-label") || "") + " " +
        (b.getAttribute("title") || "") + " " + (b.innerText || ""))
        .toLowerCase();
      if (label.indexOf("send") !== -1 || label.indexOf("kirim") !== -1) {{
        return b;
      }}
      if (b.type === "submit") fallback = b;
    }}
    return fallback;
  }}
  setTimeout(function () {{
    var btn = findSendButton();
    if (btn) {{
      btn.click();
    }} else {{
      ["keydown", "keypress", "keyup"].forEach(function (type) {{
        input.dispatchEvent(new KeyboardEvent(type, {{
          key: "Enter", code: "Enter", keyCode: 13, which: 13,
          bubbles: true, cancelable: true
        }}));
      }});
    }}
    signal({{ kind: "sent" }});
    var started = Date.now();
    var lastSeen = "";
    var stablePolls = 0;
    window.__zDeckChatWatcher = setInterval(function () {{
      if (Date.now() - started > 5 * 60 * 1000) {{
        clearInterval(window.__zDeckChatWatcher);
        window.__zDeckChatWatcher = null;
        signal({{ kind: "timeout", detail: "no-reply-5min" }});
        return;
      }}
      var current = lastAssistant();
      if (!current || current === baseline) return;
      if (current !== lastSeen) {{
        lastSeen = current;
        stablePolls = 0;
        signalChunks("partial", current);
        return;
      }}
      stablePolls += 1;
      if (stablePolls >= 1) {{
        clearInterval(window.__zDeckChatWatcher);
        window.__zDeckChatWatcher = null;
        signalChunks("reply", current);
      }}
    }}, 2500);
  }}, 350);
}})();"#,
        message_json = message_json,
        helpers = helpers()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signal_roundtrip() {
        let payload = "%7B%22kind%22%3A%22reply%22%2C%22text%22%3A%22halo%20dunia%22%2C%22seq%22%3A0%2C%22total%22%3A1%7D";
        let url = Url::parse(&format!("https://muse.ai{SIGNAL_PREFIX}{payload}")).unwrap();
        assert!(is_signal(&url));
        let event = parse_signal(&url, "acc-1").expect("valid signal");
        assert_eq!(event.kind, "reply");
        assert_eq!(event.text, "halo dunia");
        assert_eq!(event.account_id, "acc-1");
    }

    #[test]
    fn unknown_kind_is_refused() {
        let payload = "%7B%22kind%22%3A%22group%22%7D";
        let url = Url::parse(&format!("https://muse.ai{SIGNAL_PREFIX}{payload}")).unwrap();
        assert!(parse_signal(&url, "acc-1").is_none());
    }

    #[test]
    fn script_embeds_message_safely() {
        let script = send_script("halo \"chat\" \\ test");
        assert!(script.contains("halo \\\"chat\\\""));
        assert!(script.contains(SIGNAL_PREFIX));
        assert!(history_script().contains(SIGNAL_PREFIX));
    }
}
