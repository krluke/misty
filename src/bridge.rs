//! Phase 3基盤: ローカルHTTPブリッジ。
//!
//! Web UIサンプルを実Compositor画面に出すための土台。
//! ブラウザ (compositorのクライアントとして動く) がHTTP経由で
//! compositorの状態取得・操作・イベント購読を行う。
//!
//! - `GET /api/windows` → `[{id,x,y,w,h,active}]`
//! - `GET /api/output` → `{w,h}`
//! - `GET /api/version /api/capabilities /api/apps /api/theme`
//!   (`/api/version` は `{api, apiVersion, compositor, deprecated}`。
//!   互換ポリシーは `docs/bridge-api.md`)
//! - `GET /api/stats/cpu /api/stats/memory /api/stats/battery /api/stats/network`
//! - `POST /api/spawn` `{"cmd":"..."}` / `/api/focus` `{"id":n}`
//! - `POST /api/close` `{}` / `/api/configure` `{...}`
//! - `POST /api/launch` `{"id":"..."}` / `/api/keybinds` `[...]`
//! - `POST /api/overlay` `{"html":"..."}`
//! - `POST /api/window/flags` `{"id":n,"floating":{...}|null,"minimized":b,"alwaysOnTop":b,"workspace":n|null}`
//! - `POST /api/workspace` `{"index":n}`
//! - `POST /api/input` `{"type":"pointer-motion",...}` (疑似入力・テスト用)
//! - `POST /api/hit-test` `{"x":n,"y":n}` → 最前面の窓/Mark
//! - `GET /api/ime` → IME (text-input-v3 / input-method-v2) の状態
//! - `GET /api/accessibility` → scene の AccessKit semantics snapshot (read-only)
//! - `GET /api/layers` → wlr-layer-shell 面の一覧 (namespace/レイヤー/矩形)
//! - `GET /events` → Server-Sent Events (window-opened/closed等)
//! - `GET /ui/<path>` → アクティブなテンプレートの `ui/` と `_shared/` の静的配信
//!
//! ## セキュリティ (P0)
//! - **unix socket** (`$XDG_RUNTIME_DIR/misty-bridge.sock`, 0600) を既定で開く。
//!   親ディレクトリが本人専用 (0700相当) なら同一ユーザ接続をトークン省略で信頼する。
//!   共有ディレクトリを指定した場合はトークン必須になる。
//! - **TCP** (`127.0.0.1:3939`) も開くが、**`/api/*` と `/events` はトークン必須**
//!   (読み取りも含む。他ユーザがloopbackから窓情報を読むのを防ぐ)。
//!   トークンは `MISTY_BRIDGE_TOKEN` か、無ければ起動時に自動生成し
//!   `$XDG_RUNTIME_DIR/misty-bridge-token` (0600) へ書く。
//!   読み取り系GETはCookie (`misty_token`) も許容する (SSEのEventSource用)。
//!   `/ui/<path>` の静的配信はトークン不要。
//! - トークンを生成できない場合 (乱数源異常) はTCPを起動しない (fail closed)。
//! - `MISTY_BRIDGE_INSECURE=1` で従来通りトークン不要 (開発専用)。
//! - Originは**完全一致** (scheme://loopback[:port]) のみ許可し、外部サイトからの
//!   CSRF/DNSリバインドを拒否する。
//! - 状態変更系は認証後にレート制限し、監査ログ (AUDIT) を残す。
//!
//! 依存なし (stdのみ)。compositorとはstaticブリッジ経由で疎通するため
//! MistyStateを一切触らない。

use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::net::{UnixListener, UnixStream},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use super::js::{self, JsRequest};

const DEFAULT_PORT: u16 = 3939;
/// リクエスト行・ヘッダ1行の上限。
const MAX_HEADER_LINE: usize = 8 * 1024;
/// ヘッダ合計の上限。
const MAX_HEADER_TOTAL: usize = 64 * 1024;
/// リクエストボディの上限。
const MAX_BODY: usize = 1 << 20;
/// SSE同時接続の上限 (通常のHTTP接続枠を食い潰さないため)。
const MAX_SSE: usize = 16;
/// bridgeの接続処理に使うワーカー数。
///
/// 接続ごとにOSスレッドを作ると、接続数に比例してスレッド数が増える
/// (1接続 = 1スレッド、既定スタック8MB)。固定数のワーカーがキューから
/// 接続を取り出して処理する。
const BRIDGE_WORKERS: usize = 8;
/// 同時接続数の上限 (DoS対策)。キュー待ちの接続も数に含める。
const MAX_BRIDGE_CONNECTIONS: usize = 64;

/// 現在のSSE接続数。
static SSE_ACTIVE: AtomicUsize = AtomicUsize::new(0);

/// 接続の種別を抽象化 (TCP/Unixで共通処理する)。
trait BridgeIo: Read + Write + Send {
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

/// ワーカープoolのキューにはdynで持つ (TCP/Unixを同じ型に寄せる)。
impl BridgeIo for Box<dyn BridgeIo + Send> {
    fn set_io_timeouts(&self) {
        (**self).set_io_timeouts();
    }
    fn peer(&self) -> String {
        (**self).peer()
    }
}

/// 認証モード。`Insecure` は MISTY_BRIDGE_INSECURE=1 の明示的な開発用。
/// `Unavailable` はトークンを生成できなかった状態 (TCP/unixを起動しない)。
enum AuthMode {
    Insecure,
    Required(String),
    Unavailable,
}

/// 全接続で共有するブリッジ設定。
struct BridgeCtx {
    auth: AuthMode,
    /// unix socket の親ディレクトリが本人専用 (0700相当) ならunix接続を信頼する。
    unix_trusted: bool,
    rate: Mutex<RateLimiter>,
}

impl BridgeCtx {
    /// 提示トークンが有効か。`via_unix` かつ信頼できるディレクトリなら省略可。
    fn authorized(&self, req: &Request, via_unix: bool) -> bool {
        // 本人専用ディレクトリのunix socketはファイル権限で認証済みとみなす。
        if via_unix && self.unix_trusted {
            return true;
        }
        match &self.auth {
            AuthMode::Insecure => true,
            AuthMode::Unavailable => false,
            AuthMode::Required(token) => {
                // 読み取り系GETのみCookieも許容する (SSEはEventSourceがヘッダを付けられない)。
                let presented = req.presented_token().or_else(|| {
                    if req.method == "GET" {
                        req.cookie_token()
                    } else {
                        None
                    }
                });
                presented.map(|p| token_eq(p, token)).unwrap_or(false)
            }
        }
    }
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

/// peer (接続元) ごとのレート制限。1つのpeerの暴走が他を巻き込まない。
#[derive(Default)]
struct RateLimiter {
    buckets: HashMap<String, RateLimit>,
}

impl RateLimiter {
    fn new() -> Self {
        Self {
            buckets: HashMap::new(),
        }
    }

