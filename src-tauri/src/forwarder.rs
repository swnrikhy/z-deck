//! Per-account local SOCKS5 forwarder with a switchable upstream.
//!
//! Every account owns exactly one forwarder, started once when the
//! account runtime is created. The account webview (and its auth
//! popups) are created once with `proxy_url = socks5://127.0.0.1:<port>`
//! pointing at that forwarder, and the proxy URL never changes for the
//! life of the webview. Route changes only flip the upstream:
//!
//! - `Blocked` — reject every connection (fail-closed while a
//!   WireGuard tunnel is connecting, has failed, or the account is
//!   asleep). Traffic can never silently fall back to the real IP.
//! - `Direct` — dial the target directly (DNS resolved locally),
//!   exactly like having no proxy at all.
//! - `Socks5` — chain to the account's wireproxy tunnel on localhost.
//!   Domain names are forwarded as domains, so DNS is resolved inside
//!   the tunnel, never locally.
//!
//! Because each account has its own forwarder + wireproxy pair, one
//! account can exit in the Netherlands while another goes direct and a
//! third exits in the US — they never disturb each other.
//!
//! Switching the upstream aborts every live connection, so a connection
//! opened on the old route can never linger into the new one. SOCKS5
//! CONNECT is served, and HTTP CONNECT too (some WebKit proxy paths
//! speak CONNECT to the proxy endpoint; a refused handshake there
//! paints as a white, empty page). UDP ASSOCIATE is refused so
//! QUIC/UDP can never bypass the route through this proxy.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Upstream {
    /// Reject everything (fail-closed).
    Blocked,
    /// Dial targets directly.
    Direct,
    /// Chain to the account's wireproxy SOCKS5 on localhost.
    Socks5 { port: u16 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    Ip(IpAddr),
    Domain(String),
}

struct Inner {
    /// Current upstream plus a generation counter. A connection that
    /// was dialing while the route flipped checks the generation
    /// before carrying any traffic.
    mode: Mutex<(Upstream, u64)>,
    /// Live sockets per connection so a mode switch can abort them all.
    connections: Mutex<HashMap<u64, Vec<TcpStream>>>,
    next_id: AtomicU64,
}

pub struct Forwarder {
    port: u16,
    inner: Arc<Inner>,
}

impl Forwarder {
    /// Bind on an ephemeral localhost port and start accepting.
    /// Starts in `Blocked` mode: nothing flows until the account's
    /// route is established (Direct, or a proven WireGuard tunnel).
    pub fn start() -> Result<Arc<Forwarder>, String> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| format!("Tidak bisa memulai forwarder lokal: {e}"))?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let inner = Arc::new(Inner {
            mode: Mutex::new((Upstream::Blocked, 0)),
            connections: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
        });
        let accept_inner = inner.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                match stream {
                    Ok(client) => {
                        let inner = accept_inner.clone();
                        std::thread::spawn(move || handle_connection(client, inner));
                    }
                    Err(_) => {
                        // Transient accept error; keep listening.
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
            }
        });
        Ok(Arc::new(Forwarder { port, inner }))
    }

    pub fn proxy_url(&self) -> String {
        format!("socks5://127.0.0.1:{}", self.port)
    }

    /// Switch the upstream and abort every live connection so nothing
    /// opened on the old route survives into the new one.
    pub fn set_mode(&self, mode: Upstream) {
        {
            let mut guard = self.inner.mode.lock().unwrap();
            guard.0 = mode;
            guard.1 += 1;
        }
        let drained: Vec<Vec<TcpStream>> = {
            let mut conns = self.inner.connections.lock().unwrap();
            conns.drain().map(|(_, sockets)| sockets).collect()
        };
        for sockets in drained {
            for socket in sockets {
                let _ = socket.shutdown(Shutdown::Both);
            }
        }
    }
}

fn register(inner: &Inner, id: u64, stream: &TcpStream) {
    if let Ok(clone) = stream.try_clone() {
        inner
            .connections
            .lock()
            .unwrap()
            .entry(id)
            .or_default()
            .push(clone);
    }
}

fn unregister(inner: &Inner, id: u64) {
    inner.connections.lock().unwrap().remove(&id);
}

