//! In-process web seed: a minimal HTTP/1.1 server that serves the shared
//! files (with `Range` support) so BitTorrent clients can download them
//! directly over HTTP. Mirrors `_WebSeedHandler`.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// A running web seed server.
pub struct WebSeed {
    pub port: u16,
    running: Arc<AtomicBool>,
    handle: Option<tokio::task::JoinHandle<()>>,
}

impl WebSeed {
    /// Stop the server (aborts the accept loop and in-flight connections).
    pub fn stop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            h.abort();
        }
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }
}

/// A shared file entry: (relative path used in the torrent, file on disk).
pub type WebSeedEntry = (String, PathBuf);

/// Start a web seed server on `port` (0 = pick a free port) serving `entries`.
/// Returns the bound [`WebSeed`] (with the actual port).
pub async fn spawn_webseed(
    entries: Vec<WebSeedEntry>,
    port: u16,
) -> Result<WebSeed, String> {
    // The configured port is a suggestion: a second concurrent seeder cannot
    // reuse it (EADDRINUSE). Fall back to an OS-assigned free port; the actual
    // port is recorded in the registry and used for the magnet `ws` hints.
    let listener = match TcpListener::bind(SocketAddr::from(([0, 0, 0, 0], port))).await {
        Ok(l) => l,
        Err(e) if port != 0 => TcpListener::bind(SocketAddr::from(([0, 0, 0, 0], 0)))
            .await
            .map_err(|e2| format!("webseed bind failed: {e} (fallback: {e2})"))?,
        Err(e) => return Err(format!("webseed bind failed: {e}")),
    };
    let actual_port = listener
        .local_addr()
        .map(|a| a.port())
        .unwrap_or(port);
    let entries = Arc::new(entries);
    let running = Arc::new(AtomicBool::new(true));
    let handle = {
        let listener = listener;
        let entries = entries.clone();
        let running = running.clone();
        tokio::spawn(async move {
            while running.load(Ordering::Relaxed) {
                match listener.accept().await {
                    Ok((stream, _peer)) => {
                        let entries = entries.clone();
                        tokio::spawn(async move {
                            let _ = handle_connection(stream, &entries).await;
                        });
                    }
                    Err(_) => break,
                }
            }
        })
    };
    Ok(WebSeed {
        port: actual_port,
        running,
        handle: Some(handle),
    })
}

/// Parse an HTTP request head and serve one response, then close.
async fn handle_connection(mut stream: TcpStream, entries: &[WebSeedEntry]) -> Result<(), String> {
    // Read request headers until \r\n\r\n (bounded).
    let mut buf: Vec<u8> = Vec::with_capacity(1024);
    let mut byte = [0u8; 1];
    loop {
        if buf.len() > 16384 {
            return Ok(()); // header too large; give up
        }
        match stream.read(&mut byte).await {
            Ok(0) => return Ok(()),
            Ok(_) => buf.push(byte[0]),
            Err(_) => return Ok(()),
        }
        if buf.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let head = String::from_utf8_lossy(&buf).into_owned();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let raw_path = parts.next().unwrap_or("").to_string();
    let mut range_header: Option<String> = None;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("range") {
                range_header = Some(value.trim().to_string());
            }
        }
    }

    let write_body = method.eq_ignore_ascii_case("GET");
    if !(method.eq_ignore_ascii_case("GET") || method.eq_ignore_ascii_case("HEAD")) {
        send_simple(&mut stream, 405, "Method Not Allowed", None, false).await;
        return Ok(());
    }

    // Match the path against entries.
    let path = url_decode(raw_path.split('?').next().unwrap_or("")).trim_start_matches('/').to_string();
    let hit = entries.iter().find(|(rel, _)| {
        let rel_norm = rel.trim_start_matches('/');
        let base = Path::new(rel).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        path == rel_norm || path == base
    });
    let Some((_, fpath)) = hit else {
        send_simple(&mut stream, 404, "Not Found", None, write_body).await;
        return Ok(());
    };
    let size = match std::fs::metadata(fpath) {
        Ok(m) => m.len() as i64,
        Err(_) => {
            send_simple(&mut stream, 404, "Not Found", None, write_body).await;
            return Ok(());
        }
    };

    // Parse Range.
    let mut start: i64 = 0;
    let mut end: i64 = size - 1;
    let mut code = 200u16;
    let mut content_range: Option<String> = None;
    if let Some(rng) = range_header {
        if let Some(spec) = rng.strip_prefix("bytes=") {
            let (first, last) = spec.split_once('-').unwrap_or((spec, ""));
            let parsed = if !first.is_empty() {
                let s: i64 = first.trim().parse().unwrap_or(-1);
                let e: i64 = if last.is_empty() { size - 1 } else { last.trim().parse().unwrap_or(-1) };
                (s, e)
            } else if !last.is_empty() {
                let suffix: i64 = last.trim().parse().unwrap_or(-1);
                (size - suffix, size - 1)
            } else {
                (-1, -1)
            };
            let (s, e) = parsed;
            if s < 0 || e < 0 || s >= size || e >= size || e < s {
                send_simple(
                    &mut stream,
                    416,
                    "Range Not Satisfiable",
                    Some(("Content-Range", format!("bytes */{size}"))),
                    write_body,
                )
                .await;
                return Ok(());
            }
            start = s;
            end = e;
            code = 206;
            content_range = Some(format!("bytes {start}-{end}/{size}"));
        }
    }

    let length = end - start + 1;
    let mut headers = vec![
        ("Content-Length".to_string(), length.to_string()),
        ("Accept-Ranges".to_string(), "bytes".to_string()),
        ("Connection".to_string(), "close".to_string()),
    ];
    if let Some(cr) = content_range {
        headers.push(("Content-Range".to_string(), cr));
    }
    // Status line + headers.
    let reason = if code == 206 { "Partial Content" } else { "OK" };
    let mut head_out = format!("HTTP/1.1 {code} {reason}\r\n").into_bytes();
    for (k, v) in &headers {
        head_out.extend_from_slice(format!("{k}: {v}\r\n").as_bytes());
    }
    head_out.extend_from_slice(b"\r\n");
    stream.write_all(&head_out).await.map_err(|e| e.to_string())?;
    if !write_body {
        let _ = stream.shutdown().await;
        return Ok(());
    }

    // Stream the byte range.
    use std::io::{Read as _, Seek};
    let file = std::fs::File::open(fpath).map_err(|e| e.to_string())?;
    let mut reader = std::io::BufReader::new(file);
    reader.seek(std::io::SeekFrom::Start(start as u64)).map_err(|e| e.to_string())?;
    let mut remaining = length;
    let mut chunk = vec![0u8; 262144];
    while remaining > 0 {
        let to_read = chunk.len().min(remaining as usize);
        match reader.read(&mut chunk[..to_read]) {
            Ok(0) => break,
            Ok(n) => {
                stream.write_all(&chunk[..n]).await.map_err(|e| e.to_string())?;
                remaining -= n as i64;
            }
            Err(_) => break,
        }
    }
    let _ = stream.shutdown().await;
    Ok(())
}

