//! Tailnet-only HTTP/1.1 streaming reverse proxy for sharing this machine's
//! loopback `llama-server` router with admitted peers behind [`Gate`].
//!
//! `tasuke-llm.service` stays bound strictly to `127.0.0.1:8737` with its local
//! `0600` bearer key. Peers authenticate exclusively through `tailscale whois`;
//! this proxy strips any client `Authorization` header, injects the host's own
//! local bearer token, enforces a strict inference/discovery route allowlist,
//! uses `Connection: close` to prevent request smuggling, and flushes SSE
//! chunks immediately so streaming latency stays flat.

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use tasuke_models::{Config as ModelsConfig, ModelStatus, Paths, ServedModel, Server};

use crate::remote::Gate;

const MAX_HEADER_BYTES: usize = 32 * 1024;
const MAX_BODY_BYTES: u64 = 64 * 1024 * 1024;
const WAKE_COOLDOWN: Duration = Duration::from_secs(15);
const PROBE_TIMEOUT: Duration = Duration::from_millis(400);

/// Runtime settings for the reverse proxy listener.
#[derive(Clone, Debug)]
pub struct ProxyConfig {
    pub paths: Paths,
    pub upstream: SocketAddr,
    pub auto_wake_unit: bool,
    pub last_wake: Arc<Mutex<Option<Instant>>>,
}

impl ProxyConfig {
    pub fn new(paths: Paths, upstream: SocketAddr, auto_wake_unit: bool) -> ProxyConfig {
        ProxyConfig {
            paths,
            upstream,
            auto_wake_unit,
            last_wake: Arc::new(Mutex::new(None)),
        }
    }
}