fn handle_connection(mut client: TcpStream, inner: Arc<Inner>) {
    let id = inner.next_id.fetch_add(1, Ordering::SeqCst);
    register(&inner, id, &client);
    let _ = serve(&mut client, &inner, id);
    let _ = client.shutdown(Shutdown::Both);
    unregister(&inner, id);
}

fn serve(client: &mut TcpStream, inner: &Inner, id: u64) -> io::Result<()> {
    client.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    client.set_write_timeout(Some(HANDSHAKE_TIMEOUT))?;
    let _ = client.set_nodelay(true);

    // --- SOCKS5 greeting (no-auth only; we bind localhost) ---
    let mut header = [0u8; 2];
    client.read_exact(&mut header)?;
    if header[0] != 0x05 {
        // Not SOCKS5: an HTTP proxy request (CONNECT for https).
        return serve_http_connect(client, inner, id, &header);
    }
    let mut methods = vec![0u8; header[1] as usize];
    client.read_exact(&mut methods)?;
    if !methods.contains(&0x00) {
        client.write_all(&[0x05, 0xFF])?;
        return Ok(());
    }
    client.write_all(&[0x05, 0x00])?;

    // --- Request ---
    let mut request = [0u8; 4];
    client.read_exact(&mut request)?;
    if request[0] != 0x05 {
        return Ok(());
    }
    let command = request[1];
    let atyp = request[3];
    let target = match atyp {
        0x01 => {
            let mut octets = [0u8; 4];
            client.read_exact(&mut octets)?;
            Target::Ip(IpAddr::V4(Ipv4Addr::from(octets)))
        }
        0x03 => {
            let mut len = [0u8; 1];
            client.read_exact(&mut len)?;
            let mut name = vec![0u8; len[0] as usize];
            client.read_exact(&mut name)?;
            let domain = String::from_utf8_lossy(&name).to_string();
            if domain.is_empty() || domain.len() > 253 {
                reply(client, 0x08)?;
                return Ok(());
            }
            Target::Domain(domain)
        }
        0x04 => {
            let mut octets = [0u8; 16];
            client.read_exact(&mut octets)?;
            Target::Ip(IpAddr::V6(Ipv6Addr::from(octets)))
        }
        _ => {
            reply(client, 0x08)?; // address type not supported
            return Ok(());
        }
    };
    let mut port_bytes = [0u8; 2];
    client.read_exact(&mut port_bytes)?;
    let port = u16::from_be_bytes(port_bytes);

    if command != 0x01 {
        // Only CONNECT. UDP ASSOCIATE / BIND are refused, so QUIC/UDP
        // can never bypass the route through this proxy.
        reply(client, 0x07)?; // command not supported
        return Ok(());
    }

    let (mode, generation) = inner.mode.lock().unwrap().clone();
    let upstream = match &mode {
        Upstream::Blocked => {
            reply(client, 0x02)?; // connection not allowed by ruleset
            return Ok(());
        }
        Upstream::Direct => dial_direct(&target, port),
        Upstream::Socks5 { port: upstream_port } => {
            dial_socks5(*upstream_port, &target, port)
        }
    };

    let mut upstream = match upstream {
        Ok(stream) => stream,
        Err(_) => {
            let _ = reply(client, 0x05); // connection refused
            return Ok(());
        }
    };

    // The route changed while we were dialing: do not let this
    // connection (opened under the old mode) carry any traffic.
    if inner.mode.lock().unwrap().1 != generation {
        let _ = upstream.shutdown(Shutdown::Both);
        let _ = reply(client, 0x02);
        return Ok(());
    }

    register(inner, id, &upstream);
    reply_bound(client, upstream.local_addr().ok())?;

    client.set_read_timeout(None)?;
    client.set_write_timeout(None)?;
    upstream.set_read_timeout(None)?;
    upstream.set_write_timeout(None)?;
    let _ = upstream.set_nodelay(true);

    relay(client, &mut upstream);
    let _ = upstream.shutdown(Shutdown::Both);
    Ok(())
}

