//! wireproxy sidecar lifecycle + public-IP probing.
//!
//! wireproxy is a userspace WireGuard client that exposes one tunnel
//! as a SOCKS5 proxy on localhost. Z Deck runs **one wireproxy per
//! WireGuard account** — that is what makes the VPN per-account
//! instead of global. The binary is pinned and SHA-256 verified at
//! fetch time (`scripts/fetch-wireproxy.mjs`), bundled as a Tauri
//! sidecar (`binaries/wireproxy`), and never committed to git.
//!
//! Runtime configs contain the private key, so they are written with
//! 0600 permissions (unix) and deleted on stop. The child's stderr is
//! deliberately never surfaced to the user or logs: engine errors can
//! echo config lines, and config lines can contain key material.
//!
//! IP probing never touches muse.ai; it asks small public echo
//! services. Probing through the tunnel SOCKS5 is how the app proves
//! the exit IP really changed before account traffic is unblocked.

use std::net::{IpAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

pub struct Tunnel {
    child: Child,
    pub socks_port: u16,
    config_path: PathBuf,
}

pub fn free_port() -> Result<u16, String> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    drop(listener);
    Ok(port)
}

/// Locate the bundled wireproxy sidecar across dev and packaged
/// layouts. `Z_DECK_WIREPROXY` may point at a local build for smoke
/// tests.
fn sidecar_path(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    use tauri::Manager;
    if let Ok(from_env) = std::env::var("Z_DECK_WIREPROXY") {
        let p = PathBuf::from(from_env);
        if p.exists() {
            return Ok(p);
        }
    }
    let exe_name = if cfg!(windows) {
        "wireproxy.exe"
    } else {
        "wireproxy"
    };
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join(exe_name));
            candidates.push(dir.join("binaries").join(exe_name));
        }
    }
    if let Ok(resource_dir) = app.path().resource_dir() {
        candidates.push(resource_dir.join(exe_name));
        candidates.push(resource_dir.join("binaries").join(exe_name));
    }
    // Dev layout: src-tauri/binaries/wireproxy-<target-triple>[.exe]
    let triple = env!("Z_DECK_TARGET_TRIPLE");
    let dev_name = if cfg!(windows) {
        format!("wireproxy-{triple}.exe")
    } else {
        format!("wireproxy-{triple}")
    };
    candidates.push(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("binaries")
            .join(dev_name),
    );
    for candidate in &candidates {
        if candidate.exists() {
            return Ok(candidate.clone());
        }
    }
    Err(
        "Mesin VPN (wireproxy) tidak ditemukan di dalam aplikasi. Install ulang Z Deck dari DMG yang utuh."
            .to_string(),
    )
}

/// Write text with owner-only permissions on unix (0600), creating
/// parent directories. Used for vault and runtime configs — anything
/// that contains a private key.
pub fn write_private(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .map_err(|e| e.to_string())?;
        file.write_all(text.as_bytes())
            .map_err(|e| e.to_string())?;
        // If the file already existed with wider permissions, the
        // mode above did not apply — tighten it explicitly.
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, text).map_err(|e| e.to_string())?;
    }
    Ok(())
}

impl Tunnel {
    /// Start wireproxy for one account with the generated config text
    /// and wait until its health endpoint reports the tunnel alive
    /// (`/readyz` 200), which requires a real pong through the
    /// WireGuard tunnel. The caller still proves the exit IP changed
    /// before unblocking account traffic.
    pub fn start(
        app: &tauri::AppHandle,
        runtime_dir: &Path,
        account_id: &str,
        config_text: &str,
        socks_port: u16,
    ) -> Result<Tunnel, String> {
        let binary = sidecar_path(app)?;
        std::fs::create_dir_all(runtime_dir).map_err(|e| e.to_string())?;
        // One runtime config per account, so parallel tunnels never
        // overwrite each other.
        let config_path = runtime_dir.join(format!("{account_id}.conf"));
        write_private(&config_path, config_text)?;
        let health_port = free_port()?;
        let mut command = Command::new(&binary);
        command
            .arg("-c")
            .arg(&config_path)
            .arg("-i")
            .arg(format!("127.0.0.1:{health_port}"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            // Go sidecars otherwise keep a generous heap resident
            // (tens of MB for a tiny tunnel, times N accounts).
            .env("GOMEMLIMIT", "32MiB")
            .env("GOGC", "50");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = command
            .spawn()
            .map_err(|e| format!("Tidak bisa menjalankan mesin VPN: {e}"))?;

        let deadline = Instant::now() + Duration::from_secs(25);
        loop {
            if let Ok(Some(status)) = child.try_wait() {
                let _ = std::fs::remove_file(&config_path);
                return Err(format!(
                    "Mesin VPN berhenti langsung ({status}). Konfigurasi .conf mungkin tidak diterima server, atau jaringan ini memblokir UDP."
                ));
            }
            if health_ready(health_port) {
                return Ok(Tunnel {
                    child,
                    socks_port,
                    config_path,
                });
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                let _ = std::fs::remove_file(&config_path);
                return Err(
                    "Tunnel VPN tidak kunjung tersambung dalam 25 detik. Cek apakah jaringan ini mengizinkan UDP, atau coba lokasi/port lain dari provider."
                        .to_string(),
                );
            }
            std::thread::sleep(Duration::from_millis(300));
        }
    }

    /// The wireproxy process itself is gone: proof the tunnel died.
    /// (The `/readyz` pong is *not* used as a death signal after
    /// connect — providers may rate-limit ICMP while TCP flows fine.)
    pub fn process_exited(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }

    pub fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.config_path);
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.stop();
    }
}

fn health_ready(port: u16) -> bool {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_millis(800))
        .timeout_read(Duration::from_millis(800))
        .build();
    match agent.get(&format!("http://127.0.0.1:{port}/readyz")).call() {
        Ok(response) => response.status() == 200,
        Err(_) => false,
    }
}

const IP_ENDPOINTS: &[&str] = &[
    "https://api.ipify.org",
    "https://api64.ipify.org",
    "https://icanhazip.com",
];

/// Public IP as seen from here (`proxy_url = None`) or through a
/// SOCKS5 proxy (`Some("socks5://127.0.0.1:<port>")`).
pub fn probe_ip(proxy_url: Option<&str>) -> Result<String, String> {
    let mut builder = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout_read(Duration::from_secs(6))
        .user_agent("ZDeck/0.1");
    if let Some(url) = proxy_url {
        let proxy = ureq::Proxy::new(url)
            .map_err(|e| format!("Alamat proxy tidak valid: {e}"))?;
        builder = builder.proxy(proxy);
    }
    let agent = builder.build();
    let mut last_error = String::new();
    for endpoint in IP_ENDPOINTS {
        match agent.get(endpoint).call() {
            Ok(response) => match response.into_string() {
                Ok(body) => {
                    let ip = body.trim().to_string();
                    if ip.parse::<IpAddr>().is_ok() {
                        return Ok(ip);
                    }
                    last_error =
                        format!("{endpoint} membalas sesuatu yang bukan alamat IP.");
                }
                Err(e) => last_error = e.to_string(),
            },
            Err(e) => last_error = e.to_string(),
        }
    }
    Err(format!("Tidak bisa mengecek IP publik ({last_error})."))
}

#[cfg(test)]
mod tests {
    #[test]
    fn ip_endpoints_are_https() {
        assert!(super::IP_ENDPOINTS.iter().all(|e| e.starts_with("https://")));
    }
}
