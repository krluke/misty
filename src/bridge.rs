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
//! - `POST /api/window/flags` `{"id":n,"floating":{...}|null,"minimized":b,"alwaysOnTop":b,"workspace":n|null}`
//! - `POST /api/workspace` `{"index":n}`
//! - `POST /api/input` `{"type":"pointer-motion",...}` (疑似入力・テスト用)
//! - `POST /api/hit-test` `{"x":n,"y":n}` → 最前面の窓/Mark
//! - `GET /api/ime` → IME (text-input-v3 / input-method-v2) の状態
//! - `GET /api/layers` → wlr-layer-shell 面の一覧 (namespace/レイヤー/矩形)
//! - `GET /events` → Server-Sent Events (window-opened/closed等)
//! - `GET /ui/<path>` → `./samples/` 以下の静的配信 (同一オリジン用)
//!
//! ## セキュリティ (P0)
//! - **unix socket** (`$XDG_RUNTIME_DIR/nexus-bridge.sock`, 0600) を既定で開く。
//!   同一ユーザのみ接続可 (ファイル権限で認証)。
//! - **TCP** (`127.0.0.1:3939`) も開くが、**状態変更系APIはトークン必須**。
//!   トークンは `NEXUS_BRIDGE_TOKEN` か、無ければ起動時に自動生成し
//!   `$XDG_RUNTIME_DIR/nexus-bridge-token` (0600) とログに出す。
//!   参照系 (GET /ui /events) はトークン不要 (同一オリジンのUIが使う)。
//! - `NEXUS_BRIDGE_INSECURE=1` で従来通りトークン不要 (開発専用)。
//! - Originは**完全一致** (scheme://loopback[:port]) のみ許可し、外部サイトからの
//!   CSRF/DNSリバインドを拒否する。
//! - 状態変更系はレート制限し、監査ログ (AUDIT) を残す。
//!
//! 依存なし (stdのみ)。compositorとはstaticブリッジ経由で疎通するため
//! NexusStateを一切触らない。

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::net::{UnixListener, UnixStream},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use super::js::{self, JsRequest};

const DEFAULT_PORT: u16 = 3939;

/// 接続の種別を抽象化 (TCP/Unixで共通処理する)。
trait BridgeIo: Read + Write {
    fn set_io_timeouts(&self);
    fn peer(&self) -> String;
}

impl BridgeIo for TcpStream {
    fn set_io_timeouts(&self) {
        let _ = self.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = self.set_write_timeout(Some(Duration::from_secs(5)));
    }
    fn peer(&self) -> String {
        self.peer_addr()
            .map(|a| a.to_string())
            .unwrap_or_else(|_| "tcp?".into())
    }
}

impl BridgeIo for UnixStream {
    fn set_io_timeouts(&self) {
        let _ = self.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = self.set_write_timeout(Some(Duration::from_secs(5)));
    }
    fn peer(&self) -> String {
        "unix".into()
    }
}

/// 全接続で共有するブリッジ設定。
struct BridgeCtx {
    /// None なら認証無効 (INSECURE)。Some なら状態変更系に必須。
    token: Option<String>,
    rate: Mutex<RateLimit>,
}

/// 状態変更系APIの簡易レート制限 (1秒あたり30回)。
struct RateLimit {
    window: Instant,
    count: u32,
}

impl RateLimit {
    fn new() -> Self {
        Self {
            window: Instant::now(),
            count: 0,
        }
    }
    fn allow(&mut self) -> bool {
        let now = Instant::now();
        if now.duration_since(self.window) >= Duration::from_secs(1) {
            self.window = now;
            self.count = 0;
        }
        self.count += 1;
        self.count <= 30
    }
}