/// Accept incoming tailnet connections until either daemon shutdown or a
/// dynamic config reload stops this proxy.
pub fn accept_loop(
    listeners: Vec<TcpListener>,
    gate: Arc<Gate>,
    cfg: ProxyConfig,
    shutdown: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) {
    while !shutdown.load(Ordering::SeqCst) && !stop.load(Ordering::SeqCst) {
        let mut accepted = false;
        for listener in &listeners {
            match listener.accept() {
                Ok((stream, addr)) => {
                    accepted = true;
                    let (gate, cfg) = (gate.clone(), cfg.clone());
                    let _ = thread::Builder::new().name("tasuke-model-proxy-conn".into()).spawn(move || {
                        handle_client(stream, addr, gate, cfg);
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => log::warn!("tasuke-daemon model proxy accept error: {e}"),
            }
        }
        if !accepted {
            thread::sleep(Duration::from_millis(25));
        }
    }
}

fn write_json_error(stream: &mut TcpStream, status: u16, reason: &str, message: &str, err_type: Option<&str>) {
    let body = match err_type {
        Some(t) => serde_json::json!({ "error": { "message": message, "type": t } }),
        None => serde_json::json!({ "error": { "message": message } }),
    }
    .to_string();
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body.as_bytes());
    let _ = stream.flush();
    // Graceful half-close (RFC 7230 §6.6) so rejecting a request before reading
    // its body doesn't trigger a TCP RST that hides the HTTP error response.
    let _ = stream.shutdown(std::net::Shutdown::Write);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
    let mut sink = [0u8; 512];
    let mut drained = 0usize;
    while drained < 4096 {
        match stream.read(&mut sink) {
            Ok(0) | Err(_) => break,
            Ok(n) => drained += n,
        }
    }
}

fn read_local_api_key(paths: &Paths) -> Option<String> {
    let raw = fs::read_to_string(paths.api_key_file()).ok()?;
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn is_allowed_route(method: &str, path: &str, query: Option<&str>) -> bool {
    match (method, path) {
        ("GET", "/health") | ("GET", "/models") | ("GET", "/v1/models") | ("POST", "/v1/chat/completions") => {
            query.is_none()
        }
        ("GET", "/props") => match query {
            None => true,
            Some(q) => !q.is_empty() && !q.chars().any(|c| c.is_control() || c.is_whitespace()),
        },
        _ => false,
    }
}

enum ReadHeadError {
    TooLarge,
    Malformed(&'static str),
    Io,
}

struct ParsedRequest {
    method: String,
    target: String,
    path: String,
    query: Option<String>,
    content_length: u64,
    content_type: Option<String>,
    accept: Option<String>,
}

fn read_bounded_line(reader: &mut BufReader<TcpStream>, remaining: &mut usize) -> Result<String, ReadHeadError> {
    let mut buf = Vec::new();
    loop {
        let available = reader.fill_buf().map_err(|_| ReadHeadError::Io)?;
        if available.is_empty() {
            return Err(ReadHeadError::Malformed("unexpected end of request headers"));
        }
        let newline = available.iter().position(|&b| b == b'\n');
        let take = newline.map(|i| i + 1).unwrap_or(available.len());
        if take > *remaining {
            return Err(ReadHeadError::TooLarge);
        }
        buf.extend_from_slice(&available[..take]);
        reader.consume(take);
        *remaining -= take;
        if newline.is_some() {
            break;
        }
    }
    String::from_utf8(buf).map_err(|_| ReadHeadError::Malformed("non-UTF-8 request header"))
}

fn parse_request_head(reader: &mut BufReader<TcpStream>) -> Result<ParsedRequest, (u16, &'static str, &'static str)> {
    let mut remaining = MAX_HEADER_BYTES;
    let req_line = read_bounded_line(reader, &mut remaining).map_err(|e| match e {
        ReadHeadError::TooLarge => (431, "Request Header Fields Too Large", "request headers exceed limit"),
        ReadHeadError::Malformed(msg) => (400, "Bad Request", msg),
        ReadHeadError::Io => (400, "Bad Request", "failed to read request line"),
    })?;
    let trimmed = req_line.trim_end_matches(['\r', '\n']);
    let mut parts = trimmed.split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err((400, "Bad Request", "malformed HTTP request line"));
    };
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err((505, "HTTP Version Not Supported", "only HTTP/1.0 and HTTP/1.1 are supported"));
    }
    if !target.starts_with('/')
        || target.contains("..")
        || target.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err((400, "Bad Request", "invalid request target"));
    }
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_owned(), Some(q.to_owned())),
        None => (target.to_owned(), None),
    };

    let mut content_length: Option<u64> = None;
    let mut content_type: Option<String> = None;
    let mut accept: Option<String> = None;

    loop {
        let line = read_bounded_line(reader, &mut remaining).map_err(|e| match e {
            ReadHeadError::TooLarge => (431, "Request Header Fields Too Large", "request headers exceed limit"),
            ReadHeadError::Malformed(msg) => (400, "Bad Request", msg),
            ReadHeadError::Io => (400, "Bad Request", "failed to read request headers"),
        })?;
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        let Some((raw_name, raw_val)) = line.split_once(':') else {
            return Err((400, "Bad Request", "malformed HTTP header"));
        };
        if raw_name.is_empty() || raw_name.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err((400, "Bad Request", "invalid HTTP header name"));
        }
        let name = raw_name.to_ascii_lowercase();
        let val = raw_val.trim();
        if val.chars().any(char::is_control) {
            return Err((400, "Bad Request", "invalid HTTP header value"));
        }
        match name.as_str() {
            "transfer-encoding" => {
                return Err((501, "Not Implemented", "Transfer-Encoding is not supported on shared model proxy"));
            }
            "content-length" => {
                let parsed = val
                    .parse::<u64>()
                    .map_err(|_| (400, "Bad Request", "invalid Content-Length header"))?;
                if let Some(prev) = content_length
                    && prev != parsed
                {
                    return Err((400, "Bad Request", "conflicting Content-Length headers"));
                }
                content_length = Some(parsed);
            }
            "content-type" => content_type = Some(val.to_owned()),
            "accept" => accept = Some(val.to_owned()),
            // Strip authorization, host, connection, keep-alive, proxy-*, te,
            // trailer, upgrade, accept-encoding, and any other headers.
            _ => {}
        }
    }

    let len = content_length.unwrap_or(0);
    if method == "GET" && len > 0 {
        return Err((400, "Bad Request", "GET requests must not include a body"));
    }
    if len > MAX_BODY_BYTES {
        return Err((413, "Payload Too Large", "request body exceeds 64 MiB limit"));
    }

    Ok(ParsedRequest {
        method: method.to_owned(),
        target: target.to_owned(),
        path,
        query,
        content_length: len,
        content_type,
        accept,
    })
}