fn reply(client: &mut TcpStream, code: u8) -> io::Result<()> {
    // VER, REP, RSV, ATYP=IPv4, BND.ADDR 0.0.0.0, BND.PORT 0
    client.write_all(&[0x05, code, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
}

/// Success reply carrying the real bound address; some SOCKS
/// clients (WebKit's Network framework among them) are stricter
/// about an all-zero BND.ADDR/BND.PORT than browsers are.
fn reply_bound(client: &mut TcpStream, bound: Option<SocketAddr>) -> io::Result<()> {
    match bound {
        Some(SocketAddr::V4(addr)) => {
            let mut out = vec![0x05, 0x00, 0x00, 0x01];
            out.extend_from_slice(&addr.ip().octets());
            out.extend_from_slice(&addr.port().to_be_bytes());
            client.write_all(&out)
        }
        Some(SocketAddr::V6(addr)) => {
            let mut out = vec![0x05, 0x00, 0x00, 0x04];
            out.extend_from_slice(&addr.ip().octets());
            out.extend_from_slice(&addr.port().to_be_bytes());
            client.write_all(&out)
        }
        None => reply(client, 0x00),
    }
}

/// HTTP CONNECT proxying on the same endpoint, same upstream rules
/// (Blocked rejects, Direct dials, Socks5 chains into the tunnel).
/// Only CONNECT is served; plain absolute-form http requests are
/// refused rather than rewritten.
fn serve_http_connect(
    client: &mut TcpStream,
    inner: &Inner,
    id: u64,
    prefix: &[u8; 2],
) -> io::Result<()> {
    // Read the request head (bounded), starting with the two bytes
    // already consumed by the SOCKS sniff.
    let mut head = prefix.to_vec();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") && head.len() < 16384 {
        if client.read(&mut byte)? == 0 {
            return Ok(());
        }
        head.push(byte[0]);
    }
    let text = String::from_utf8_lossy(&head);
    let Some(request_line) = text.lines().next() else {
        return Ok(());
    };
    let mut parts = request_line.split_whitespace();
    if parts.next() != Some("CONNECT") {
        let _ = client.write_all(
            b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\n\r\n",
        );
        return Ok(());
    }
    let Some(authority) = parts.next() else {
        return Ok(());
    };
    let Some((host, port)) = parse_authority(authority) else {
        let _ = client.write_all(
            b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n",
        );
        return Ok(());
    };
    let target = match host.parse::<IpAddr>() {
        Ok(ip) => Target::Ip(ip),
        Err(_) => Target::Domain(host),
    };

    let (mode, generation) = inner.mode.lock().unwrap().clone();
    let upstream = match &mode {
        Upstream::Blocked => {
            let _ = client.write_all(
                b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n",
            );
            return Ok(());
        }
        Upstream::Direct => dial_direct(&target, port),
        Upstream::Socks5 { port: upstream_port } => {
            dial_socks5(*upstream_port, &target, port)
        }
    };
    let mut upstream = match upstream {
        Ok(stream) => stream,
        Err(_) => {
            let _ = client.write_all(
                b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n",
            );
            return Ok(());
        }
    };
    if inner.mode.lock().unwrap().1 != generation {
        let _ = upstream.shutdown(Shutdown::Both);
        let _ = client.write_all(
            b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n",
        );
        return Ok(());
    }
    register(inner, id, &upstream);
    client.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")?;
    client.set_read_timeout(None)?;
    client.set_write_timeout(None)?;
    upstream.set_read_timeout(None)?;
    upstream.set_write_timeout(None)?;
    let _ = upstream.set_nodelay(true);
    relay(client, &mut upstream);
    let _ = upstream.shutdown(Shutdown::Both);
    Ok(())
}

/// `host:port` or `[ipv6]:port` from a CONNECT request line.
fn parse_authority(authority: &str) -> Option<(String, u16)> {
    if let Some(rest) = authority.strip_prefix('[') {
        let (host, port) = rest.split_once("]:")?;
        return Some((host.to_string(), port.parse().ok()?));
    }
    let (host, port) = authority.rsplit_once(':')?;
    if host.is_empty() {
        return None;
    }
    Some((host.to_string(), port.parse().ok()?))
}

fn relay(client: &mut TcpStream, upstream: &mut TcpStream) {
    let mut client_read = match client.try_clone() {
        Ok(stream) => stream,
        Err(_) => return,
    };
    let mut upstream_write = match upstream.try_clone() {
        Ok(stream) => stream,
        Err(_) => return,
    };
    let pump = std::thread::spawn(move || {
        let _ = io::copy(&mut client_read, &mut upstream_write);
        let _ = upstream_write.shutdown(Shutdown::Write);
    });
    let _ = io::copy(upstream, client);
    let _ = client.shutdown(Shutdown::Write);
    let _ = pump.join();
}

fn dial_direct(target: &Target, port: u16) -> io::Result<TcpStream> {
    match target {
        Target::Ip(ip) => TcpStream::connect_timeout(&SocketAddr::new(*ip, port), CONNECT_TIMEOUT),
        // Direct mode resolves locally, exactly like no proxy at all.
        // IPv4 first with a short timeout: on networks where IPv6 is
        // advertised but dead, trying it first with a long timeout
        // paints the account page white for ages.
        Target::Domain(domain) => {
            let mut addrs: Vec<SocketAddr> =
                (domain.as_str(), port).to_socket_addrs()?.collect();
            addrs.sort_by_key(|addr| addr.is_ipv6());
            let mut last_error: Option<io::Error> = None;
            for addr in addrs {
                match TcpStream::connect_timeout(&addr, Duration::from_secs(6)) {
                    Ok(stream) => return Ok(stream),
                    Err(e) => last_error = Some(e),
                }
            }
            Err(last_error
                .unwrap_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no address")))
        }
    }
}

/// Chain to wireproxy's SOCKS5 on 127.0.0.1 (no auth — it binds
/// localhost only and we generated its config). The target form is
/// preserved: domains stay domains so DNS resolution happens inside
/// the tunnel.
fn dial_socks5(upstream_port: u16, target: &Target, target_port: u16) -> io::Result<TcpStream> {
    let mut stream = TcpStream::connect_timeout(
        &SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), upstream_port),
        CONNECT_TIMEOUT,
    )?;
    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT))?;

    stream.write_all(&[0x05, 0x01, 0x00])?;
    let mut choice = [0u8; 2];
    stream.read_exact(&mut choice)?;
    if choice != [0x05, 0x00] {
        return Err(invalid("upstream SOCKS5 greeting"));
    }

    let mut request = vec![0x05, 0x01, 0x00];
    match target {
        Target::Ip(IpAddr::V4(ip)) => {
            request.push(0x01);
            request.extend_from_slice(&ip.octets());
        }
        Target::Ip(IpAddr::V6(ip)) => {
            request.push(0x04);
            request.extend_from_slice(&ip.octets());
        }
        Target::Domain(domain) => {
            request.push(0x03);
            request.push(domain.len() as u8);
            request.extend_from_slice(domain.as_bytes());
        }
    }
    request.extend_from_slice(&target_port.to_be_bytes());
    stream.write_all(&request)?;

    let mut head = [0u8; 4];
    stream.read_exact(&mut head)?;
    if head[0] != 0x05 || head[1] != 0x00 {
        return Err(invalid("upstream SOCKS5 connect refused"));
    }
    // Consume the bound address.
    match head[3] {
        0x01 => {
            let mut rest = [0u8; 6];
            stream.read_exact(&mut rest)?;
        }
        0x03 => {
            let mut len = [0u8; 1];
            stream.read_exact(&mut len)?;
            let mut rest = vec![0u8; len[0] as usize + 2];
            stream.read_exact(&mut rest)?;
        }
        0x04 => {
            let mut rest = [0u8; 18];
            stream.read_exact(&mut rest)?;
        }
        _ => return Err(invalid("upstream SOCKS5 reply address")),
    }
    Ok(stream)
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    /// Spawn a TCP echo server; returns its port.
    fn echo_server() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                std::thread::spawn(move || {
                    let mut buf = [0u8; 4096];
                    loop {
                        match stream.read(&mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                if stream.write_all(&buf[..n]).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                });
            }
        });
        port
    }

    /// Minimal SOCKS5 client CONNECT through the forwarder.
    /// Returns (stream, reply code).
    fn socks_connect(forwarder: &Forwarder, target: &Target, target_port: u16) -> (TcpStream, u8) {
        let port: u16 = forwarder
            .proxy_url()
            .rsplit(':')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream.write_all(&[0x05, 0x01, 0x00]).unwrap();
        let mut greeting = [0u8; 2];
        stream.read_exact(&mut greeting).unwrap();
        assert_eq!(greeting, [0x05, 0x00]);

        let mut request = vec![0x05, 0x01, 0x00];
        match target {
            Target::Ip(IpAddr::V4(ip)) => {
                request.push(0x01);
                request.extend_from_slice(&ip.octets());
            }
            Target::Ip(IpAddr::V6(ip)) => {
                request.push(0x04);
                request.extend_from_slice(&ip.octets());
            }
            Target::Domain(domain) => {
                request.push(0x03);
                request.push(domain.len() as u8);
                request.extend_from_slice(domain.as_bytes());
            }
        }
        request.extend_from_slice(&target_port.to_be_bytes());
        stream.write_all(&request).unwrap();
        let mut reply = [0u8; 10];
        stream.read_exact(&mut reply).unwrap();
        (stream, reply[1])
    }

    fn echo_roundtrip(stream: &mut TcpStream, payload: &[u8]) {
        stream.write_all(payload).unwrap();
        let mut buf = vec![0u8; payload.len()];
        stream.read_exact(&mut buf).unwrap();
        assert_eq!(buf, payload);
    }

    #[test]
    fn blocked_mode_rejects_everything() {
        let forwarder = Forwarder::start().unwrap();
        // Starts blocked; also explicit Blocked after being Direct.
        let target = Target::Ip(IpAddr::V4(Ipv4Addr::LOCALHOST));
        let (_stream, code) = socks_connect(&forwarder, &target, 443);
        assert_eq!(code, 0x02, "blocked mode must refuse with ruleset code");

        forwarder.set_mode(Upstream::Direct);
        forwarder.set_mode(Upstream::Blocked);
        let (_stream, code) = socks_connect(&forwarder, &target, 443);
        assert_eq!(code, 0x02);
    }

    #[test]
    fn direct_mode_forwards_tcp() {
        let echo = echo_server();
        let forwarder = Forwarder::start().unwrap();
        forwarder.set_mode(Upstream::Direct);
        let target = Target::Ip(IpAddr::V4(Ipv4Addr::LOCALHOST));
        let (mut stream, code) = socks_connect(&forwarder, &target, echo);
        assert_eq!(code, 0x00);
        echo_roundtrip(&mut stream, b"hello direct");
    }

    #[test]
    fn socks5_upstream_receives_domain_unresolved() {
        // Mock wireproxy SOCKS5: captures the CONNECT request, then
        // splices to a local echo server.
        let echo = echo_server();
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let upstream_port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut greeting = [0u8; 3];
            stream.read_exact(&mut greeting).unwrap();
            stream.write_all(&[0x05, 0x00]).unwrap();
            let mut head = [0u8; 4];
            stream.read_exact(&mut head).unwrap();
            let mut captured = head.to_vec();
            assert_eq!(head[3], 0x03, "domain must stay a domain");
            let mut len = [0u8; 1];
            stream.read_exact(&mut len).unwrap();
            captured.push(len[0]);
            let mut rest = vec![0u8; len[0] as usize + 2];
            stream.read_exact(&mut rest).unwrap();
            captured.extend_from_slice(&rest);
            tx.send(captured).unwrap();
            stream
                .write_all(&[0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                .unwrap();
            let mut echo_stream = TcpStream::connect(("127.0.0.1", echo)).unwrap();
            let mut upstream_read = stream.try_clone().unwrap();
            let mut echo_write = echo_stream.try_clone().unwrap();
            std::thread::spawn(move || {
                let _ = io::copy(&mut upstream_read, &mut echo_write);
            });
            let _ = io::copy(&mut echo_stream, &mut stream);
        });

        let forwarder = Forwarder::start().unwrap();
        forwarder.set_mode(Upstream::Socks5 { port: upstream_port });
        // A domain that does not resolve locally: if the forwarder
        // tried local DNS this would fail; forwarded as a domain it
        // succeeds (DNS happens inside the tunnel).
        let target = Target::Domain("muse.ai.invalid".to_string());
        let (mut stream, code) = socks_connect(&forwarder, &target, 443);
        assert_eq!(code, 0x00);
        echo_roundtrip(&mut stream, b"through tunnel");

        let captured = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let domain_len = captured[4] as usize;
        let domain = String::from_utf8_lossy(&captured[5..5 + domain_len]).to_string();
        assert_eq!(domain, "muse.ai.invalid");
        let port = u16::from_be_bytes([captured[5 + domain_len], captured[6 + domain_len]]);
        assert_eq!(port, 443);
    }

    #[test]
    fn mode_switch_aborts_live_connections() {
        let echo = echo_server();
        let forwarder = Forwarder::start().unwrap();
        forwarder.set_mode(Upstream::Direct);
        let target = Target::Ip(IpAddr::V4(Ipv4Addr::LOCALHOST));
        let (mut stream, code) = socks_connect(&forwarder, &target, echo);
        assert_eq!(code, 0x00);
        echo_roundtrip(&mut stream, b"before switch");

        // Switching route must cut the existing connection: no traffic
        // from the old route may linger into the new one.
        forwarder.set_mode(Upstream::Blocked);
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut buf = [0u8; 16];
        match stream.read(&mut buf) {
            Ok(0) => {} // clean EOF: aborted
            Ok(n) => panic!("connection survived mode switch, read {n} bytes"),
            Err(_) => {} // reset: also aborted
        }

        let (_stream, code) = socks_connect(&forwarder, &target, echo);
        assert_eq!(code, 0x02);
    }

    #[test]
    fn udp_associate_is_refused() {
        let forwarder = Forwarder::start().unwrap();
        forwarder.set_mode(Upstream::Direct);
        let port: u16 = forwarder
            .proxy_url()
            .rsplit(':')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream.write_all(&[0x05, 0x01, 0x00]).unwrap();
        let mut greeting = [0u8; 2];
        stream.read_exact(&mut greeting).unwrap();
        // UDP ASSOCIATE (0x03) to 0.0.0.0:0
        stream
            .write_all(&[0x05, 0x03, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
            .unwrap();
        let mut reply = [0u8; 10];
        stream.read_exact(&mut reply).unwrap();
        assert_eq!(reply[1], 0x07, "UDP must not bypass the route");
    }

    #[test]
    fn http_connect_forwards_tcp_and_blocked_refuses() {
        let echo = echo_server();
        let forwarder = Forwarder::start().unwrap();
        let port: u16 = forwarder
            .proxy_url()
            .rsplit(':')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        // Blocked first: CONNECT must be refused, never direct.
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream
            .write_all(
                format!("CONNECT 127.0.0.1:{echo} HTTP/1.1\r\nHost: x\r\n\r\n")
                    .as_bytes(),
            )
            .unwrap();
        let mut buf = [0u8; 64];
        let n = stream.read(&mut buf).unwrap();
        assert!(
            String::from_utf8_lossy(&buf[..n]).contains("403"),
            "blocked CONNECT must refuse"
        );
        drop(stream);

        forwarder.set_mode(Upstream::Direct);
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream
            .write_all(
                format!("CONNECT 127.0.0.1:{echo} HTTP/1.1\r\nHost: x\r\n\r\n")
                    .as_bytes(),
            )
            .unwrap();
        // Read the 200 head, then echo through the tunnel.
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
        assert!(String::from_utf8_lossy(&head).contains("200"));
        echo_roundtrip(&mut stream, b"hello connect");
    }

    #[test]
    fn two_forwarders_are_independent() {
        // The per-account guarantee in miniature: blocking one
        // account's forwarder must not disturb another's.
        let echo = echo_server();
        let a = Forwarder::start().unwrap();
        let b = Forwarder::start().unwrap();
        a.set_mode(Upstream::Direct);
        b.set_mode(Upstream::Direct);
        let target = Target::Ip(IpAddr::V4(Ipv4Addr::LOCALHOST));

        a.set_mode(Upstream::Blocked);
        let (_s, code_a) = socks_connect(&a, &target, echo);
        assert_eq!(code_a, 0x02);
        let (mut stream_b, code_b) = socks_connect(&b, &target, echo);
        assert_eq!(code_b, 0x00);
        echo_roundtrip(&mut stream_b, b"b still flows");
    }
}
