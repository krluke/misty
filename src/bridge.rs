//! Phase 3基盤: ローカルHTTPブリッジ。
//!
//! Web UIサンプルを実Compositor画面に出すための土台。
//! ブラウザ (compositorのクライアントとして動く) がHTTP経由で
//! compositorの状態取得・操作・イベント購読を行う。
//!
//! - `GET /api/windows` → `[{id,x,y,w,h,active}]`
//! - `GET /api/output` → `{w,h}`
//! - `GET /api/version /api/capabilities /api/apps /api/theme`
//! - `GET /api/stats/cpu /api/stats/memory`
//! - `POST /api/spawn` `{"cmd":"..."}` / `/api/focus` `{"id":n}`
//! - `POST /api/close` `{}` / `/api/configure` `{...}`
//! - `POST /api/launch` `{"id":"..."}` / `/api/keybinds` `[...]`
//! - `POST /api/overlay` `{"html":"..."}`
//! - `GET /events` → Server-Sent Events (window-opened/closed等)
//! - `GET /ui/<path>` → `./samples/` 以下の静的配信 (同一オリジン用)
//!
//! 127.0.0.1のみで待ち受け。`NEXUS_BRIDGE_TOKEN`設定時はBearer認証を要求。
//! 外部Originは403、CORSはローカルOriginのみエコー、同時接続64上限。
//! 依存なし (stdのみ)。compositorとはstaticブリッジ経由で疎通するため
//! NexusStateを一切触らない。

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    time::Duration,
};

use super::js::{self, JsRequest};

const DEFAULT_PORT: u16 = 3939;

pub fn start() {
    let port: u16 = std::env::var("NEXUS_BRIDGE_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(DEFAULT_PORT);
    let listener = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(l) => l,
        Err(e) => {
            tracing::warn!("bridge disabled (bind 127.0.0.1:{port} failed): {e}");
            return;
        }
    };
    tracing::info!("bridge listening on http://127.0.0.1:{port}/ (ui: /ui/taskbar/taskbar.html)");
    std::thread::spawn(move || {
        let active = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        for stream in listener.incoming().filter_map(|s| s.ok()) {
            // 簡易DoS対策: 同時接続64を超えたら受け付けず閉じる
            if active.load(std::sync::atomic::Ordering::SeqCst) >= 64 {
                tracing::warn!("bridge busy, dropping connection (limit 64)");
                drop(stream);
                continue;
            }
            active.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let active = active.clone();
            std::thread::spawn(move || {
                handle_conn(stream);
                active.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            });
        }
    });
}

struct Request {
    method: String,
    path: String,
    body: Vec<u8>,
    headers: std::collections::HashMap<String, String>,
}

fn read_request(stream: &TcpStream) -> Option<Request> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut request_line = String::new();
    reader.read_line(&mut request_line).ok()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();
    let mut content_length = 0usize;
    let mut headers = std::collections::HashMap::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            if key == "content-length" {
                content_length = v.trim().parse().unwrap_or(0);
            }
            headers.insert(key, v.trim().to_string());
        }
    }
    let mut body = vec![0u8; content_length.min(1 << 20)];
    if !body.is_empty() {
        reader.read_exact(&mut body).ok()?;
    }
    Some(Request {
        method,
        path,
        body,
        headers,
    })
}

/// `NEXUS_BRIDGE_TOKEN` が設定されている場合のみ要求する共有シークレット。
fn bridge_token() -> Option<String> {
    std::env::var("NEXUS_BRIDGE_TOKEN")
        .ok()
        .filter(|s| !s.is_empty())
}

/// Originヘッダがローカル由来か。ヘッダ無し (curl等) は許可する。
fn origin_allowed(req: &Request) -> bool {
    let Some(origin) = req.headers.get("origin") else {
        return true;
    };
    origin.contains("127.0.0.1")
        || origin.contains("localhost")
        || origin.contains("[::1]")
}

/// CORS応答用: 許可できるOriginのみエコーする (ワイルドカード`*`は返さない)。
fn cors_origin_value(req: &Request) -> Option<String> {
    let origin = req.headers.get("origin")?;
    if origin_allowed(req) {
        Some(origin.clone())
    } else {
        None
    }
}