fn try_auto_wake_unit(cfg: &ProxyConfig) -> bool {
    if !cfg.auto_wake_unit {
        return false;
    }
    let models_cfg = ModelsConfig::load(&cfg.paths).unwrap_or_default();
    let server = Server::new(&cfg.paths, &models_cfg);
    let Some(unit) = server.unit_state() else {
        return false;
    };
    if !unit.installed() {
        return false;
    }
    if unit.running() {
        return true;
    }
    let should_start = {
        let mut last = cfg.last_wake.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        if last.is_none_or(|prev| now.saturating_duration_since(prev) >= WAKE_COOLDOWN) {
            *last = Some(now);
            true
        } else {
            false
        }
    };
    if should_start {
        let _ = thread::Builder::new().name("tasuke-model-wake".into()).spawn(move || {
            if let Err(e) = server.start() {
                log::warn!("tasuke-daemon: failed to auto-start tasuke-llm.service: {e}");
            }
        });
    }
    true
}

fn handle_client(mut client: TcpStream, addr: SocketAddr, gate: Arc<Gate>, cfg: ProxyConfig) {
    let _ = client.set_nonblocking(false);
    // Authenticate the peer before reading a single byte from the socket.
    let peer = match gate.admit(addr) {
        Ok(p) => p,
        Err(why) => {
            log::warn!("tasuke-daemon model proxy: refused {addr}: {why}");
            write_json_error(&mut client, 403, "Forbidden", &format!("not allowed: {why}"), None);
            return;
        }
    };

    let _ = client.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = client.set_write_timeout(Some(Duration::from_secs(60)));
    let reader_stream = match client.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    };
    let mut reader = BufReader::new(reader_stream);
    let req = match parse_request_head(&mut reader) {
        Ok(r) => r,
        Err((status, reason, msg)) => {
            write_json_error(&mut client, status, reason, msg, None);
            return;
        }
    };

    if !is_allowed_route(&req.method, &req.path, req.query.as_deref()) {
        log::warn!(
            "tasuke-daemon model proxy: refused {} {} from {} on {}",
            req.method,
            req.path,
            peer.login,
            peer.machine
        );
        write_json_error(&mut client, 403, "Forbidden", "route not allowed on shared model proxy", None);
        return;
    }

    log::info!(
        "tasuke-daemon model proxy: {} {} from {} on {}",
        req.method,
        req.path,
        peer.login,
        peer.machine
    );

    let mut upstream = match TcpStream::connect_timeout(&cfg.upstream, Duration::from_secs(5)) {
        Ok(s) => s,
        Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => {
            if try_auto_wake_unit(&cfg) {
                write_json_error(
                    &mut client,
                    503,
                    "Service Unavailable",
                    "Loading model: starting tasuke-llm on host",
                    Some("unavailable_error"),
                );
            } else {
                write_json_error(&mut client, 502, "Bad Gateway", "Host model server is not running", None);
            }
            return;
        }
        Err(e) => {
            write_json_error(
                &mut client,
                502,
                "Bad Gateway",
                &format!("Host model server is unreachable: {e}"),
                None,
            );
            return;
        }
    };

    let _ = upstream.set_write_timeout(Some(Duration::from_secs(30)));
    let _ = upstream.set_read_timeout(Some(Duration::from_secs(900)));
    let _ = client.set_read_timeout(Some(Duration::from_secs(60)));

    let mut head = format!(
        "{} {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n",
        req.method, req.target, cfg.upstream
    );
    if let Some(ct) = &req.content_type {
        head.push_str(&format!("Content-Type: {ct}\r\n"));
    }
    if let Some(acc) = &req.accept {
        head.push_str(&format!("Accept: {acc}\r\n"));
    }
    if let Some(key) = read_local_api_key(&cfg.paths) {
        head.push_str(&format!("Authorization: Bearer {key}\r\n"));
    }
    if req.content_length > 0 {
        head.push_str(&format!("Content-Length: {}\r\n", req.content_length));
    }
    head.push_str("\r\n");

    if upstream.write_all(head.as_bytes()).is_err() {
        write_json_error(&mut client, 502, "Bad Gateway", "failed sending request to host model server", None);
        return;
    }

    if req.content_length > 0 {
        let mut body_reader = reader.take(req.content_length);
        let mut buf = [0u8; 8192];
        loop {
            match body_reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if upstream.write_all(&buf[..n]).is_err() {
                        write_json_error(&mut client, 502, "Bad Gateway", "host model server closed connection", None);
                        return;
                    }
                }
                Err(_) => {
                    write_json_error(&mut client, 400, "Bad Request", "failed reading request body", None);
                    return;
                }
            }
        }
    }
    if upstream.flush().is_err() {
        write_json_error(&mut client, 502, "Bad Gateway", "failed flushing request to host model server", None);
        return;
    }

    // Stream raw upstream HTTP bytes straight back, flushing after every read so
    // SSE tokens reach the peer immediately. If the peer disconnects (cancel),
    // return immediately so `upstream` drops and aborts GPU generation.
    let mut buf = [0u8; 8192];
    loop {
        match upstream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if client.write_all(&buf[..n]).is_err() || client.flush().is_err() {
                    return;
                }
            }
            Err(_) => return,
        }
    }
}