async fn send_simple(
    stream: &mut TcpStream,
    code: u16,
    reason: &str,
    extra_header: Option<(&str, String)>,
    write_body: bool,
) {
    let body = if write_body {
        format!("{code} {reason}")
    } else {
        String::new()
    };
    let mut out = format!("HTTP/1.1 {code} {reason}\r\n").into_bytes();
    if let Some((k, v)) = extra_header {
        out.extend_from_slice(format!("{k}: {v}\r\n").as_bytes());
    }
    out.extend_from_slice(format!("Content-Length: {}\r\n", body.len()).as_bytes());
    out.extend_from_slice(b"Connection: close\r\n\r\n");
    out.extend_from_slice(body.as_bytes());
    let _ = stream.write_all(&out).await;
    let _ = stream.shutdown().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn serves_file_full_and_range() {
        let dir = std::env::temp_dir().join("bm_webseed_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("model.basalt");
        std::fs::write(&f, b"0123456789").unwrap();

        let mut ws = spawn_webseed(vec![("model.basalt".to_string(), f)], 0).await.unwrap();
        let port = ws.port;

        // Full GET.
        let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        s.write_all(b"GET /model.basalt HTTP/1.1\r\nHost: x\r\n\r\n")
            .await
            .unwrap();
        let mut resp = Vec::new();
        s.read_to_end(&mut resp).await.unwrap();
        let resp = String::from_utf8_lossy(&resp).into_owned();
        assert!(resp.starts_with("HTTP/1.1 200"), "got: {resp}");
        assert!(resp.ends_with("0123456789"), "got: {resp}");

        // Range GET.
        let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        s.write_all(b"GET /model.basalt HTTP/1.1\r\nHost: x\r\nRange: bytes=3-5\r\n\r\n")
            .await
            .unwrap();
        let mut resp = Vec::new();
        s.read_to_end(&mut resp).await.unwrap();
        let resp = String::from_utf8_lossy(&resp).into_owned();
        assert!(resp.starts_with("HTTP/1.1 206"), "got: {resp}");
        assert!(resp.contains("Content-Range: bytes 3-5/10"), "got: {resp}");
        assert!(resp.ends_with("345"), "got: {resp}");

        // 404 for unknown path.
        let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        s.write_all(b"GET /nope HTTP/1.1\r\nHost: x\r\n\r\n").await.unwrap();
        let mut resp = Vec::new();
        s.read_to_end(&mut resp).await.unwrap();
        let resp = String::from_utf8_lossy(&resp).into_owned();
        assert!(resp.starts_with("HTTP/1.1 404"), "got: {resp}");

        ws.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn url_decode_works() {
        assert_eq!(url_decode("a%20b"), "a b");
        assert_eq!(url_decode("plus+sign"), "plus sign");
        assert_eq!(url_decode("plain"), "plain");
    }
}

/// Minimal percent-decoding for URL paths.
fn url_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        if bytes[i] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