fn respond_with_cors(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
    cors_origin: Option<&str>,
) {
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type, Authorization\r\nVary: Origin\r\nConnection: close\r\n",
        body.len()
    );
    if let Some(o) = cors_origin {
        header.push_str(&format!("Access-Control-Allow-Origin: {o}\r\n"));
    }
    header.push_str("\r\n");
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(body);
}

fn respond(stream: &mut TcpStream, status: &str, content_type: &str, body: &[u8]) {
    respond_with_cors(stream, status, content_type, body, None);
}

fn respond_json(stream: &mut TcpStream, cors: Option<&str>, body: String) {
    respond_with_cors(stream, "200 OK", "application/json", body.as_bytes(), cors);
}

fn ok_json(stream: &mut TcpStream, cors: Option<&str>) {
    respond_json(stream, cors, r#"{"ok":true}"#.into());
}

fn err_json(stream: &mut TcpStream, cors: Option<&str>) {
    respond_with_cors(
        stream,
        "400 Bad Request",
        "application/json",
        br#"{"ok":false}"#,
        cors,
    );
}

fn forbidden(stream: &mut TcpStream, cors: Option<&str>) {
    respond_with_cors(
        stream,
        "403 Forbidden",
        "application/json",
        br#"{"ok":false,"error":"forbidden"}"#,
        cors,
    );
}

fn body_json(body: &[u8]) -> serde_json::Value {
    serde_json::from_slice(body).unwrap_or(serde_json::Value::Null)
}

fn mime_for(path: &str) -> &'static str {
    if path.ends_with(".html") {
        "text/html; charset=utf-8"
    } else if path.ends_with(".css") {
        "text/css; charset=utf-8"
    } else if path.ends_with(".js") {
        "text/javascript; charset=utf-8"
    } else if path.ends_with(".json") {
        "application/json"
    } else if path.ends_with(".svg") {
        "image/svg+xml"
    } else if path.ends_with(".png") {
        "image/png"
    } else {
        "application/octet-stream"
    }
}

/// `%2e`等のエンコード回避用に最小限のpercent-decodeを行う。
fn percent_decode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut bytes = s.as_bytes().iter().peekable();
    while let Some(&b) = bytes.next() {
        if b == b'%' {
            let hi = bytes.next().copied().unwrap_or(b'%');
            let lo = bytes.next().copied().unwrap_or(b'%');
            let hex = |c: u8| (c as char).to_digit(16);
            match (hex(hi), hex(lo)) {
                (Some(h), Some(l)) => out.push(((h * 16 + l) as u8) as char),
                _ => {
                    out.push('%');
                    out.push(hi as char);
                    out.push(lo as char);
                }
            }
        } else {
            out.push(b as char);
        }
    }
    out
}

fn serve_ui(stream: &mut TcpStream, path: &str) {
    let rel = path.strip_prefix("/ui/").unwrap_or("");
    let rel = percent_decode(rel);
    // パストラバーサル防止: 空・絶対・親参照・バックスラッシュを拒否し、
    // 最後にcanonicalizeで ./samples 配下かを検証する。
    if rel.is_empty()
        || rel.starts_with('/')
        || rel.starts_with('\\')
        || rel.contains("..")
        || rel.contains('\\')
        || rel.contains('\0')
    {
        respond(stream, "404 Not Found", "text/plain", b"not found");
        return;
    }
    let base = match std::path::Path::new("./samples").canonicalize() {
        Ok(p) => p,
        Err(_) => {
            respond(stream, "404 Not Found", "text/plain", b"not found");
            return;
        }
    };
    let fs_path = base.join(&rel);
    let canonical = match fs_path.canonicalize() {
        Ok(p) => p,
        Err(_) => {
            respond(stream, "404 Not Found", "text/plain", b"not found");
            return;
        }
    };
    if !canonical.starts_with(&base) {
        respond(stream, "404 Not Found", "text/plain", b"not found");
        return;
    }
    match std::fs::read(&canonical) {
        Ok(data) => respond(stream, "200 OK", mime_for(&rel), &data),
        Err(_) => respond(stream, "404 Not Found", "text/plain", b"not found"),
    }
}