/// Fast bounded probe of the loopback `llama-server` `/models` endpoint so
/// `DaemonStatus` never stalls during GPU prefill.
pub fn probe_upstream_models(upstream: SocketAddr, api_key: Option<&str>) -> Vec<ServedModel> {
    let Ok(mut stream) = TcpStream::connect_timeout(&upstream, PROBE_TIMEOUT) else {
        return Vec::new();
    };
    let _ = stream.set_read_timeout(Some(PROBE_TIMEOUT));
    let _ = stream.set_write_timeout(Some(PROBE_TIMEOUT));
    let mut req = format!("GET /models HTTP/1.1\r\nHost: {upstream}\r\nConnection: close\r\n");
    if let Some(k) = api_key.map(str::trim).filter(|s| !s.is_empty()) {
        req.push_str(&format!("Authorization: Bearer {k}\r\n"));
    }
    req.push_str("\r\n");
    if stream.write_all(req.as_bytes()).is_err() || stream.flush().is_err() {
        return Vec::new();
    }
    let mut raw = Vec::new();
    let mut limited = stream.take(256 * 1024);
    if limited.read_to_end(&mut raw).is_err() {
        return Vec::new();
    }
    let Some(split) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Vec::new();
    };
    let head = String::from_utf8_lossy(&raw[..split]);
    let Some(status_line) = head.lines().next() else {
        return Vec::new();
    };
    if !status_line.contains(" 200") {
        return Vec::new();
    }
    let body = &raw[split + 4..];
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
        return Vec::new();
    };
    let parse_entry = |m: &serde_json::Value| -> Option<ServedModel> {
        let id = m.get("id")?.as_str()?.to_owned();
        let status = match m.pointer("/status/value").and_then(|s| s.as_str()) {
            Some("loaded") => ModelStatus::Loaded,
            Some("loading") => ModelStatus::Loading,
            Some("sleeping") => ModelStatus::Sleeping,
            Some("downloading") => ModelStatus::Downloading,
            Some("unloaded") | None => ModelStatus::Unloaded,
            Some(other) => ModelStatus::Other(other.to_owned()),
        };
        let failed = m.pointer("/status/failed").and_then(|b| b.as_bool()).unwrap_or(false);
        Some(ServedModel { id, status, failed })
    };
    if let Some(arr) = v.get("data").and_then(|d| d.as_array()) {
        arr.iter().filter_map(parse_entry).collect()
    } else if let Some(arr) = v.get("models").and_then(|d| d.as_array()) {
        arr.iter().filter_map(parse_entry).collect()
    } else {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::{Identity, tests::FakeTailnet};

    fn temp_paths(tag: &str) -> Paths {
        let dir = std::env::temp_dir().join(format!("tasuke-model-proxy-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let paths = Paths::under(&dir);
        fs::create_dir_all(paths.api_key_file().parent().unwrap()).unwrap();
        fs::write(paths.api_key_file(), "host-secret-token-42\n").unwrap();
        paths
    }

    fn spawn_mock_upstream() -> (SocketAddr, Arc<Mutex<Vec<(String, Option<String>, String)>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_bg = seen.clone();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut req_line = String::new();
                if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                    continue;
                }
                let target = req_line.split_whitespace().take(2).collect::<Vec<_>>().join(" ");
                let mut auth = None;
                let mut content_len = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some((k, v)) = line.split_once(':') {
                        match k.trim().to_ascii_lowercase().as_str() {
                            "authorization" => auth = Some(v.trim().to_owned()),
                            "content-length" => content_len = v.trim().parse().unwrap_or(0),
                            _ => {}
                        }
                    }
                }
                let mut body = vec![0u8; content_len];
                if content_len > 0 {
                    let _ = reader.read_exact(&mut body);
                }
                let body_str = String::from_utf8_lossy(&body).into_owned();
                seen_bg.lock().unwrap().push((target.clone(), auth, body_str));

                if target.starts_with("POST /v1/chat/completions") {
                    let sse = concat!(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"},\"finish_reason\":null}]}\n\n",
                        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                        "data: [DONE]\n\n",
                    );
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                        sse.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                } else if target == "GET /models" {
                    let json = r#"{"data":[{"id":"gemma-4-31b","status":{"value":"loaded","failed":false}}]}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json}",
                        json.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                } else {
                    let json = r#"{"ok":true}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json}",
                        json.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                }
                let _ = stream.flush();
            }
        });
        (addr, seen)
    }

    fn start_proxy(
        gate: Arc<Gate>,
        paths: Paths,
        upstream: SocketAddr,
    ) -> (SocketAddr, Arc<AtomicBool>, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let shutdown = Arc::new(AtomicBool::new(false));
        let cfg = ProxyConfig::new(paths, upstream, false);
        let handle = thread::spawn(move || accept_loop(vec![listener], gate, cfg, shutdown, stop_bg));
        (addr, stop, handle)
    }

    fn send_raw(addr: SocketAddr, req: &str) -> String {
        let mut s = TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s.write_all(req.as_bytes()).unwrap();
        s.flush().unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    }

    #[test]
    fn admitted_peer_streams_sse_and_injects_host_key() {
        let paths = temp_paths("sse");
        let (upstream, seen) = spawn_mock_upstream();
        let tailnet = FakeTailnet {
            own: vec!["100.64.0.1".parse().unwrap()],
            owner: "me@example.com".into(),
            peers: vec![(
                "127.0.0.1".parse().unwrap(),
                Identity { login: "me@example.com".into(), machine: "laptop".into(), tagged: false },
            )],
        };
        let gate = Arc::new(Gate::new(Arc::new(tailnet), &[]).unwrap());
        let (proxy_addr, stop, _jh) = start_proxy(gate, paths.clone(), upstream);

        let payload = r#"{"model":"gemma-4-31b","stream":true,"messages":[]}"#;
        let resp = send_raw(
            proxy_addr,
            &format!(
                "POST /v1/chat/completions HTTP/1.1\r\nHost: proxy\r\nAuthorization: Bearer client-bogus\r\nContent-Type: application/json\r\nAccept: text/event-stream\r\nContent-Length: {}\r\n\r\n{payload}",
                payload.len()
            ),
        );
        assert!(resp.starts_with("HTTP/1.1 200 OK"), "{resp}");
        assert!(resp.contains("data: [DONE]"), "{resp}");

        for route in [
            "GET /health HTTP/1.1\r\nHost: p\r\n\r\n",
            "GET /models HTTP/1.1\r\nHost: p\r\n\r\n",
            "GET /v1/models HTTP/1.1\r\nHost: p\r\n\r\n",
            "GET /props?model=gemma-4-31b HTTP/1.1\r\nHost: p\r\n\r\n",
        ] {
            let r = send_raw(proxy_addr, route);
            assert!(r.starts_with("HTTP/1.1 200 OK"), "{route} => {r}");
        }

        let captured = seen.lock().unwrap();
        assert_eq!(captured.len(), 5);
        assert_eq!(captured[0].1.as_deref(), Some("Bearer host-secret-token-42"));
        assert_eq!(captured[0].2, payload);
        for (_, auth, _) in captured.iter() {
            assert_eq!(auth.as_deref(), Some("Bearer host-secret-token-42"));
        }
        drop(captured);

        let probed = probe_upstream_models(upstream, Some("host-secret-token-42"));
        assert_eq!(probed.len(), 1);
        assert_eq!(probed[0].id, "gemma-4-31b");
        assert_eq!(probed[0].status, ModelStatus::Loaded);

        stop.store(true, Ordering::SeqCst);
        let _ = fs::remove_dir_all(paths.config_dir.parent().unwrap());
    }

    #[test]
    fn refuses_unauthorized_peers_and_non_allowlisted_routes() {
        let paths = temp_paths("deny");
        let (upstream, seen) = spawn_mock_upstream();
        let bad_tailnet = FakeTailnet {
            own: vec!["100.64.0.1".parse().unwrap()],
            owner: "me@example.com".into(),
            peers: vec![(
                "127.0.0.1".parse().unwrap(),
                Identity { login: "intruder@example.com".into(), machine: "other".into(), tagged: false },
            )],
        };
        let bad_gate = Arc::new(Gate::new(Arc::new(bad_tailnet), &[]).unwrap());
        let (bad_addr, bad_stop, _) = start_proxy(bad_gate, paths.clone(), upstream);
        let r = send_raw(bad_addr, "GET /health HTTP/1.1\r\nHost: p\r\n\r\n");
        assert!(r.starts_with("HTTP/1.1 403 Forbidden"), "{r}");
        assert!(seen.lock().unwrap().is_empty());
        bad_stop.store(true, Ordering::SeqCst);

        let ok_tailnet = FakeTailnet {
            own: vec!["100.64.0.1".parse().unwrap()],
            owner: "me@example.com".into(),
            peers: vec![(
                "127.0.0.1".parse().unwrap(),
                Identity { login: "me@example.com".into(), machine: "laptop".into(), tagged: false },
            )],
        };
        let ok_gate = Arc::new(Gate::new(Arc::new(ok_tailnet), &[]).unwrap());
        let (ok_addr, ok_stop, _) = start_proxy(ok_gate, paths.clone(), upstream);
        for req in [
            "POST /models/unload HTTP/1.1\r\nHost: p\r\nContent-Length: 0\r\n\r\n",
            "GET /metrics HTTP/1.1\r\nHost: p\r\n\r\n",
            "POST /v1/completions HTTP/1.1\r\nHost: p\r\nContent-Length: 0\r\n\r\n",
            "GET /v1/../metrics HTTP/1.1\r\nHost: p\r\n\r\n",
        ] {
            let r = send_raw(ok_addr, req);
            assert!(
                r.starts_with("HTTP/1.1 403 Forbidden") || r.starts_with("HTTP/1.1 400 Bad Request"),
                "{req} => {r}"
            );
        }
        let te = send_raw(ok_addr, "POST /v1/chat/completions HTTP/1.1\r\nHost: p\r\nTransfer-Encoding: chunked\r\n\r\n");
        assert!(te.starts_with("HTTP/1.1 501"), "{te}");
        assert!(seen.lock().unwrap().is_empty());
        ok_stop.store(true, Ordering::SeqCst);

        // Upstream down returns 502 cleanly.
        let dead_addr = {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap()
        };
        let dead_gate = Arc::new(
            Gate::new(
                Arc::new(FakeTailnet {
                    own: vec!["100.64.0.1".parse().unwrap()],
                    owner: "me@example.com".into(),
                    peers: vec![(
                        "127.0.0.1".parse().unwrap(),
                        Identity { login: "me@example.com".into(), machine: "laptop".into(), tagged: false },
                    )],
                }),
                &[],
            )
            .unwrap(),
        );
        let (down_proxy, down_stop, _) = start_proxy(dead_gate, paths.clone(), dead_addr);
        let down = send_raw(down_proxy, "GET /health HTTP/1.1\r\nHost: p\r\n\r\n");
        assert!(down.starts_with("HTTP/1.1 502 Bad Gateway"), "{down}");
        down_stop.store(true, Ordering::SeqCst);

        let _ = fs::remove_dir_all(paths.config_dir.parent().unwrap());
    }
}
