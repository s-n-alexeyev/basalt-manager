//! Localhost reverse proxy for the embedded engine web view (monitor window),
//! mirroring the Go port's `webui_proxy.go`: injects the API key into the page
//! (`sessionStorage["basalt.key"]` on HTML + Bearer on proxied requests), strips
//! CSP/X-Frame-Options so the page can be embedded, makes requests look like
//! loopback ones (drops forwarded headers, rewrites Origin/Referer), rewrites
//! same-engine redirects, and flushes SSE streams without buffering.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use reqwest::redirect::Policy;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// Injected page script: stores the key in sessionStorage like the engine's
/// own page expects; escapes `</` so the key cannot terminate the script tag.
pub fn build_api_key_inject_script(api_key: &str) -> Vec<u8> {
    let key_json = serde_json::to_string(api_key).unwrap_or_else(|_| "\"\"".to_string());
    let safe = key_json.replace("</", "<\\/");
    let snippet = format!(
        "<script>(function(){{try{{var k={safe};if(k){{sessionStorage.setItem(\"basalt.key\",k);}}else{{sessionStorage.removeItem(\"basalt.key\");}}}}catch(_){{}}}})();</script>"
    );
    snippet.into_bytes()
}

/// Inject the script right after `<head>` / `<head ...>` (case-insensitive),
/// else prepend (Go `injectScriptIntoHTML` parity).
pub fn inject_script_into_html(body: &[u8], script: &[u8]) -> Vec<u8> {
    let lower: Vec<u8> = body.iter().map(|b| b.to_ascii_lowercase()).collect();
    let needle: &[u8] = b"<head>";
    let at = if let Some(pos) = lower.windows(needle.len()).position(|w| w == needle) {
        Some(pos + needle.len())
    } else if let Some(pos) = lower.windows(5).position(|w| w == b"<head") {
        lower[pos..]
            .iter()
            .position(|b| *b == b'>')
            .map(|end| pos + end + 1)
    } else {
        None
    };
    if let Some(at) = at {
        let mut out = Vec::with_capacity(body.len() + script.len());
        out.extend_from_slice(&body[..at]);
        out.extend_from_slice(script);
        out.extend_from_slice(&body[at..]);
        out
    } else {
        let mut out = Vec::with_capacity(body.len() + script.len());
        out.extend_from_slice(script);
        out.extend_from_slice(body);
        out
    }
}

#[derive(Debug, Clone)]
pub struct RequestHead {
    pub method: String,
    pub target: String,
    pub version: String,
    pub headers: Vec<(String, String)>,
}

impl RequestHead {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
    pub fn content_length(&self) -> Option<usize> {
        self.header("content-length")?.trim().parse().ok()
    }
    pub fn is_chunked(&self) -> bool {
        self.header("transfer-encoding")
            .map(|v| v.to_lowercase().contains("chunked"))
            .unwrap_or(false)
    }
}

/// Parse an HTTP/1.x request head; `None` for malformed requests.
pub fn parse_request_head(raw: &[u8]) -> Option<RequestHead> {
    let text = std::str::from_utf8(raw).ok()?;
    let mut lines = text.split("\r\n");
    let first = lines.next()?.trim();
    let mut parts = first.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();
    let version = parts.next().unwrap_or("HTTP/1.1").to_string();
    if method.is_empty() || !version.to_uppercase().starts_with("HTTP/") {
        return None;
    }
    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        let (k, v) = line.split_once(':')?;
        headers.push((k.trim().to_string(), v.trim().to_string()));
    }
    Some(RequestHead {
        method,
        target,
        version,
        headers,
    })
}

/// Strip headers the Go proxy strips so the engine treats the request as a
/// direct localhost call (it checks Host/Origin and ignores proxy chains).
pub fn strip_forwarding_headers(headers: &mut Vec<(String, String)>) {
    headers.retain(|(k, _)| {
        let low = k.to_lowercase();
        !(low == "forwarded"
            || low == "via"
            || low == "x-real-ip"
            || low == "x-client-ip"
            || low == "client-ip"
            || low == "true-client-ip"
            || low == "x-cluster-client-ip"
            || low == "x-host"
            || low == "proxy-connection"
            || low.starts_with("x-forwarded-"))
    });
}

/// Extract the path + query from an origin-form or absolute-form target.
pub fn target_path_query(target: &str) -> String {
    if target.starts_with('/') {
        return target.to_string();
    }
    if let Ok(url) = reqwest::Url::parse(target) {
        let mut path = url.path().to_string();
        if path.is_empty() {
            path = "/".to_string();
        }
        if let Some(q) = url.query() {
            path.push('?');
            path.push_str(q);
        }
        return path;
    }
    "/".to_string()
}