    fn allow(&mut self, peer: &str) -> bool {
        // 使われていないバケットを掃除してメモリ増加を防ぐ。
        let now = Instant::now();
        self.buckets
            .retain(|_, b| now.duration_since(b.window) < Duration::from_secs(60));
        let bucket = self
            .buckets
            .entry(peer.to_string())
            .or_insert_with(RateLimit::new);
        bucket.allow()
    }
}

pub fn start() {
    let auth = resolve_token();
    let maybe_unix = unix_socket_path();
    let unix_trusted = maybe_unix
        .as_deref()
        .map(unix_path_trusted)
        .unwrap_or(false);
    if maybe_unix.is_some() && !unix_trusted {
        tracing::warn!(
            "bridge unix socket directory is not private; token required for unix connections"
        );
    }
    if eval_allowed() {
        tracing::warn!(
            "/api/eval is enabled (MISTY_ALLOW_EVAL=1): arbitrary JS can run on the main loop"
        );
    }
    let tcp_allowed = !matches!(auth, AuthMode::Unavailable);
    let ctx = Arc::new(BridgeCtx {
        auth,
        unix_trusted,
        rate: Mutex::new(RateLimiter::new()),
    });
    // 接続処理は固定数のワーカーで行う (接続ごとにスレッドを作らない)。
    let queue = spawn_worker_pool(BRIDGE_WORKERS, ctx.clone());

    // unix socket (本人専用ディレクトリならファイル権限で認証)
    if let Some(path) = maybe_unix {
        // トークンが無く、unixも信頼できないなら認証不能なので起動しない。
        if !tcp_allowed && !unix_trusted {
            tracing::error!("bridge unix disabled: no auth token and directory is not private");
        } else {
            match bind_unix_listener(&path) {
                Ok(listener) => {
                    {
                        use std::os::unix::fs::PermissionsExt;
                        let _ =
                            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
                    }
                    tracing::info!("bridge listening on unix:{}", path.display());
                    let queue = queue.clone();
                    std::thread::spawn(move || {
                        let active = Arc::new(std::sync::atomic::AtomicUsize::new(0));
                        for stream in listener.incoming().filter_map(|s| s.ok()) {
                            if active.load(std::sync::atomic::Ordering::SeqCst)
                                >= MAX_BRIDGE_CONNECTIONS
                            {
                                drop(stream);
                                continue;
                            }
                            active.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            let guard = ActiveGuard(active.clone());
                            let job = ConnJob {
                                stream: Box::new(stream),
                                via_unix: true,
                                guard,
                            };
                            queue.push(job);
                        }
                    });
                }
                Err(e) => tracing::warn!("bridge unix socket disabled: {e}"),
            }
        }
    }

    // TCP (loopbackのみ)。トークン生成不能時は起動しない (fail closed)。
    if !tcp_allowed {
        tracing::error!("bridge TCP disabled: failed to generate an auth token");
        return;
    }
    let port: u16 = std::env::var("MISTY_BRIDGE_PORT")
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
            // 簡易DoS対策: 同時接続上限を超えたら受け付けず閉じる
            if active.load(std::sync::atomic::Ordering::SeqCst) >= MAX_BRIDGE_CONNECTIONS {
                tracing::warn!("bridge busy, dropping connection (limit {MAX_BRIDGE_CONNECTIONS})");
                drop(stream);
                continue;
            }
            active.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let guard = ActiveGuard(active.clone());
            let job = ConnJob {
                stream: Box::new(stream),
                via_unix: false,
                guard,
            };
            queue.push(job);
        }
    });
}

/// 同時接続数カウンタ。接続の処理が終わったら自動で減算する。
struct ActiveGuard(Arc<AtomicUsize>);

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// ワーカープールへ渡す接続。
struct ConnJob {
    stream: Box<dyn BridgeIo + Send>,
    via_unix: bool,
    /// 保持している間だけ接続数を数える (Drop で減算)。
    #[allow(dead_code)]
    guard: ActiveGuard,
}

/// 接続待ちキュー (Mutex + Condvar)。
///
/// `std::sync::mpsc::Receiver` は Sync ではないので Condvar で自前実装する。
/// 外部から push し、ワーカーが pop する。
struct ConnQueue {
    inner: Mutex<std::collections::VecDeque<ConnJob>>,
    ready: std::sync::Condvar,
}

impl ConnQueue {
    fn new() -> Self {
        Self {
            inner: Mutex::new(std::collections::VecDeque::new()),
            ready: std::sync::Condvar::new(),
        }
    }

    /// 接続をキューに積む。
    fn push(&self, job: ConnJob) {
        let mut q = self.inner.lock().unwrap();
        q.push_back(job);
        self.ready.notify_one();
    }