fn serve_sse(stream: &mut TcpStream, cors_origin: Option<&str>) {
    let rx = js::register_sse();
    let mut header = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n".to_string();
    if let Some(o) = cors_origin {
        header.push_str(&format!("Access-Control-Allow-Origin: {o}\r\n"));
    }
    header.push_str("\r\n");
    if stream
        .set_write_timeout(Some(Duration::from_secs(20)))
        .is_err()
    {
        return;
    }
    if stream.write_all(header.as_bytes()).is_err() {
        return;
    }
    let _ = stream.flush();
    loop {
        match rx.recv_timeout(Duration::from_secs(15)) {
            Ok(msg) => {
                if stream
                    .write_all(format!("data: {msg}\n\n").as_bytes())
                    .is_err()
                {
                    break;
                }
                if stream.flush().is_err() {
                    break;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                // 生存確認コメント (クライアント切断検出用)
                if stream.write_all(b": ping\n\n").is_err() {
                    break;
                }
                if stream.flush().is_err() {
                    break;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
}

fn handle_conn(mut stream: TcpStream) {
    let Some(req) = read_request(&stream) else {
        return;
    };
    // 少量ログ (デバッグ用)。うるさくならないよう/eventsは除外。
    if req.path != "/events" {
        tracing::debug!("bridge {} {}", req.method, req.path);
    }
    let cors = cors_origin_value(&req);
    // 外部サイトからのCSRF/fetchを拒否 (Origin付きで非ローカルは403)
    if !origin_allowed(&req) {
        tracing::warn!("bridge forbidden cross-origin: {:?}", req.headers.get("origin"));
        forbidden(&mut stream, None);
        return;
    }
    // トークン設定時は全APIにBearer認証を要求 (curl等のOrigin無しも対象)
    if let Some(token) = bridge_token() {
        let ok = req
            .headers
            .get("authorization")
            .map(|v| v == &format!("Bearer {token}"))
            .unwrap_or(false);
        if !ok {
            forbidden(&mut stream, cors.as_deref());
            return;
        }
    }
    match (req.method.as_str(), req.path.as_str()) {
        ("OPTIONS", _) => {
            respond_with_cors(&mut stream, "204 No Content", "text/plain", b"", cors.as_deref())
        }
        ("GET", "/api/windows") => {
            respond_json(&mut stream, cors.as_deref(), js::snapshot_windows_json())
        }
        ("GET", "/api/output") => {
            respond_json(&mut stream, cors.as_deref(), js::snapshot_output_json())
        }
        ("GET", "/api/outputs") => {
            respond_json(&mut stream, cors.as_deref(), js::outputs_json())
        }
        ("GET", "/api/version") => respond_json(&mut stream, cors.as_deref(), js::version_json()),
        ("GET", "/api/capabilities") => {
            respond_json(&mut stream, cors.as_deref(), js::capabilities_json())
        }
        ("GET", "/api/apps") => respond_json(&mut stream, cors.as_deref(), js::apps_json()),
        ("GET", "/api/theme") => respond_json(&mut stream, cors.as_deref(), js::theme_json()),
        ("GET", "/api/stats/cpu") => {
            respond_json(&mut stream, cors.as_deref(), js::stats_cpu_json())
        }
        ("GET", "/api/stats/memory") => {
            respond_json(&mut stream, cors.as_deref(), js::stats_memory_json())
        }
        ("GET", "/events") => serve_sse(&mut stream, cors.as_deref()),
        ("GET", path) if path.starts_with("/ui/") => serve_ui(&mut stream, path),
        ("POST", "/api/spawn") => {
            match body_json(&req.body).get("cmd").and_then(|v| v.as_str()) {
                Some(cmd) if !cmd.is_empty() => {
                    js::push_request(JsRequest::Spawn(cmd.to_string()));
                    ok_json(&mut stream, cors.as_deref());
                }
                _ => err_json(&mut stream, cors.as_deref()),
            }
        }
        ("POST", "/api/focus") => {
            match body_json(&req.body).get("id").and_then(|v| v.as_u64()) {
                Some(id) => {
                    js::push_request(JsRequest::Focus(id as u32));
                    ok_json(&mut stream, cors.as_deref());
                }
                _ => err_json(&mut stream, cors.as_deref()),
            }
        }
        ("POST", "/api/close") => {
            js::push_request(JsRequest::CloseActive);
            ok_json(&mut stream, cors.as_deref());
        }
        ("POST", "/api/relayout") => {
            js::push_request(JsRequest::RequestLayout);
            ok_json(&mut stream, cors.as_deref());
        }
        ("GET", "/api/marks") => {
            respond_json(&mut stream, cors.as_deref(), js::snapshot_marks_json())
        }
        ("GET", "/api/debug") => {
            respond_json(&mut stream, cors.as_deref(), js::snapshot_debug_json())
        }
        ("POST", "/api/emit") => {
            // リモートからのキー疑似発火 (e2e・デバッグ用。emit:<name>と同等)
            match body_json(&req.body).get("name").and_then(|v| v.as_str()) {
                Some(name) if !name.is_empty() => {
                    js::emit_key(name);
                    ok_json(&mut stream, cors.as_deref());
                }
                _ => err_json(&mut stream, cors.as_deref()),
            }
        }
        ("POST", "/api/marks") => {
            let raw = String::from_utf8_lossy(&req.body).into_owned();
            if serde_json::from_str::<serde_json::Value>(&raw).is_ok() {
                js::push_request(JsRequest::Marks(raw));
                ok_json(&mut stream, cors.as_deref());
            } else {
                err_json(&mut stream, cors.as_deref());
            }
        }
        ("POST", "/api/launch") => {
            match body_json(&req.body).get("id").and_then(|v| v.as_str()) {
                Some(id) if !id.is_empty() => {
                    js::push_request(JsRequest::Launch(id.to_string()));
                    ok_json(&mut stream, cors.as_deref());
                }
                _ => err_json(&mut stream, cors.as_deref()),
            }
        }
        ("POST", "/api/keybinds") => {
            let raw = String::from_utf8_lossy(&req.body).into_owned();
            if serde_json::from_str::<serde_json::Value>(&raw).is_ok() {
                js::push_request(JsRequest::Keybinds(raw));
                ok_json(&mut stream, cors.as_deref());
            } else {
                err_json(&mut stream, cors.as_deref());
            }
        }
        ("POST", "/api/overlay") => {
            match body_json(&req.body).get("html").and_then(|v| v.as_str()) {
                Some(html) => {
                    js::push_request(JsRequest::Overlay(html.to_string()));
                    ok_json(&mut stream, cors.as_deref());
                }
                _ => err_json(&mut stream, cors.as_deref()),
            }
        }
        ("POST", "/api/configure") => {
            let raw = String::from_utf8_lossy(&req.body).into_owned();
            if serde_json::from_str::<serde_json::Value>(&raw).is_ok() {
                js::push_request(JsRequest::Configure(raw));
                ok_json(&mut stream, cors.as_deref());
            } else {
                err_json(&mut stream, cors.as_deref());
            }
        }
        _ => respond_with_cors(
            &mut stream,
            "404 Not Found",
            "text/plain",
            b"not found",
            cors.as_deref(),
        ),
    }
    let _ = stream.flush();
}

#[cfg(test)]
mod tests {
    use super::{origin_allowed, percent_decode, Request};

    fn req_with_origin(origin: Option<&str>) -> Request {
        let mut headers = std::collections::HashMap::new();
        if let Some(o) = origin {
            headers.insert("origin".to_string(), o.to_string());
        }
        Request {
            method: "GET".into(),
            path: "/api/windows".into(),
            body: vec![],
            headers,
        }
    }

    #[test]
    fn percent_decode_basic() {
        assert_eq!(percent_decode("a%2e%2eb"), "a..b");
        assert_eq!(percent_decode("hello"), "hello");
        assert_eq!(percent_decode("%41"), "A");
    }

    #[test]
    fn origin_policy() {
        assert!(origin_allowed(&req_with_origin(None)));
        assert!(origin_allowed(&req_with_origin(Some(
            "http://127.0.0.1:3939"
        ))));
        assert!(origin_allowed(&req_with_origin(Some("http://localhost:3000"))));
        assert!(!origin_allowed(&req_with_origin(Some(
            "https://evil.example.com"
        ))));
    }
}