/// Rewrite a redirect Location pointing at the engine origin to the proxy
/// origin (relative path), keeping other URLs untouched.
pub fn rewrite_location(location: &str, proxy_base: &str) -> String {
    let loc = location.trim();
    if loc.starts_with('/') {
        return loc.to_string();
    }
    if let Ok(url) = reqwest::Url::parse(loc) {
        let host = url.host_str().unwrap_or("");
        if matches!(host, "127.0.0.1" | "localhost" | "[::1]" | "::1") {
            let mut path = url.path().to_string();
            if path.is_empty() {
                path = "/".to_string();
            }
            if let Some(q) = url.query() {
                path.push('?');
                path.push_str(q);
            }
            return format!("{}{}", proxy_base.trim_end_matches('/'), path);
        }
    }
    loc.to_string()
}

fn upstream_origin(target: &str) -> String {
    if let Ok(u) = reqwest::Url::parse(target) {
        let scheme = u.scheme();
        let host = u.host_str().unwrap_or("127.0.0.1");
        match u.port() {
            Some(p) => format!("{scheme}://{host}:{p}"),
            None => format!("{scheme}://{host}"),
        }
    } else {
        target.trim_end_matches('/').to_string()
    }
}

async fn read_request(stream: &mut TcpStream) -> Option<(RequestHead, Vec<u8>)> {
    let mut buf: Vec<u8> = Vec::new();
    let head_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break Some(pos);
        }
        if buf.len() > 64 * 1024 {
            return None;
        }
        let mut chunk = [0u8; 4096];
        let n = tokio::time::timeout(std::time::Duration::from_secs(15), stream.read(&mut chunk))
            .await
            .ok()?
            .ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    }?;
    let head = parse_request_head(&buf[..head_end])?;
    let mut body = buf[head_end + 4..].to_vec();
    if let Some(len) = head.content_length() {
        if len > 256 * 1024 * 1024 {
            return None;
        }
        while body.len() < len {
            let mut chunk = [0u8; 8192];
            let n = stream.read(&mut chunk).await.ok()?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..n]);
        }
        body.truncate(len);
    } else if head.is_chunked() {
        // Minimal chunked request body decoder.
        let mut decoded = Vec::new();
        let mut raw = std::mem::take(&mut body);
        loop {
            while !raw.windows(2).any(|w| w == b"\r\n") {
                let mut chunk = [0u8; 4096];
                let n = stream.read(&mut chunk).await.ok()?;
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&chunk[..n]);
                if raw.len() > 512 * 1024 * 1024 {
                    return None;
                }
            }
            let Some(pos) = raw.windows(2).position(|w| w == b"\r\n") else {
                break;
            };
            let line = String::from_utf8_lossy(&raw[..pos]).to_string();
            raw.drain(..pos + 2);
            let hex = line.split(';').next().unwrap_or("").trim();
            let size = usize::from_str_radix(hex, 16).ok()?;
            if size == 0 {
                break;
            }
            while raw.len() < size + 2 {
                let mut chunk = [0u8; 8192];
                let n = stream.read(&mut chunk).await.ok()?;
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&chunk[..n]);
            }
            if raw.len() < size + 2 {
                return None;
            }
            decoded.extend_from_slice(&raw[..size]);
            raw.drain(..size + 2);
            if decoded.len() > 256 * 1024 * 1024 {
                return None;
            }
        }
        body = decoded;
    }
    Some((head, body))
}

async fn respond_error(stream: &mut TcpStream, status: u16, message: &str) {
    let body = message.as_bytes();
    let head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        reqwest::StatusCode::from_u16(status)
            .ok()
            .and_then(|s| s.canonical_reason())
            .unwrap_or("Error"),
        body.len()
    );
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(body).await;
    let _ = stream.flush().await;
}