    /// 次の接続を取り出す (待ち 直到 接続が来るまでブロック)。
    fn pop(&self) -> Option<ConnJob> {
        let mut q = self.inner.lock().unwrap();
        loop {
            if let Some(job) = q.pop_front() {
                return Some(job);
            }
            q = self.ready.wait(q).unwrap();
        }
    }
}

/// 接続処理用のワーカープールを起動してキューを返す。
///
/// 接続ごとにOSスレッドを作ると、接続数に比例してスレッド数が増える。
/// 固定数のワーカーがキューから接続を取り出して処理する。
fn spawn_worker_pool(workers: usize, ctx: Arc<BridgeCtx>) -> Arc<ConnQueue> {
    let queue = Arc::new(ConnQueue::new());
    for _ in 0..workers.max(1) {
        let queue = queue.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            while let Some(job) = queue.pop() {
                handle_stream(job.stream, ctx.clone(), job.via_unix);
            }
        });
    }
    tracing::info!("bridge worker pool: {workers} worker(s)");
    queue
}

/// unix socketの親ディレクトリが本人専用か (所有者一致 かつ group/other権限なし)。
/// これを満たすディレクトリ (通常 XDG_RUNTIME_DIR=0700) ではunix接続を信頼する。
fn unix_path_trusted(path: &std::path::Path) -> bool {
    let Some(dir) = path.parent() else {
        return false;
    };
    let Ok(meta) = std::fs::metadata(dir) else {
        return false;
    };
    use std::os::unix::fs::MetadataExt;
    let euid = unsafe { libc::geteuid() };
    meta.is_dir() && meta.uid() == euid && meta.mode() & 0o077 == 0
}

fn unix_socket_path() -> Option<std::path::PathBuf> {
    if let Ok(p) = std::env::var("MISTY_BRIDGE_SOCK") {
        if !p.is_empty() {
            return Some(std::path::PathBuf::from(p));
        }
    }
    let dir = std::env::var("XDG_RUNTIME_DIR").ok()?;
    if dir.is_empty() {
        return None;
    }
    Some(std::path::Path::new(&dir).join("misty-bridge.sock"))
}

/// staleなunix socketのみ除去してbindする。稼働中インスタンスのsocketや
/// 通常ファイルは壊さない (通常ファイルはbind失敗として報告する)。
fn bind_unix_listener(path: &std::path::Path) -> std::io::Result<UnixListener> {
    match UnixListener::bind(path) {
        Ok(listener) => Ok(listener),
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            use std::os::unix::fs::FileTypeExt;
            // 接続拒否 (ECONNREFUSED) のときだけstaleと判定する。
            // backlog満杯など一時的な失敗で稼働中socketを消さない。
            let refused = matches!(
                UnixStream::connect(path),
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused
            );
            let stale = std::fs::symlink_metadata(path)
                .map(|m| m.file_type().is_socket())
                .unwrap_or(false)
                && refused;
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
/// 1. `MISTY_BRIDGE_INSECURE=1` → Insecure (認証無効・開発用)
/// 2. `MISTY_BRIDGE_TOKEN` → その値
/// 3. 自動生成した乱数トークン (ファイルへ書く)
/// 4. 乱数源が使えなければ Unavailable (TCPを起動しない)
fn resolve_token() -> AuthMode {
    if std::env::var("MISTY_BRIDGE_INSECURE")
        .map(|v| v == "1")
        .unwrap_or(false)
    {
        tracing::warn!("bridge token auth DISABLED (MISTY_BRIDGE_INSECURE=1)");
        return AuthMode::Insecure;
    }
    if let Ok(t) = std::env::var("MISTY_BRIDGE_TOKEN") {
        if !t.is_empty() {
            tracing::info!("bridge token auth enabled (MISTY_BRIDGE_TOKEN)");
            return AuthMode::Required(t);
        }
    }
    let Some(token) = random_token() else {
        tracing::error!("bridge: cannot generate a secure token (no entropy source)");
        return AuthMode::Unavailable;
    };
    if let Some(dir) = std::env::var("XDG_RUNTIME_DIR")
        .ok()
        .filter(|d| !d.is_empty())
    {
        let path = std::path::Path::new(&dir).join("misty-bridge-token");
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
                // 既存ファイルのパーミッションも0600へ揃える (modeはcreate時のみ有効)。
                use std::os::unix::fs::PermissionsExt;
                let _ = f.set_permissions(std::fs::Permissions::from_mode(0o600));
                tracing::info!("bridge token auth enabled (generated): {}", path.display());
            }
            Err(e) => tracing::warn!("bridge token file write failed: {e}"),
        }
    } else {
        tracing::info!("bridge token auth enabled (generated, no runtime dir)");
    }
    AuthMode::Required(token)
}

fn hex_encode(buf: &[u8]) -> String {
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

/// 32バイトのhexトークンを作る。`/dev/urandom` が使えなければ
/// `getrandom(2)` を試し、どちらも失敗したら None (呼び出し側でfail closed)。
fn random_token() -> Option<String> {
    let mut buf = [0u8; 32];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        if f.read_exact(&mut buf).is_ok() {
            return Some(hex_encode(&buf));
        }
    }
    let mut filled = 0usize;
    while filled < buf.len() {
        // SAFETY: 有効な可変スライスへのポインタと残り長を渡す。
        let n = unsafe {
            libc::getrandom(
                buf[filled..].as_mut_ptr() as *mut libc::c_void,
                buf.len() - filled,
                0,
            )
        };
        if n <= 0 {
            return None;
        }
        filled += n as usize;
    }
    Some(hex_encode(&buf))
}

struct Request {
    method: String,
    path: String,
    body: Vec<u8>,
    headers: std::collections::HashMap<String, String>,
}

impl Request {
    /// リクエストが提示するトークン (ヘッダのみ。クエリはログ等へ漏れるため不可)。
    fn presented_token(&self) -> Option<&str> {
        if let Some(v) = self.headers.get("authorization") {
            if let Some(t) = v.strip_prefix("Bearer ") {
                return Some(t.trim());
            }
        }
        if let Some(v) = self.headers.get("x-misty-token") {
            return Some(v.trim());
        }
        None
    }