pub fn start() {
    let token = resolve_token();
    let ctx = Arc::new(BridgeCtx {
        token,
        rate: Mutex::new(RateLimit::new()),
    });

    // unix socket (同一ユーザのみ。ファイル権限で認証)
    if let Some(path) = unix_socket_path() {
        match bind_unix_listener(&path) {
            Ok(listener) => {
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
                }
                tracing::info!("bridge listening on unix:{}", path.display());
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    let active = Arc::new(std::sync::atomic::AtomicUsize::new(0));
                    for stream in listener.incoming().filter_map(|s| s.ok()) {
                        if active.load(std::sync::atomic::Ordering::SeqCst) >= 64 {
                            drop(stream);
                            continue;
                        }
                        active.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        let active = active.clone();
                        let ctx = ctx.clone();
                        std::thread::spawn(move || {
                            handle_stream(stream, ctx, true);
                            active.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                        });
                    }
                });
            }
            Err(e) => tracing::warn!("bridge unix socket disabled: {e}"),
        }
    }

    // TCP (loopbackのみ)
    let port: u16 = std::env::var("NEXUS_BRIDGE_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(DEFAULT_PORT);
    let listener = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(l) => l,
        Err(e) => {
            tracing::warn!("bridge TCP disabled (bind 127.0.0.1:{port} failed): {e}");
            return;
        }
    };
    tracing::info!("bridge listening on http://127.0.0.1:{port}/ (ui: /ui/taskbar/taskbar.html)");
    std::thread::spawn(move || {
        let active = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        for stream in listener.incoming().filter_map(|s| s.ok()) {
            // 簡易DoS対策: 同時接続64を超えたら受け付けず閉じる
            if active.load(std::sync::atomic::Ordering::SeqCst) >= 64 {
                tracing::warn!("bridge busy, dropping connection (limit 64)");
                drop(stream);
                continue;
            }
            active.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let active = active.clone();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                handle_stream(stream, ctx, false);
                active.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            });
        }
    });
}

fn unix_socket_path() -> Option<std::path::PathBuf> {
    if let Ok(p) = std::env::var("NEXUS_BRIDGE_SOCK") {
        if !p.is_empty() {
            return Some(std::path::PathBuf::from(p));
        }
    }
    let dir = std::env::var("XDG_RUNTIME_DIR").ok()?;
    if dir.is_empty() {
        return None;
    }
    Some(std::path::Path::new(&dir).join("nexus-bridge.sock"))
}

/// staleなunix socketのみ除去してbindする。稼働中インスタンスのsocketや
/// 通常ファイルは壊さない (通常ファイルはbind失敗として報告する)。
fn bind_unix_listener(path: &std::path::Path) -> std::io::Result<UnixListener> {
    match UnixListener::bind(path) {
        Ok(listener) => Ok(listener),
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            use std::os::unix::fs::FileTypeExt;
            let stale = std::fs::symlink_metadata(path)
                .map(|m| m.file_type().is_socket())
                .unwrap_or(false)
                && UnixStream::connect(path).is_err();
            if stale {
                std::fs::remove_file(path)?;
                UnixListener::bind(path)
            } else {
                Err(e)
            }
        }
        Err(e) => Err(e),
    }
}

/// トークンを解決する。優先順:
/// 1. `NEXUS_BRIDGE_INSECURE=1` → None (認証無効・開発用)
/// 2. `NEXUS_BRIDGE_TOKEN` → その値
/// 3. 自動生成した乱数トークン (ファイル+ログへ)
fn resolve_token() -> Option<String> {
    if std::env::var("NEXUS_BRIDGE_INSECURE")
        .map(|v| v == "1")
        .unwrap_or(false)
    {
        tracing::warn!("bridge token auth DISABLED (NEXUS_BRIDGE_INSECURE=1)");
        return None;
    }
    if let Ok(t) = std::env::var("NEXUS_BRIDGE_TOKEN") {
        if !t.is_empty() {
            tracing::info!("bridge token auth enabled (NEXUS_BRIDGE_TOKEN)");
            return Some(t);
        }
    }
    let token = random_token();
    if let Some(dir) = std::env::var("XDG_RUNTIME_DIR")
        .ok()
        .filter(|d| !d.is_empty())
    {
        let path = std::path::Path::new(&dir).join("nexus-bridge-token");
        use std::os::unix::fs::OpenOptionsExt;
        match std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(mut f) => {
                let _ = f.write_all(token.as_bytes());
                tracing::info!("bridge token auth enabled (generated): {}", path.display());
            }
            Err(e) => tracing::warn!("bridge token file write failed: {e}"),
        }
    } else {
        tracing::info!("bridge token auth enabled (generated, no runtime dir)");
    }
    Some(token)
}

