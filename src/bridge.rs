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
//! 127.0.0.1のみで待ち受け、認証なし (ローカル開発用と割り切る)。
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
        for stream in listener.incoming().filter_map(|s| s.ok()) {
            std::thread::spawn(move || handle_conn(stream));
        }
    });
}

struct Request {
    method: String,
    path: String,
    body: Vec<u8>,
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
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some(v) = line.strip_prefix("Content-Length:") {
            content_length = v.trim().parse().unwrap_or(0);
        } else if let Some(v) = line.strip_prefix("content-length:") {
            content_length = v.trim().parse().unwrap_or(0);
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
    })
}

fn respond(stream: &mut TcpStream, status: &str, content_type: &str, body: &[u8]) {
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(body);
}

fn respond_json(stream: &mut TcpStream, body: String) {
    respond(stream, "200 OK", "application/json", body.as_bytes());
}

fn ok_json(stream: &mut TcpStream) {
    respond_json(stream, r#"{"ok":true}"#.into());
}

fn err_json(stream: &mut TcpStream) {
    respond(stream, "400 Bad Request", "application/json", br#"{"ok":false}"#);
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

fn serve_ui(stream: &mut TcpStream, path: &str) {
    let rel = path.strip_prefix("/ui/").unwrap_or("");
    // パストラバーサル防止
    if rel.contains("..") || rel.starts_with('/') || rel.is_empty() {
        respond(stream, "404 Not Found", "text/plain", b"not found");
        return;
    }
    let fs_path = std::path::Path::new("./samples").join(rel);
    match std::fs::read(&fs_path) {
        Ok(data) => respond(stream, "200 OK", mime_for(rel), &data),
        Err(_) => respond(stream, "404 Not Found", "text/plain", b"not found"),
    }
}

fn serve_sse(stream: &mut TcpStream) {
    let rx = js::register_sse();
    let header = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n";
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
    match (req.method.as_str(), req.path.as_str()) {
        ("OPTIONS", _) => respond(&mut stream, "204 No Content", "text/plain", b""),
        ("GET", "/api/windows") => respond_json(&mut stream, js::snapshot_windows_json()),
        ("GET", "/api/output") => respond_json(&mut stream, js::snapshot_output_json()),
        ("GET", "/api/version") => respond_json(&mut stream, js::version_json()),
        ("GET", "/api/capabilities") => respond_json(&mut stream, js::capabilities_json()),
        ("GET", "/api/apps") => respond_json(&mut stream, js::apps_json()),
        ("GET", "/api/theme") => respond_json(&mut stream, js::theme_json()),
        ("GET", "/api/stats/cpu") => respond_json(&mut stream, js::stats_cpu_json()),
        ("GET", "/api/stats/memory") => respond_json(&mut stream, js::stats_memory_json()),
        ("GET", "/events") => serve_sse(&mut stream),
        ("GET", path) if path.starts_with("/ui/") => serve_ui(&mut stream, path),
        ("POST", "/api/spawn") => {
            match body_json(&req.body).get("cmd").and_then(|v| v.as_str()) {
                Some(cmd) if !cmd.is_empty() => {
                    js::push_request(JsRequest::Spawn(cmd.to_string()));
                    ok_json(&mut stream);
                }
                _ => err_json(&mut stream),
            }
        }
        ("POST", "/api/focus") => {
            match body_json(&req.body).get("id").and_then(|v| v.as_u64()) {
                Some(id) => {
                    js::push_request(JsRequest::Focus(id as u32));
                    ok_json(&mut stream);
                }
                _ => err_json(&mut stream),
            }
        }
        ("POST", "/api/close") => {
            js::push_request(JsRequest::CloseActive);
            ok_json(&mut stream);
        }
        ("POST", "/api/launch") => {
            match body_json(&req.body).get("id").and_then(|v| v.as_str()) {
                Some(id) if !id.is_empty() => {
                    js::push_request(JsRequest::Launch(id.to_string()));
                    ok_json(&mut stream);
                }
                _ => err_json(&mut stream),
            }
        }
        ("POST", "/api/keybinds") => {
            let raw = String::from_utf8_lossy(&req.body).into_owned();
            if serde_json::from_str::<serde_json::Value>(&raw).is_ok() {
                js::push_request(JsRequest::Keybinds(raw));
                ok_json(&mut stream);
            } else {
                err_json(&mut stream);
            }
        }
        ("POST", "/api/overlay") => {
            match body_json(&req.body).get("html").and_then(|v| v.as_str()) {
                Some(html) => {
                    js::push_request(JsRequest::Overlay(html.to_string()));
                    ok_json(&mut stream);
                }
                _ => err_json(&mut stream),
            }
        }
        ("POST", "/api/configure") => {
            let raw = String::from_utf8_lossy(&req.body).into_owned();
            if serde_json::from_str::<serde_json::Value>(&raw).is_ok() {
                js::push_request(JsRequest::Configure(raw));
                ok_json(&mut stream);
            } else {
                err_json(&mut stream);
            }
        }
        _ => respond(&mut stream, "404 Not Found", "text/plain", b"not found"),
    }
    let _ = stream.flush();
}