    /// Cookie `misty_token=...` からトークンを取る。EventSourceはヘッダを
    /// 付けられないためSSE用に必要。トークンはhexなのでデコード不要。
    fn cookie_token(&self) -> Option<&str> {
        let cookies = self.headers.get("cookie")?;
        cookies.split(';').find_map(|part| {
            let (k, v) = part.split_once('=')?;
            (k.trim() == "misty_token").then(|| v.trim())
        })
    }
}

enum RequestError {
    /// 解析不能・上限超過。
    BadRequest,
    /// Content-Lengthが大きすぎる。
    TooLarge,
}

/// 1行だけ上限付きで読む。改行が見つからない/長すぎる場合はNone。
fn read_line_limited<R: BufRead>(reader: &mut R, out: &mut String) -> Option<()> {
    let mut buf = Vec::new();
    let n = reader
        .by_ref()
        .take((MAX_HEADER_LINE + 1) as u64)
        .read_until(b'\n', &mut buf)
        .ok()?;
    if n == 0 || buf.len() > MAX_HEADER_LINE || buf.last() != Some(&b'\n') {
        return None;
    }
    *out = String::from_utf8(buf).ok()?;
    Some(())
}

fn read_request<S: Read>(stream: &mut S) -> Result<Request, RequestError> {
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    read_line_limited(&mut reader, &mut request_line).ok_or(RequestError::BadRequest)?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().ok_or(RequestError::BadRequest)?.to_string();
    let raw_path = parts.next().ok_or(RequestError::BadRequest)?.to_string();
    // クエリは使用しない (?token= は廃止。ヘッダのみ)。
    let path = raw_path
        .split_once('?')
        .map(|(p, _)| p.to_string())
        .unwrap_or(raw_path);
    let mut content_length = 0usize;
    let mut header_total = request_line.len();
    let mut headers = std::collections::HashMap::new();
    loop {
        let mut line = String::new();
        read_line_limited(&mut reader, &mut line).ok_or(RequestError::BadRequest)?;
        header_total += line.len();
        if header_total > MAX_HEADER_TOTAL {
            return Err(RequestError::BadRequest);
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            if key == "content-length" {
                let n = v
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| RequestError::BadRequest)?;
                if n > MAX_BODY {
                    return Err(RequestError::TooLarge);
                }
                content_length = n;
            }
            headers.insert(key, v.trim().to_string());
        }
    }
    let mut body = vec![0u8; content_length];
    if !body.is_empty() {
        reader
            .read_exact(&mut body)
            .map_err(|_| RequestError::BadRequest)?;
    }
    Ok(Request {
        method,
        path,
        body,
        headers,
    })
}

/// トークンを定数時間で比較する (長さの差だけは漏れる)。
fn token_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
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

/// 状態変更系 (POST) か。
fn is_mutation(method: &str, path: &str) -> bool {
    method == "POST" && path.starts_with("/api/")
}

/// トークン認証が必要なパスか。`/api/*` と `/events` は読み取りも含めて認証する
/// (loopbackは他ユーザからも到達できるため、窓情報の漏えいを防ぐ)。
/// `/ui/*` の静的配信は認証不要。OPTIONS (preflight) も通す。
fn needs_auth(method: &str, path: &str) -> bool {
    if method == "OPTIONS" {
        return false;
    }
    path.starts_with("/api/") || path == "/events"
}