/// /dev/urandom から16バイトのhexトークンを作る (依存なし)。
fn random_token() -> String {
    let mut buf = [0u8; 16];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        if f.read_exact(&mut buf).is_ok() {
            return buf.iter().map(|b| format!("{b:02x}")).collect();
        }
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{:x}{nanos:x}", std::process::id())
}

struct Request {
    method: String,
    path: String,
    query: String,
    body: Vec<u8>,
    headers: std::collections::HashMap<String, String>,
}

impl Request {
    /// リクエストが提示するトークン (ヘッダ優先、無ければ `?token=`)。
    fn presented_token(&self) -> Option<&str> {
        if let Some(v) = self.headers.get("authorization") {
            if let Some(t) = v.strip_prefix("Bearer ") {
                return Some(t.trim());
            }
        }
        if let Some(v) = self.headers.get("x-nexus-token") {
            return Some(v.trim());
        }
        for pair in self.query.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                if k == "token" {
                    return Some(v);
                }
            }
        }
        None
    }
}

fn read_request<S: Read>(stream: &mut S) -> Option<Request> {
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    reader.read_line(&mut request_line).ok()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_string();
    let raw_path = parts.next()?.to_string();
    let (path, query) = match raw_path.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (raw_path, String::new()),
    };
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
        query,
        body,
        headers,
    })
}

/// Originヘッダがローカル由来か。ヘッダ無し (curl等) は許可する。
/// `contains` ではなく **完全一致** でloopbackのliteralのみ許可する
/// (`http://evil.com/?x=127.0.0.1` のような細工を弾く)。
fn origin_allowed(req: &Request) -> bool {
    match req.headers.get("origin") {
        None => true,
        Some(origin) => origin_is_local(origin),
    }
}

fn origin_is_local(origin: &str) -> bool {
    // 複数Originや空白混入は不正として拒否
    if origin.contains(char::is_whitespace) || origin.contains(',') {
        return false;
    }
    let Some((scheme, rest)) = origin.split_once("://") else {
        return false;
    };
    if scheme != "http" && scheme != "https" {
        return false;
    }
    if rest.contains('@') {
        return false;
    }
    let host = if let Some(stripped) = rest.strip_prefix('[') {
        match stripped.split_once(']') {
            Some((h, _)) => format!("[{h}]"),
            None => return false,
        }
    } else {
        rest.split([':', '/']).next().unwrap_or("").to_string()
    };
    matches!(host.as_str(), "127.0.0.1" | "localhost" | "[::1]")
}

/// CORS応答用: 許可できるOriginのみエコーする (ワイルドカード`*`は返さない)。
fn cors_origin_value(req: &Request) -> Option<String> {
    let origin = req.headers.get("origin")?;
    if origin_is_local(origin) {
        Some(origin.clone())
    } else {
        None
    }
}

/// 状態変更系 (POST) か。参照系はトークン不要で通す。
fn is_mutation(method: &str, path: &str) -> bool {
    method == "POST" && path.starts_with("/api/")
}

fn respond_with_cors<W: Write>(
    stream: &mut W,
    status: &str,
    content_type: &str,
    body: &[u8],
    cors_origin: Option<&str>,
) {
    let mut header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type, Authorization, X-Nexus-Token\r\nVary: Origin\r\nConnection: close\r\n",
        body.len()
    );
    if let Some(o) = cors_origin {
        header.push_str(&format!("Access-Control-Allow-Origin: {o}\r\n"));
    }
    header.push_str("\r\n");
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(body);
}