async fn handle_connection(
    mut stream: TcpStream,
    client: Arc<reqwest::Client>,
    upstream: String,
    api_key: String,
    proxy_base: String,
) {
    let Some((head, body)) = read_request(&mut stream).await else {
        respond_error(&mut stream, 400, "Bad request").await;
        return;
    };
    let mut headers = head.headers.clone();
    strip_forwarding_headers(&mut headers);
    // Drop hop-by-hop headers before rebuilding the outgoing request.
    headers.retain(|(k, _)| {
        let low = k.to_lowercase();
        !matches!(
            low.as_str(),
            "host"
                | "connection"
                | "keep-alive"
                | "proxy-authenticate"
                | "proxy-authorization"
                | "te"
                | "trailer"
                | "transfer-encoding"
                | "upgrade"
                | "accept-encoding"
                | "content-length"
        )
    });
    let origin = upstream_origin(&upstream);
    // Re-point Origin/Referer at the engine origin like a direct localhost
    // request (serve/security.py checks the origin).
    for (k, v) in headers.iter_mut() {
        let low = k.to_lowercase();
        if low == "origin" {
            *v = origin.clone();
        } else if low == "referer" {
            if let Ok(refu) = reqwest::Url::parse(v) {
                let path = refu.path().to_string();
                *v = format!("{}{}", origin, path);
            } else {
                v.clear(); // malformed: drop the value like Go's Header.Del
            }
        }
    }
    let has_auth = headers.iter().any(|(k, _)| {
        let l = k.to_lowercase();
        l == "authorization" || l == "x-api-key"
    });
    if !api_key.is_empty() && !has_auth {
        headers.push(("Authorization".to_string(), format!("Bearer {api_key}")));
    }
    headers.push(("Accept-Encoding".to_string(), "identity".to_string()));

    let path = target_path_query(&head.target);
    let url = format!("{}{}", upstream.trim_end_matches('/'), path);
    let method = match reqwest::Method::from_bytes(head.method.as_bytes()) {
        Ok(m) => m,
        Err(_) => {
            respond_error(&mut stream, 400, "Bad method").await;
            return;
        }
    };
    let mut req = client.request(method.clone(), &url);
    for (k, v) in &headers {
        req = req.header(k.as_str(), v.as_str());
    }
    if !body.is_empty() {
        req = req.body(body);
    }
    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            respond_error(
                &mut stream,
                502,
                &format!("Cannot reach the Basalt server: {e}"),
            )
            .await;
            return;
        }
    };
    // Redirects from same-engine absolute URLs are rewritten to proxy paths
    // (reqwest is built with Policy::none so we handle them ourselves).
    if (300..400).contains(&resp.status().as_u16()) {
        if let Some(loc) = resp.headers().get("location").and_then(|v| v.to_str().ok()) {
            let rewritten = rewrite_location(loc, &proxy_base);
            let head_out = format!(
                "HTTP/1.1 {}\r\nLocation: {}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
                resp.status().as_u16(),
                rewritten.replace('\r', "").replace('\n', "")
            );
            let _ = stream.write_all(head_out.as_bytes()).await;
            let _ = stream.flush().await;
            return;
        }
    }
    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_lowercase();
    let is_html = content_type.starts_with("text/html");
    let status = resp.status();
    let reason = status.canonical_reason().unwrap_or("OK");
    let mut up_headers: Vec<(String, String)> = Vec::new();
    for (k, v) in resp.headers().iter() {
        let low = k.as_str().to_lowercase();
        if matches!(
            low.as_str(),
            "connection"
                | "transfer-encoding"
                | "content-encoding"
                | "content-length"
                | "keep-alive"
                | "trailer"
                | "upgrade"
                | "content-security-policy"
                | "x-frame-options"
        ) {
            continue;
        }
        let val = match v.to_str() {
            Ok(s) => s.to_string(),
            Err(_) => continue, // binary headers are rare; skip safely
        };
        if low == "location" {
            let rewritten = rewrite_location(&val, &proxy_base);
            up_headers.push((k.as_str().to_string(), rewritten));
        } else {
            up_headers.push((k.as_str().to_string(), val));
        }
    }
    if is_html && head.method.eq_ignore_ascii_case("GET") {
        let bytes = match resp.bytes().await {
            Ok(b) => b.to_vec(),
            Err(e) => {
                respond_error(
                    &mut stream,
                    502,
                    &format!("Cannot read the Basalt page: {e}"),
                )
                .await;
                return;
            }
        };
        let script = build_api_key_inject_script(&api_key);
        let injected = inject_script_into_html(&bytes, &script);
        let head_out = format!(
            "HTTP/1.1 {} {}\r\n{}Content-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
            status.as_u16(),
            reason,
            up_headers
                .iter()
                .map(|(k, v)| format!("{k}: {v}\r\n"))
                .collect::<String>(),
            injected.len()
        );
        let _ = stream.write_all(head_out.as_bytes()).await;
        if !head.method.eq_ignore_ascii_case("HEAD") {
            let _ = stream.write_all(&injected).await;
        }
        let _ = stream.flush().await;
        return;
    }
    // Stream non-HTML responses (SSE, assets, API JSON) with immediate flush
    // so events arrive live. Connection: close framing means no chunking.
    let head_out = format!(
        "HTTP/1.1 {} {}\r\n{}Connection: close\r\nCache-Control: no-cache\r\n\r\n",
        status.as_u16(),
        reason,
        up_headers
            .iter()
            .map(|(k, v)| format!("{k}: {v}\r\n"))
            .collect::<String>()
    );
    let _ = stream.write_all(head_out.as_bytes()).await;
    if !head.method.eq_ignore_ascii_case("HEAD") {
        use futures::StreamExt;
        let mut body_stream = resp.bytes_stream();
        while let Some(chunk) = body_stream.next().await {
            match chunk {
                Ok(bytes) => {
                    if stream.write_all(&bytes).await.is_err() {
                        break;
                    }
                    if stream.flush().await.is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    }
    let _ = stream.shutdown().await;
}

async fn serve(
    listener: tokio::net::TcpListener,
    client: Arc<reqwest::Client>,
    upstream: String,
    api_key: String,
    port: u16,
    shutdown: Arc<AtomicBool>,
) {
    let proxy_base = format!("http://127.0.0.1:{port}");
    loop {
        if shutdown.load(Ordering::Relaxed) {
            break;
        }
        match tokio::time::timeout(std::time::Duration::from_millis(250), listener.accept()).await {
            Ok(Ok((stream, _))) => {
                let client = client.clone();
                let upstream = upstream.clone();
                let key = api_key.clone();
                let base = proxy_base.clone();
                tokio::spawn(async move {
                    let _ = tokio::time::timeout(
                        std::time::Duration::from_secs(3600),
                        handle_connection(stream, client, upstream, key, base),
                    )
                    .await;
                });
            }
            Ok(Err(_)) => tokio::time::sleep(std::time::Duration::from_millis(100)).await,
            Err(_) => {}
        }
    }
}

/// Running localhost proxy handle. Drop sets the shutdown flag; the listener
/// task notices within ~250 ms.
pub struct ProxyHandle {
    pub port: u16,
    shutdown: Arc<AtomicBool>,
}

impl ProxyHandle {
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/", self.port)
    }
    pub fn stop(&self) {
        self.shutdown.store(true, Ordering::Relaxed);
    }
}

impl Drop for ProxyHandle {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
    }
}