fn respond_with_cors<W: Write>(
    stream: &mut W,
    status: &str,
    content_type: &str,
    body: &[u8],
    cors_origin: Option<&str>,
) {
    let mut header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nAccess-Control-Allow-Methods: GET, POST, DELETE, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type, Authorization, X-Misty-Token\r\nVary: Origin\r\nConnection: close\r\n",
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

/// `/ui/*` の静的成果物。テンプレート再ビルド後に古い asset を掴まないよう
/// no-cache とし、MIME 推測を抑止する。
fn respond_ui<W: Write>(stream: &mut W, status: &str, content_type: &str, body: &[u8]) {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-cache\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(body);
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

/// `/api/eval` の可否。明示的に `MISTY_ALLOW_EVAL=1` のときのみ。
///
/// 任意JSをメインループ上で実行できるため、ビルド種別に関わらず既定で無効。
/// 開発時は `MISTY_ALLOW_EVAL=1 cargo run` のように明示的に有効化する。
pub(crate) fn eval_allowed() -> bool {
    std::env::var("MISTY_ALLOW_EVAL")
        .map(|v| v == "1")
        .unwrap_or(false)
}

fn body_json(body: &[u8]) -> serde_json::Value {
    serde_json::from_slice(body).unwrap_or(serde_json::Value::Null)
}

fn mime_for(path: &str) -> &'static str {
    let path = path.to_ascii_lowercase();
    if path.ends_with(".html") || path.ends_with(".htm") {
        "text/html; charset=utf-8"
    } else if path.ends_with(".css") {
        "text/css; charset=utf-8"
    } else if path.ends_with(".js") || path.ends_with(".mjs") {
        "text/javascript; charset=utf-8"
    } else if path.ends_with(".json") || path.ends_with(".map") {
        "application/json"
    } else if path.ends_with(".wasm") {
        "application/wasm"
    } else if path.ends_with(".txt") {
        "text/plain; charset=utf-8"
    } else if path.ends_with(".svg") {
        "image/svg+xml"
    } else if path.ends_with(".png") {
        "image/png"
    } else if path.ends_with(".jpg") || path.ends_with(".jpeg") {
        "image/jpeg"
    } else if path.ends_with(".gif") {
        "image/gif"
    } else if path.ends_with(".webp") {
        "image/webp"
    } else if path.ends_with(".avif") {
        "image/avif"
    } else if path.ends_with(".ico") {
        "image/x-icon"
    } else if path.ends_with(".woff2") {
        "font/woff2"
    } else if path.ends_with(".woff") {
        "font/woff"
    } else if path.ends_with(".ttf") {
        "font/ttf"
    } else if path.ends_with(".otf") {
        "font/otf"
    } else if path.ends_with(".mp4") {
        "video/mp4"
    } else if path.ends_with(".webm") {
        "video/webm"
    } else if path.ends_with(".mp3") {
        "audio/mpeg"
    } else if path.ends_with(".ogg") {
        "audio/ogg"
    } else {
        "application/octet-stream"
    }
}

/// `%2e`等のエンコード回避用に最小限のpercent-decodeを行う。
/// バイト列としてデコードするため、非ASCII (UTF-8) のパスも壊さない。
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = |c: u8| (c as char).to_digit(16).map(|v| v as u8);
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `/ui/<path>` を配信するベース候補を優先順で返す。
/// アクティブテンプレートの `ui/`、各探索ルートの `_shared/`、旧 `./samples`。
fn ui_roots() -> Vec<std::path::PathBuf> {
    crate::js::ui_search_roots()
}

fn serve_ui<W: Write>(stream: &mut W, path: &str) {
    let rel = path.strip_prefix("/ui/").unwrap_or("");
    let rel = percent_decode(rel);
    // パストラバーサル防止: 空・絶対・親参照・バックスラッシュを拒否し、
    // 最後にcanonicalizeで許可ルート配下かを検証する。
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
    for base in ui_roots() {
        let Ok(base) = base.canonicalize() else {
            continue;
        };
        let Ok(canonical) = base.join(&rel).canonicalize() else {
            continue;
        };
        if !canonical.starts_with(&base) || !canonical.is_file() {
            continue;
        }
        if let Ok(data) = std::fs::read(&canonical) {
            respond_ui(stream, "200 OK", mime_for(&rel), &data);
            return;
        }
    }
    respond(stream, "404 Not Found", "text/plain", b"not found");
}

struct SseGuard;

impl Drop for SseGuard {
    fn drop(&mut self) {
        SSE_ACTIVE.fetch_sub(1, Ordering::SeqCst);
    }
}

/// SSEの接続枠を確保する。上限を超えていれば `None`。
///
/// SSEは接続を保持し続けるため、通常のHTTP接続枠を食い潰さないよう
/// 別上限を設ける。枠の確保は専用スレッドを立ち上げる前に行い、
/// 上限超過の接続でスレッドを作らないようにする。
fn reserve_sse() -> Option<SseGuard> {
    if SSE_ACTIVE.fetch_add(1, Ordering::SeqCst) >= MAX_SSE {
        SSE_ACTIVE.fetch_sub(1, Ordering::SeqCst);
        return None;
    }
    Some(SseGuard)
}

/// SSEのイベントを流し始める (枠は `reserve_sse` で確保済み)。
fn serve_sse<W: Write>(stream: &mut W, cors_origin: Option<&str>, guard: SseGuard) {
    let _guard = guard;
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

fn handle_stream<S: BridgeIo + 'static>(mut stream: S, ctx: Arc<BridgeCtx>, via_unix: bool) {
    stream.set_io_timeouts();
    let peer = stream.peer();
    let req = match read_request(&mut stream) {
        Ok(req) => req,
        Err(RequestError::TooLarge) => {
            respond_with_cors(
                &mut stream,
                "413 Payload Too Large",
                "application/json",
                br#"{"ok":false,"error":"body too large"}"#,
                None,
            );
            return;
        }
        Err(RequestError::BadRequest) => return,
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

    // 認証を先に行う (未認証トラフィックにレート制限枠を消費させない)。
    if needs_auth(&req.method, &req.path) && !ctx.authorized(&req, via_unix) {
        tracing::warn!(
            "bridge forbidden (auth): {} {} from {peer}",
            req.method,
            req.path
        );
        forbidden(&mut stream, cors.as_deref());
        return;
    }

    let mutation = is_mutation(&req.method, &req.path);
    if mutation {
        // レート制限 (認証通過後のみ)
        let allowed = ctx.rate.lock().map(|mut r| r.allow(&peer)).unwrap_or(false);
        if !allowed {
            tracing::warn!(
                "bridge rate limited: {} {} from {peer}",
                req.method,
                req.path
            );
            too_many(&mut stream, cors.as_deref());
            return;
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

    // SSE は接続を保持し続けるため、ワーカーを占有し続ける。
    if req.method == "GET" && req.path == "/events" {
        let Some(guard) = reserve_sse() else {
            respond_with_cors(
                &mut stream,
                "503 Service Unavailable",
                "application/json",
                br#"{"ok":false,"error":"too many SSE clients"}"#,
                cors.as_deref(),
            );
            return;
        };
        // 専用スレッドでストリームを流す (ワーカーは次の接続へ戻る)。
        std::thread::spawn(move || {
            serve_sse(&mut stream, cors.as_deref(), guard);
            let _ = stream.flush();
        });
        return;
    }

    serve(&mut stream, &req, cors.as_deref());
    let _ = stream.flush();
}

/// u32のID/インデックスとして妥当なら返す。
fn id_arg(v: &serde_json::Value) -> Option<u32> {
    v.as_u64().and_then(|n| u32::try_from(n).ok())
}

/// 1セクションだけを `/api/config/validate` と同じ規則で検証する。
fn validate_section(section: &str, value: &serde_json::Value) -> serde_json::Value {
    crate::config::validate_section(section, value)
}

fn validation_ok(v: &serde_json::Value) -> bool {
    v.get("ok").and_then(|b| b.as_bool()).unwrap_or(false)
}

fn bad_request_json<W: Write>(stream: &mut W, cors: Option<&str>, v: &serde_json::Value) {
    let body = v.to_string();
    respond_with_cors(
        stream,
        "400 Bad Request",
        "application/json",
        body.as_bytes(),
        cors,
    );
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
        ("GET", "/api/accessibility") => respond_json(stream, cors, js::accessibility_json()),
        ("GET", "/api/templates") => respond_json(stream, cors, js::templates_json()),
        ("GET", "/api/template/state") => {
            respond_json(stream, cors, js::template_state_snapshot_json())
        }
        ("GET", "/api/layers") => respond_json(stream, cors, js::layers_json()),
        ("GET", "/api/apps") => respond_json(stream, cors, js::apps_json()),
        ("GET", "/api/theme") => respond_json(stream, cors, js::theme_json()),
        ("GET", "/api/tiles") => respond_json(stream, cors, js::tiles_json()),
        ("GET", "/api/stats/cpu") => respond_json(stream, cors, js::stats_cpu_json()),
        ("GET", "/api/stats/memory") => respond_json(stream, cors, js::stats_memory_json()),
        ("GET", "/api/stats/battery") => respond_json(stream, cors, js::stats_battery_json()),
        ("GET", "/api/stats/network") => respond_json(stream, cors, js::stats_network_json()),
        ("GET", "/api/stats/frame") => respond_json(stream, cors, js::frame_stats_json()),
        // SSE は handle_stream が専用スレッドへ移すため、ここには来ない。
        ("GET", "/events") => respond_json(
            stream,
            cors,
            r#"{"ok":false,"error":"sse handled upstream"}"#.to_string(),
        ),
        ("GET", path) if path.starts_with("/ui/") => serve_ui(stream, path),
        ("POST", "/api/spawn") => match body_json(&req.body).get("cmd").and_then(|v| v.as_str()) {
            Some(cmd) if !cmd.is_empty() => {
                js::push_request(JsRequest::Spawn(cmd.to_string()));
                ok_json(stream, cors);
            }
            _ => err_json(stream, cors),
        },
        ("POST", "/api/focus") => {
            let body = body_json(&req.body);
            match body.get("id").and_then(id_arg) {
                Some(id) => {
                    js::push_request(JsRequest::Focus(id));
                    ok_json(stream, cors);
                }
                None => err_json(stream, cors),
            }
        }
        ("POST", "/api/close") => {
            let body = body_json(&req.body);
            match body.get("id") {
                // id省略時のみアクティブ窓を閉じる。不正なidは400。
                None => {
                    js::push_request(JsRequest::CloseActive);
                    ok_json(stream, cors);
                }
                Some(v) => match id_arg(v) {
                    Some(id) => {
                        js::push_request(JsRequest::Close(id));
                        ok_json(stream, cors);
                    }
                    None => err_json(stream, cors),
                },
            }
        }
        ("POST", "/api/relayout") => {
            js::push_request(JsRequest::RequestLayout);
            ok_json(stream, cors);
        }
        ("GET", "/api/marks") => respond_json(stream, cors, js::snapshot_marks_json()),
        ("GET", "/api/debug") => respond_json(stream, cors, js::snapshot_debug_json()),
        ("GET", "/api/state") => respond_json(stream, cors, js::snapshot_state_json()),
        ("GET", "/api/config") => respond_json(stream, cors, js::snapshot_config_json()),
        ("GET", "/api/xwayland") => respond_json(stream, cors, js::snapshot_xwayland_json()),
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
                    br#"{"ok":false,"error":"eval disabled (set MISTY_ALLOW_EVAL=1)"}"#,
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
        ("POST", "/api/template/event") => {
            // 汎用 Template 制御チャネル。Template の `Misty.on("template-event")`
            // へ配送し、SSE でも同じイベントを觀測できる。
            if !js::js_runtime_ok() {
                respond_with_cors(
                    stream,
                    "503 Service Unavailable",
                    "application/json",
                    br#"{"ok":false,"error":"JS runtime disabled"}"#,
                    cors,
                );
                return;
            }
            let body = body_json(&req.body);
            let Some(name) = body
                .get("name")
                .and_then(|v| v.as_str())
                .filter(|n| !n.is_empty() && n.len() <= 128)
            else {
                bad_request_json(
                    stream,
                    cors,
                    &serde_json::json!({"ok": false, "error": "name must be 1..=128 bytes"}),
                );
                return;
            };
            let payload = body
                .get("payload")
                .cloned()
                .unwrap_or(serde_json::Value::Null);
            let payload_len = serde_json::to_string(&payload)
                .map(|s| s.len())
                .unwrap_or(usize::MAX);
            if payload_len > 256 * 1024 {
                bad_request_json(
                    stream,
                    cors,
                    &serde_json::json!({"ok": false, "error": "template payload too large"}),
                );
                return;
            }
            js::emit_template_event(name, payload);
            ok_json(stream, cors);
        }
        ("POST", "/api/input") => {
            // 疑似入力 (テスト・自動化用)。JSの `__misty_on_input` と最小WM挙動へ流す。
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
        ("POST", "/api/keybinds") => match serde_json::from_slice::<serde_json::Value>(&req.body) {
            Ok(v) => {
                let res = validate_section("keybinds", &v);
                if validation_ok(&res) {
                    js::push_request(JsRequest::Keybinds(v.to_string()));
                    ok_json(stream, cors);
                } else {
                    bad_request_json(stream, cors, &res);
                }
            }
            Err(_) => err_json(stream, cors),
        },
        ("POST", "/api/overlay") => {
            match body_json(&req.body).get("html").and_then(|v| v.as_str()) {
                Some(html) => {
                    js::push_request(JsRequest::Overlay(html.to_string()));
                    ok_json(stream, cors);
                }
                _ => err_json(stream, cors),
            }
        }
        ("POST", "/api/overlay-for") => {
            // 出力専用オーバーレイ (`Misty.setOverlayFor` 相当)。
            // html が空文字ならその出力の専用を解除する。
            let v = body_json(&req.body);
            match (
                v.get("output").and_then(|v| v.as_str()),
                v.get("html").and_then(|v| v.as_str()),
            ) {
                (Some(output), Some(html)) => {
                    js::push_request(JsRequest::OverlayFor(output.to_string(), html.to_string()));
                    ok_json(stream, cors);
                }
                _ => err_json(stream, cors),
            }
        }
        ("POST", "/api/theme") => {
            // 共有テーマの patch (`Misty.theme.set` 相当)。
            // body は patch そのもの (オブジェクト)。
            match serde_json::from_slice::<serde_json::Value>(&req.body) {
                Ok(v) if v.is_object() => {
                    js::push_request(JsRequest::Theme(v.to_string()));
                    ok_json(stream, cors);
                }
                _ => err_json(stream, cors),
            }
        }
        ("POST", "/api/theme-for") => {
            // 出力別テーマの patch (`Misty.theme.setFor` 相当)。
            let v = body_json(&req.body);
            match (
                v.get("output").and_then(|v| v.as_str()),
                v.get("theme").filter(|v| v.is_object()),
            ) {
                (Some(output), Some(theme)) => {
                    js::push_request(JsRequest::ThemeFor(output.to_string(), theme.to_string()));
                    ok_json(stream, cors);
                }
                _ => err_json(stream, cors),
            }
        }
        ("POST", "/api/tile") => {
            // 共有タイルの定義 (`Misty.setTile` 相当)。
            // body は {id, spec}。spec は null で削除。
            let v = body_json(&req.body);
            match (
                v.get("id").and_then(|v| v.as_str()),
                v.get("spec").filter(|s| s.is_object() || s.is_null()),
            ) {
                (Some(id), Some(spec)) if !id.is_empty() => {
                    js::push_request(JsRequest::Tile(id.to_string(), spec.to_string()));
                    ok_json(stream, cors);
                }
                _ => err_json(stream, cors),
            }
        }
        ("POST", "/api/tile-for") => {
            // 出力専用タイルの定義 (`Misty.setTileFor` 相当)。
            let v = body_json(&req.body);
            match (
                v.get("output").and_then(|v| v.as_str()),
                v.get("id").and_then(|v| v.as_str()),
                v.get("spec").filter(|s| s.is_object() || s.is_null()),
            ) {
                (Some(output), Some(id), Some(spec)) if !id.is_empty() => {
                    js::push_request(JsRequest::TileFor(
                        output.to_string(),
                        id.to_string(),
                        spec.to_string(),
                    ));
                    ok_json(stream, cors);
                }
                _ => err_json(stream, cors),
            }
        }
        ("POST", "/api/configure") => {
            match serde_json::from_slice::<serde_json::Value>(&req.body) {
                Ok(v) => {
                    let res = validate_section("configure", &v);
                    if validation_ok(&res) {
                        js::push_request(JsRequest::Configure(v.to_string()));
                        ok_json(stream, cors);
                    } else {
                        bad_request_json(stream, cors, &res);
                    }
                }
                Err(_) => err_json(stream, cors),
            }
        }
        ("POST", "/api/window/rules") => {
            let v = String::from_utf8_lossy(&req.body).into_owned();
            match crate::rules::parse_rules(&v) {
                Ok(_) => {
                    js::push_request(JsRequest::WindowRules(v));
                    ok_json(stream, cors);
                }
                Err(e) => bad_request_json(
                    stream,
                    cors,
                    &serde_json::json!({"ok": false, "errors": [e]}),
                ),
            }
        }
        ("POST", "/api/rules") => {
            // 外部ホスト由来の window rule を追記する (設定ルールは上書きしない)。
            let raw = String::from_utf8_lossy(&req.body).into_owned();
            let array_json = match serde_json::from_str::<serde_json::Value>(&raw) {
                Ok(serde_json::Value::Array(_)) => raw,
                Ok(serde_json::Value::Object(_)) => format!("[{raw}]"),
                _ => {
                    bad_request_json(
                        stream,
                        cors,
                        &serde_json::json!({"ok": false, "errors": ["body must be a rule object or array"]}),
                    );
                    return;
                }
            };
            match crate::rules::parse_rules(&array_json) {
                Ok(_) => {
                    js::push_request(JsRequest::AppendWindowRules(array_json));
                    ok_json(stream, cors);
                }
                Err(e) => bad_request_json(
                    stream,
                    cors,
                    &serde_json::json!({"ok": false, "errors": [e]}),
                ),
            }
        }
        ("DELETE", "/api/rules") => {
            js::push_request(JsRequest::ClearBridgeRules);
            ok_json(stream, cors);
        }
        ("POST", "/api/window/flags") => {
            match serde_json::from_slice::<serde_json::Value>(&req.body) {
                Ok(v) => {
                    let res = validate_section("windowFlags", &v);
                    if validation_ok(&res) {
                        js::push_request(JsRequest::WindowFlags(v.to_string()));
                        ok_json(stream, cors);
                    } else {
                        bad_request_json(stream, cors, &res);
                    }
                }
                Err(_) => err_json(stream, cors),
            }
        }
        ("POST", "/api/workspace") => match body_json(&req.body).get("index").and_then(id_arg) {
            Some(index) => {
                js::push_request(JsRequest::Workspace(index));
                ok_json(stream, cors);
            }
            None => err_json(stream, cors),
        },
        _ => respond_with_cors(stream, "404 Not Found", "text/plain", b"not found", cors),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        is_mutation, needs_auth, origin_is_local, percent_decode, token_eq, AuthMode, BridgeCtx,
        RateLimiter, Request,
    };
    use std::sync::Mutex;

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
    fn percent_decode_preserves_utf8() {
        // percent-encodedされたUTF-8をlossyにせず復元する
        assert_eq!(percent_decode("%E3%81%82.png"), "あ.png");
        assert_eq!(percent_decode("あ.png"), "あ.png");
        // 不正なエンコードはそのまま残す
        assert_eq!(percent_decode("%zz"), "%zz");
        assert_eq!(percent_decode("%4"), "%4");
    }

    #[test]
    fn token_compare() {
        assert!(token_eq("abc", "abc"));
        assert!(!token_eq("abc", "abd"));
        assert!(!token_eq("abc", "ab"));
        assert!(!token_eq("", "a"));
        assert!(token_eq("", ""));
    }

    #[test]
    fn token_not_taken_from_query() {
        let mut headers = std::collections::HashMap::new();
        headers.insert("host".to_string(), "127.0.0.1".to_string());
        let req = Request {
            method: "POST".into(),
            path: "/api/close".into(),
            body: vec![],
            headers,
        };
        assert!(req.presented_token().is_none());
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
    fn ui_static_assets_have_web_mime_types_and_no_cache_headers() {
        assert_eq!(super::mime_for("app.mjs"), "text/javascript; charset=utf-8");
        assert_eq!(super::mime_for("app.WASM"), "application/wasm");
        assert_eq!(super::mime_for("font.woff2"), "font/woff2");
        assert_eq!(super::mime_for("image.webp"), "image/webp");
        assert_eq!(super::mime_for("image.jpg"), "image/jpeg");
        let mut out = Vec::new();
        super::respond_ui(
            &mut out,
            "200 OK",
            super::mime_for("app.mjs"),
            b"export {};",
        );
        let response = String::from_utf8(out).expect("utf8 response");
        assert!(response.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(response.contains("Content-Type: text/javascript; charset=utf-8\r\n"));
        assert!(response.contains("Cache-Control: no-cache\r\n"));
        assert!(response.contains("X-Content-Type-Options: nosniff\r\n"));
        assert!(response.ends_with("\r\n\r\nexport {};"));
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
        r.headers.insert("x-misty-token".into(), "xyz".into());
        assert_eq!(r.presented_token(), Some("xyz"));
        let r = req_with_origin(None);
        assert_eq!(r.presented_token(), None);
    }

    #[test]
    fn needs_auth_covers_reads() {
        assert!(needs_auth("GET", "/api/windows"));
        assert!(needs_auth("GET", "/events"));
        assert!(needs_auth("POST", "/api/spawn"));
        // 静的配信とpreflightはトークン不要
        assert!(!needs_auth("GET", "/ui/taskbar/taskbar.html"));
        assert!(!needs_auth("OPTIONS", "/api/spawn"));
    }

    #[test]
    fn cookie_token_parsing() {
        let mut r = req_with_origin(None);
        r.headers
            .insert("cookie".into(), "other=1; misty_token=abc123; x=y".into());
        assert_eq!(r.cookie_token(), Some("abc123"));
        let r = req_with_origin(None);
        assert_eq!(r.cookie_token(), None);
    }

    fn ctx(auth: AuthMode, unix_trusted: bool) -> BridgeCtx {
        BridgeCtx {
            auth,
            unix_trusted,
            rate: Mutex::new(RateLimiter::new()),
        }
    }

    #[test]
    fn authorization_rules() {
        let required = || AuthMode::Required("secret".into());
        let mut r = req_with_origin(None);
        // TCP: トークン無しは拒否、正しいトークンは許可
        assert!(!ctx(required(), true).authorized(&r, false));
        r.headers.insert("x-misty-token".into(), "secret".into());
        assert!(ctx(required(), true).authorized(&r, false));
        // unix: 信頼できるディレクトリならトークン不要
        assert!(ctx(required(), true).authorized(&r, true));
        let no_token = req_with_origin(None);
        assert!(ctx(required(), true).authorized(&no_token, true));
        // unixでも共有ディレクトリならトークン必須
        assert!(!ctx(required(), false).authorized(&no_token, true));
        // INSECUREは常に許可、Unavailableはトークン経路を拒否
        assert!(ctx(AuthMode::Insecure, false).authorized(&no_token, false));
        assert!(!ctx(AuthMode::Unavailable, false).authorized(&r, false));
    }

    #[test]
    fn rate_limit_is_per_peer() {
        let mut rl = RateLimiter::new();
        // 1つのpeerが上限を使い切っても…
        for _ in 0..30 {
            assert!(rl.allow("a"));
        }
        assert!(!rl.allow("a"));
        // 別peerは影響を受けない
        assert!(rl.allow("b"));
    }

    /// 接続キューの順序 (FIFO) と、待ちandsleepからの再開。
    #[test]
    fn conn_queue_is_fifo() {
        use super::{ActiveGuard, ConnJob, ConnQueue};
        use std::sync::atomic::AtomicUsize;

        let queue = ConnQueue::new();
        let active = std::sync::Arc::new(AtomicUsize::new(0));
        for i in 0..3u8 {
            active.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            queue.push(ConnJob {
                stream: Box::new(super::tests::DummyStream),
                via_unix: false,
                guard: ActiveGuard(active.clone()),
            });
            assert_eq!(
                active.load(std::sync::atomic::Ordering::SeqCst),
                i as usize + 1
            );
        }
        for expected in [3usize, 2, 1] {
            let job = queue.pop().expect("job");
            assert_eq!(
                job.guard.0.load(std::sync::atomic::Ordering::SeqCst),
                expected
            );
            // guardをdropすると接続数が減る
            drop(job);
        }
        assert_eq!(active.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    /// テスト用のダミー接続。
    struct DummyStream;

    impl super::BridgeIo for DummyStream {
        fn set_io_timeouts(&self) {}
        fn peer(&self) -> String {
            "dummy".into()
        }
    }

    impl std::io::Read for DummyStream {
        fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
            Ok(0)
        }
    }

    impl std::io::Write for DummyStream {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
}