fn respond<W: Write>(stream: &mut W, status: &str, content_type: &str, body: &[u8]) {
    respond_with_cors(stream, status, content_type, body, None);
}

fn respond_json<W: Write>(stream: &mut W, cors: Option<&str>, body: String) {
    respond_with_cors(stream, "200 OK", "application/json", body.as_bytes(), cors);
}

fn ok_json<W: Write>(stream: &mut W, cors: Option<&str>) {
    respond_json(stream, cors, r#"{"ok":true}"#.into());
}

fn err_json<W: Write>(stream: &mut W, cors: Option<&str>) {
    respond_with_cors(
        stream,
        "400 Bad Request",
        "application/json",
        br#"{"ok":false}"#,
        cors,
    );
}

fn forbidden<W: Write>(stream: &mut W, cors: Option<&str>) {
    respond_with_cors(
        stream,
        "403 Forbidden",
        "application/json",
        br#"{"ok":false,"error":"forbidden"}"#,
        cors,
    );
}

fn too_many<W: Write>(stream: &mut W, cors: Option<&str>) {
    respond_with_cors(
        stream,
        "429 Too Many Requests",
        "application/json",
        br#"{"ok":false,"error":"rate limited"}"#,
        cors,
    );
}

/// `/api/eval` の可否。デバッグビルドか、明示的にNEXUS_ALLOW_EVAL=1のときのみ。
fn eval_allowed() -> bool {
    cfg!(debug_assertions)
        || std::env::var("NEXUS_ALLOW_EVAL")
            .map(|v| v == "1")
            .unwrap_or(false)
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

fn serve_ui<W: Write>(stream: &mut W, path: &str) {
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

fn serve_sse<W: Write>(stream: &mut W, cors_origin: Option<&str>) {
    let rx = js::register_sse();
    let mut header = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n".to_string();
    if let Some(o) = cors_origin {
        header.push_str(&format!("Access-Control-Allow-Origin: {o}\r\n"));
    }
    header.push_str("\r\n");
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

fn handle_stream<S: BridgeIo>(mut stream: S, ctx: Arc<BridgeCtx>, via_unix: bool) {
    stream.set_io_timeouts();
    let peer = stream.peer();
    let Some(req) = read_request(&mut stream) else {
        return;
    };
    if req.path != "/events" {
        tracing::debug!("bridge {} {} from {}", req.method, req.path, peer);
    }
    let cors = cors_origin_value(&req);
    // 外部サイトからのCSRF/fetchを拒否 (Origin付きで非ローカルは403)
    if !origin_allowed(&req) {
        tracing::warn!(
            "bridge forbidden cross-origin from {peer}: {:?}",
            req.headers.get("origin")
        );
        forbidden(&mut stream, None);
        return;
    }

    let mutation = is_mutation(&req.method, &req.path);
    if mutation {
        // レート制限
        let allowed = ctx.rate.lock().map(|mut r| r.allow()).unwrap_or(false);
        if !allowed {
            tracing::warn!(
                "bridge rate limited: {} {} from {peer}",
                req.method,
                req.path
            );
            too_many(&mut stream, cors.as_deref());
            return;
        }
        // 状態変更系はトークン必須 (unix socket はファイル権限で認証済み)
        if !via_unix {
            if let Some(t) = &ctx.token {
                let ok = req.presented_token() == Some(t.as_str());
                if !ok {
                    tracing::warn!(
                        "bridge forbidden (bad token): {} {} from {peer}",
                        req.method,
                        req.path
                    );
                    forbidden(&mut stream, cors.as_deref());
                    return;
                }
            }
        }
        // 監査ログ
        tracing::info!(
            "bridge AUDIT {} {} from {} via {}",
            req.method,
            req.path,
            peer,
            if via_unix { "unix" } else { "tcp" }
        );
    } else if req.path != "/events" {
        tracing::debug!("bridge read {} from {peer}", req.path);
    }

    serve(&mut stream, &req, cors.as_deref());
    let _ = stream.flush();
}

fn serve<W: Write>(stream: &mut W, req: &Request, cors: Option<&str>) {
    match (req.method.as_str(), req.path.as_str()) {
        ("OPTIONS", _) => respond_with_cors(stream, "204 No Content", "text/plain", b"", cors),
        ("GET", "/api/windows") => respond_json(stream, cors, js::snapshot_windows_json()),
        ("GET", "/api/output") => respond_json(stream, cors, js::snapshot_output_json()),
        ("GET", "/api/outputs") => respond_json(stream, cors, js::outputs_json()),
        ("GET", "/api/version") => respond_json(stream, cors, js::version_json()),
        ("GET", "/api/capabilities") => respond_json(stream, cors, js::capabilities_json()),
        ("GET", "/api/ime") => respond_json(stream, cors, js::ime_json()),
        ("GET", "/api/layers") => respond_json(stream, cors, js::layers_json()),
        ("GET", "/api/apps") => respond_json(stream, cors, js::apps_json()),
        ("GET", "/api/theme") => respond_json(stream, cors, js::theme_json()),
        ("GET", "/api/stats/cpu") => respond_json(stream, cors, js::stats_cpu_json()),
        ("GET", "/api/stats/memory") => respond_json(stream, cors, js::stats_memory_json()),
        ("GET", "/api/stats/frame") => respond_json(stream, cors, js::frame_stats_json()),
        ("GET", "/events") => serve_sse(stream, cors),
        ("GET", path) if path.starts_with("/ui/") => serve_ui(stream, path),
        ("POST", "/api/spawn") => match body_json(&req.body).get("cmd").and_then(|v| v.as_str()) {
            Some(cmd) if !cmd.is_empty() => {
                js::push_request(JsRequest::Spawn(cmd.to_string()));
                ok_json(stream, cors);
            }
            _ => err_json(stream, cors),
        },
        ("POST", "/api/focus") => match body_json(&req.body).get("id").and_then(|v| v.as_u64()) {
            Some(id) => {
                js::push_request(JsRequest::Focus(id as u32));
                ok_json(stream, cors);
            }
            _ => err_json(stream, cors),
        },
        ("POST", "/api/close") => {
            match body_json(&req.body).get("id").and_then(|v| v.as_u64()) {
                Some(id) => js::push_request(JsRequest::Close(id as u32)),
                None => js::push_request(JsRequest::CloseActive),
            }
            ok_json(stream, cors);
        }
        ("POST", "/api/relayout") => {
            js::push_request(JsRequest::RequestLayout);
            ok_json(stream, cors);
        }
        ("GET", "/api/marks") => respond_json(stream, cors, js::snapshot_marks_json()),
        ("GET", "/api/debug") => respond_json(stream, cors, js::snapshot_debug_json()),
        ("GET", "/api/state") => respond_json(stream, cors, js::snapshot_state_json()),
        ("GET", "/api/config") => respond_json(stream, cors, js::snapshot_config_json()),
        ("GET", "/api/errors") => respond_json(stream, cors, js::errors_json()),
        ("POST", "/api/errors/clear") => {
            js::clear_errors();
            ok_json(stream, cors);
        }
        ("POST", "/api/eval") => {
            if !eval_allowed() {
                respond_with_cors(
                    stream,
                    "403 Forbidden",
                    "application/json",
                    br#"{"ok":false,"error":"eval disabled (set NEXUS_ALLOW_EVAL=1)"}"#,
                    cors,
                );
            } else if !js::js_runtime_ok() {
                respond_with_cors(
                    stream,
                    "503 Service Unavailable",
                    "application/json",
                    br#"{"ok":false,"error":"JS runtime disabled"}"#,
                    cors,
                );
            } else {
                match body_json(&req.body).get("code").and_then(|v| v.as_str()) {
                    Some(code) if !code.is_empty() => {
                        let (tx, rx) = std::sync::mpsc::channel();
                        js::push_request(JsRequest::Eval(code.to_string(), tx));
                        match rx.recv_timeout(Duration::from_secs(3)) {
                            Ok(Ok(result)) => {
                                let value = serde_json::from_str::<serde_json::Value>(&result)
                                    .unwrap_or(serde_json::Value::String(result));
                                respond_json(
                                    stream,
                                    cors,
                                    serde_json::json!({"ok": true, "result": value}).to_string(),
                                );
                            }
                            Ok(Err(e)) => respond_with_cors(
                                stream,
                                "400 Bad Request",
                                "application/json",
                                &serde_json::json!({"ok": false, "error": e})
                                    .to_string()
                                    .into_bytes(),
                                cors,
                            ),
                            Err(_) => respond_with_cors(
                                stream,
                                "504 Gateway Timeout",
                                "application/json",
                                br#"{"ok":false,"error":"eval timed out"}"#,
                                cors,
                            ),
                        }
                    }
                    _ => err_json(stream, cors),
                }
            }
        }
        ("POST", "/api/config/validate") => {
            respond_json(
                stream,
                cors,
                crate::config::validate_config_json(&String::from_utf8_lossy(&req.body))
                    .to_string(),
            );
        }
        ("POST", "/api/emit") => {
            // リモートからのキー疑似発火 (e2e・デバッグ用。emit:<name>と同等)
            match body_json(&req.body).get("name").and_then(|v| v.as_str()) {
                Some(name) if !name.is_empty() => {
                    js::emit_key(name);
                    ok_json(stream, cors);
                }
                _ => err_json(stream, cors),
            }
        }
        ("POST", "/api/input") => {
            // 疑似入力 (テスト・自動化用)。JSの `__nexus_on_input` と最小WM挙動へ流す。
            let raw = String::from_utf8_lossy(&req.body).into_owned();
            if serde_json::from_str::<serde_json::Value>(&raw).is_ok() {
                js::push_request(JsRequest::SyntheticInput(raw));
                ok_json(stream, cors);
            } else {
                err_json(stream, cors);
            }
        }
        ("POST", "/api/hit-test") => {
            let body = body_json(&req.body);
            match (
                body.get("x").and_then(|v| v.as_f64()),
                body.get("y").and_then(|v| v.as_f64()),
            ) {
                (Some(x), Some(y)) => respond_json(stream, cors, js::hit_test_json(x, y)),
                _ => err_json(stream, cors),
            }
        }
        ("POST", "/api/marks") => {
            let raw = String::from_utf8_lossy(&req.body).into_owned();
            if serde_json::from_str::<serde_json::Value>(&raw).is_ok() {
                js::push_request(JsRequest::Marks(raw));
                ok_json(stream, cors);
            } else {
                err_json(stream, cors);
            }
        }
        ("POST", "/api/launch") => match body_json(&req.body).get("id").and_then(|v| v.as_str()) {
            Some(id) if !id.is_empty() => {
                js::push_request(JsRequest::Launch(id.to_string()));
                ok_json(stream, cors);
            }
            _ => err_json(stream, cors),
        },
        ("POST", "/api/keybinds") => {
            let raw = String::from_utf8_lossy(&req.body).into_owned();
            if serde_json::from_str::<serde_json::Value>(&raw).is_ok() {
                js::push_request(JsRequest::Keybinds(raw));
                ok_json(stream, cors);
            } else {
                err_json(stream, cors);
            }
        }
        ("POST", "/api/overlay") => {
            match body_json(&req.body).get("html").and_then(|v| v.as_str()) {
                Some(html) => {
                    js::push_request(JsRequest::Overlay(html.to_string()));
                    ok_json(stream, cors);
                }
                _ => err_json(stream, cors),
            }
        }
        ("POST", "/api/configure") => {
            let raw = String::from_utf8_lossy(&req.body).into_owned();
            if serde_json::from_str::<serde_json::Value>(&raw).is_ok() {
                js::push_request(JsRequest::Configure(raw));
                ok_json(stream, cors);
            } else {
                err_json(stream, cors);
            }
        }
        ("POST", "/api/window/flags") => {
            let raw = String::from_utf8_lossy(&req.body).into_owned();
            if serde_json::from_str::<serde_json::Value>(&raw).is_ok() {
                js::push_request(JsRequest::WindowFlags(raw));
                ok_json(stream, cors);
            } else {
                err_json(stream, cors);
            }
        }
        ("POST", "/api/workspace") => {
            match body_json(&req.body).get("index").and_then(|v| v.as_u64()) {
                Some(index) => {
                    js::push_request(JsRequest::Workspace(index as u32));
                    ok_json(stream, cors);
                }
                None => err_json(stream, cors),
            }
        }
        _ => respond_with_cors(stream, "404 Not Found", "text/plain", b"not found", cors),
    }
}

#[cfg(test)]
mod tests {
    use super::{is_mutation, origin_is_local, percent_decode, Request};

    fn req_with_origin(origin: Option<&str>) -> Request {
        let mut headers = std::collections::HashMap::new();
        if let Some(o) = origin {
            headers.insert("origin".to_string(), o.to_string());
        }
        Request {
            method: "GET".into(),
            path: "/api/windows".into(),
            query: String::new(),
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
        assert!(origin_is_local("http://127.0.0.1:3939"));
        assert!(origin_is_local("http://localhost:3000"));
        assert!(origin_is_local("https://localhost"));
        assert!(origin_is_local("http://[::1]:3939"));
        assert!(!origin_is_local("https://evil.example.com"));
    }

    #[test]
    fn origin_rejects_substring_bypass() {
        // 部分一致では通ってしまう細工を完全一致で弾く
        assert!(!origin_is_local("http://evil.example.com/?x=127.0.0.1"));
        assert!(!origin_is_local("http://127.0.0.1.evil.com"));
        assert!(!origin_is_local("http://evil.com#127.0.0.1"));
        assert!(!origin_is_local("http://localhost.evil.com"));
        assert!(!origin_is_local("null"));
        assert!(!origin_is_local("http://user@127.0.0.1"));
        assert!(!origin_is_local("file://"));
        assert!(!origin_is_local("http://127.0.0.1 http://evil.com"));
    }

    #[test]
    fn origin_header_absent_allowed() {
        assert!(super::origin_allowed(&req_with_origin(None)));
        assert!(super::origin_allowed(&req_with_origin(Some(
            "http://127.0.0.1:3939"
        ))));
        assert!(!super::origin_allowed(&req_with_origin(Some(
            "https://evil.example.com"
        ))));
    }

    #[test]
    fn mutation_detection() {
        assert!(is_mutation("POST", "/api/spawn"));
        assert!(is_mutation("POST", "/api/overlay"));
        assert!(!is_mutation("GET", "/api/spawn"));
        assert!(!is_mutation("POST", "/ui/x"));
        assert!(!is_mutation("OPTIONS", "/api/spawn"));
    }

    #[test]
    fn token_extraction() {
        let mut r = req_with_origin(None);
        r.headers
            .insert("authorization".into(), "Bearer abc123".into());
        assert_eq!(r.presented_token(), Some("abc123"));
        let mut r = req_with_origin(None);
        r.headers.insert("x-nexus-token".into(), "xyz".into());
        assert_eq!(r.presented_token(), Some("xyz"));
        let mut r = req_with_origin(None);
        r.query = "foo=1&token=qtok".into();
        assert_eq!(r.presented_token(), Some("qtok"));
        let r = req_with_origin(None);
        assert_eq!(r.presented_token(), None);
    }
}