/// Start the proxy on an ephemeral 127.0.0.1 port. `upstream` is the engine
/// web base (e.g. `http://127.0.0.1:8080`), `api_key` may be empty. Returns
/// `None` when binding fails (caller falls back to the direct URL).
pub fn start_proxy(upstream: &str, api_key: &str) -> Option<ProxyHandle> {
    let upstream = upstream.trim().trim_end_matches('/').to_string();
    reqwest::Url::parse(&upstream).ok()?;
    let std_listener = std::net::TcpListener::bind("127.0.0.1:0").ok()?;
    let port = std_listener.local_addr().ok()?.port();
    std_listener.set_nonblocking(true).ok()?;
    let shutdown = Arc::new(AtomicBool::new(false));
    let client = reqwest::Client::builder()
        .redirect(Policy::none())
        .http1_only()
        .no_gzip()
        .connect_timeout(std::time::Duration::from_secs(10))
        .build()
        .ok()?;
    let key = api_key.to_string();
    let sd = shutdown.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build();
        let Ok(rt) = rt else { return };
        rt.block_on(async move {
            let Ok(listener) = tokio::net::TcpListener::from_std(std_listener) else {
                return;
            };
            serve(listener, Arc::new(client), upstream, key, port, sd).await;
        });
    });
    Some(ProxyHandle { port, shutdown })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inject_script_after_head_and_escapes_script_close() {
        let body = b"<html><head><title>x</title></head><body>hi</body></html>";
        let script = build_api_key_inject_script("bslt-abc</script>");
        let text = String::from_utf8(script.clone()).unwrap();
        assert!(text.contains("bslt-abc<\\/script>"));
        assert!(!text.contains("bslt-abc</script>"));
        let out = inject_script_into_html(body, &script);
        let s = String::from_utf8_lossy(&out);
        assert!(s.find("<head><script>").is_some());
        assert!(s.find("</script><title>").is_some());
        // `<head ...>` with attributes is handled too.
        let with_attr = b"<html><head lang=\"en\"><title>x</title></head></html>";
        let out_attr = inject_script_into_html(with_attr, b"<script>x</script>");
        assert!(String::from_utf8_lossy(&out_attr).contains("<head lang=\"en\"><script>x</script><title>"));
        // No <head>: prepend.
        let out2 = inject_script_into_html(b"<div>hi</div>", b"<script>x</script>");
        assert!(out2.starts_with(b"<script>x</script>"));
    }

    #[test]
    fn request_head_parse_and_target_forms() {
        let raw = b"POST /v1/x?y=1 HTTP/1.1\r\nHost: wails.localhost\r\nContent-Length: 3\r\nX-Forwarded-For: 1.2.3.4\r\nOrigin: http://wails.localhost\r\n\r\nabc";
        let head = parse_request_head(&raw[..raw.len() - 3]).unwrap();
        assert_eq!(head.method, "POST");
        assert_eq!(head.target, "/v1/x?y=1");
        assert_eq!(head.content_length(), Some(3));
        assert!(!head.is_chunked());
        assert_eq!(head.header("host"), Some("wails.localhost"));
        assert_eq!(
            target_path_query("http://127.0.0.1:8080/a/b?q=1"),
            "/a/b?q=1"
        );
        assert_eq!(target_path_query("/z"), "/z");
        assert!(parse_request_head(b"garbage\r\n\r\n").is_none());
        let mut headers = head.headers.clone();
        strip_forwarding_headers(&mut headers);
        assert!(
            !headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("x-forwarded-for"))
        );
        assert!(headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host")));
    }

    #[test]
    fn redirect_and_origin_helpers() {
        let base = "http://127.0.0.1:5555";
        assert_eq!(rewrite_location("/dashboard", base), "/dashboard");
        assert_eq!(
            rewrite_location("http://127.0.0.1:8080/dashboard?x=1", base),
            "http://127.0.0.1:5555/dashboard?x=1"
        );
        assert_eq!(
            rewrite_location("https://example.com/x", base),
            "https://example.com/x"
        );
        assert_eq!(
            upstream_origin("http://127.0.0.1:8080/"),
            "http://127.0.0.1:8080"
        );
        assert_eq!(
            upstream_origin("http://localhost:8081"),
            "http://localhost:8081"
        );
    }

    #[test]
    fn proxy_injects_key_strips_frame_csp_and_adds_bearer_end_to_end() {
        use std::io::{Read, Write};
        use std::sync::Mutex;
        // Fake upstream engine: answers HTML with CSP/X-Frame headers and
        // records the Authorization header it sees.
        let upstream_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let upstream_port = upstream_listener.local_addr().unwrap().port();
        let seen_auth = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen = seen_auth.clone();
        std::thread::spawn(move || {
            for stream in upstream_listener.incoming() {
                let Ok(mut s) = stream else { continue };
                let seen = seen.clone();
                std::thread::spawn(move || {
                    let mut buf = [0u8; 4096];
                    let n = s.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let auth = req
                        .lines()
                        .find(|l| l.to_lowercase().starts_with("authorization:"))
                        .map(|l| l.to_string())
                        .unwrap_or_default();
                    seen.lock().unwrap().push(auth);
                    let body = "<html><head><title>UI</title></head><body>ok</body></html>";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nContent-Security-Policy: frame-ancestors 'self'\r\nX-Frame-Options: DENY\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = s.write_all(resp.as_bytes());
                });
            }
        });
        let handle =
            start_proxy(&format!("http://127.0.0.1:{upstream_port}"), "secret-key").unwrap();
        // Raw HTTP GET to the proxy.
        let mut c = std::net::TcpStream::connect(("127.0.0.1", handle.port)).unwrap();
        c.write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .unwrap();
        let mut resp = String::new();
        let _ = c.read_to_string(&mut resp);
        assert!(resp.starts_with("HTTP/1.1 200"), "{resp}");
        assert!(resp.contains("sessionStorage.setItem(\"basalt.key\""));
        assert!(resp.contains("secret-key"));
        let low = resp.to_lowercase();
        assert!(!low.contains("content-security-policy"));
        assert!(!low.contains("x-frame-options"));
        let auths = seen_auth.lock().unwrap();
        assert!(
            auths
                .iter()
                .any(|a| a.to_lowercase().contains("bearer secret-key")),
            "upstream did not see injected bearer: {auths:?}"
        );
        handle.stop();
    }
}
