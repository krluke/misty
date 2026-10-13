//! Phase 2: JSランタイム基盤 (deno_core埋め込み)。
//!
//! 方針 (基盤成功の定義):
//! - V8を同一プロセス・同一スレッドに埋め込み、起動スクリプトを実行できる
//! - JS→Rust: 同期op経由のリクエスト (spawn/windows/output/close/focus/log)
//! - Rust→JS: ウィンドウ開閉イベントの配送 + レイアウト要求への応答
//! - 非同期op・タイマ・モジュールローダはPhase 2.x以降 (要tokio駆動)
//!
//! スレッド: JsRuntimeは!Sendのため、生成・実行ともメインスレッドのみ。

use std::{
    path::PathBuf,
    sync::{LazyLock, Mutex, mpsc},
};

use deno_core::{extension, op2};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

// ---------------------------------------------------------------------------
// 共有型
// ---------------------------------------------------------------------------

/// JS→Rustへの操作リクエスト。メインループが回収して適用する。
#[derive(Debug)]
pub enum JsRequest {
    Spawn(String),
    CloseActive,
    Focus(u32),
    ReloadConfig,
    /// `Nexus.configure({...})` のJSONペイロード
    Configure(String),
    /// `Nexus.setOverlay(html)` のHTML (空=内蔵既定に戻す)
    Overlay(String),
    /// `Nexus.setKeybinds([...])` のJSON (宣言的キーバインド表)
    Keybinds(String),
}

/// JSに公開するウィンドウの幾何情報スナップショット1件。
#[derive(Debug, Clone, Serialize)]
pub struct WindowGeom {
    pub id: u32,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub active: bool,
    pub title: String,
    #[serde(rename = "appId")]
    pub app_id: String,
    pub pid: i32,
    pub cmd: String,
}

/// JSがレイアウト応答で返す配置1件。
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Placement {
    pub id: u32,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// Rust→JSのイベントとJS→Rustのリクエストを運ぶ共有ブリッジ。
/// OpStateを介さずstaticで共有する (単一スレッド運用のためMutexで十分)。
#[derive(Debug, Default)]
struct JsBridge {
    requests: Vec<JsRequest>,
    events: Vec<Value>,
    /// op_nexus_windows() が返す一覧の実体 (compositorが更新)
    window_geoms: Vec<WindowGeom>,
    /// op_nexus_output() が返す出力サイズ (compositorが更新)
    output_wh: (i32, i32),
    /// __nexus_request_layout応答の一時置き場
    layout_result: Option<String>,
    /// SSE (/events) 配信先。切断済みは次回emit時に除去。
    sse: Vec<mpsc::Sender<String>>,
}

static BRIDGE: LazyLock<Mutex<JsBridge>> = LazyLock::new(|| Mutex::new(JsBridge::default()));

fn bridge() -> std::sync::MutexGuard<'static, JsBridge> {
    BRIDGE.lock().unwrap()
}

// ---------------------------------------------------------------------------
// ops (JSから呼べるRust関数。すべて同期・即時)
// ---------------------------------------------------------------------------

#[op2(fast)]
fn op_nexus_log(#[string] msg: String) {
    tracing::info!("[js] {msg}");
}

#[op2(fast)]
fn op_nexus_spawn(#[string] cmd: String) -> bool {
    bridge().requests.push(JsRequest::Spawn(cmd));
    true
}

#[op2]
#[string]
fn op_nexus_windows() -> String {
    let geoms = bridge().window_geoms.clone();
    serde_json::to_string(&geoms).unwrap_or_else(|_| "[]".into())
}

#[op2]
#[string]
fn op_nexus_output() -> String {
    let (w, h) = bridge().output_wh;
    serde_json::to_string(&json!({ "w": w, "h": h })).unwrap_or_else(|_| "{}".into())
}

#[op2(fast)]
fn op_nexus_close_active() -> bool {
    bridge().requests.push(JsRequest::CloseActive);
    true
}

#[op2(fast)]
fn op_nexus_focus(id: u32) -> bool {
    bridge().requests.push(JsRequest::Focus(id));
    true
}

/// __nexus_request_layout (boot.js) が結果を返すためのop。
#[op2(fast)]
fn op_nexus_layout_result(#[string] json: String) {
    bridge().layout_result = Some(json);
}

/// `Nexus.configure({...})` を受け取り、そのままRust側へ渡す。
/// 解釈はcompositor側 (将来のキーと互換のため未知キーは無視)。
#[op2(fast)]
fn op_nexus_configure(#[string] json: String) -> bool {
    bridge().requests.push(JsRequest::Configure(json));
    true
}

/// 非同期タイマop。`Nexus.sleep(ms)` の実体。
/// tokioタイマで待つだけの最小実装 (setTimeout等の土台)。
/// deferred: ポーリング駆動 (pump内のrun_event_loop) で進行する。
#[op2(async(deferred), fast)]
async fn op_nexus_sleep(millis: u32) {
    tokio::time::sleep(std::time::Duration::from_millis(millis as u64)).await;
}

/// オーバーレイHTML差し替え。空文字で内蔵既定に戻す。
#[op2(fast)]
fn op_nexus_overlay_set(#[string] html: String) -> bool {
    bridge().requests.push(JsRequest::Overlay(html));
    true
}

/// `Nexus.setKeybinds([...])` を受け取り、そのままRust側へ渡す。
/// 解釈 (mods/code/action) はcompositor側。不正は警告して無視。
#[op2(fast)]
fn op_nexus_keybinds(#[string] json: String) -> bool {
    bridge().requests.push(JsRequest::Keybinds(json));
    true
}

extension!(
    nexus_ext,
    ops = [
        op_nexus_log,
        op_nexus_spawn,
        op_nexus_windows,
        op_nexus_output,
        op_nexus_close_active,
        op_nexus_focus,
        op_nexus_layout_result,
        op_nexus_configure,
        op_nexus_sleep,
        op_nexus_overlay_set,
        op_nexus_keybinds,
    ]
);

// ---------------------------------------------------------------------------
// Rust側から呼ぶブリッジ操作
// ---------------------------------------------------------------------------

pub fn request_reload() {
    bridge().requests.push(JsRequest::ReloadConfig);
}

pub fn set_snapshot(geoms: Vec<WindowGeom>, output_wh: (i32, i32)) {
    let mut b = bridge();
    b.window_geoms = geoms;
    b.output_wh = output_wh;
}

pub fn take_layout_result() -> Option<String> {
    bridge().layout_result.take()
}

pub fn emit(event: Value) {
    let text = event.to_string();
    let mut b = bridge();
    b.events.push(event);
    // SSE購読者へも配送 (切断済みは除去)
    b.sse.retain(|tx| tx.send(text.clone()).is_ok());
}

/// bridge.rs (HTTP) から使う共有操作。
pub(crate) fn push_request(req: JsRequest) {
    bridge().requests.push(req);
}

pub(crate) fn snapshot_windows_json() -> String {
    let geoms = bridge().window_geoms.clone();
    serde_json::to_string(&geoms).unwrap_or_else(|_| "[]".into())
}

pub(crate) fn snapshot_output_json() -> String {
    let (w, h) = bridge().output_wh;
    serde_json::to_string(&json!({ "w": w, "h": h })).unwrap_or_else(|_| "{}".into())
}

pub(crate) fn register_sse() -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    bridge().sse.push(tx);
    rx
}

pub fn emit_window_opened(id: u32, title: &str, app_id: &str, pid: i32, cmd: &str) {
    emit(json!({ "type": "window-opened", "id": id, "title": title, "appId": app_id, "pid": pid, "cmd": cmd }));
}

pub fn emit_window_closed(id: u32) {
    emit(json!({ "type": "window-closed", "id": id }));
}

pub fn emit_window_updated(id: u32, title: &str, app_id: &str) {
    emit(json!({ "type": "window-updated", "id": id, "title": title, "appId": app_id }));
}

// ---------------------------------------------------------------------------
// 設定ファイル
// ---------------------------------------------------------------------------

/// 組み込みデフォルト設定 (設定ファイルが無い場合に実行)。
/// 購読例のみ。レイアウト関数は定義しないためRust内蔵グリッドが使われる。
const DEFAULT_CONFIG: &str = r#"
Nexus.on("window-opened", (e) => console.log(`[nexus:js] window opened: id=${e.id}`));
Nexus.on("window-closed", (e) => console.log(`[nexus:js] window closed: id=${e.id}`));
Nexus.on("window-updated", (e) => console.log(`[nexus:js] window updated: id=${e.id} title=${e.title} appId=${e.appId}`));
"#;

/// 設定ファイルの解決順: $NEXUS_CONFIG > ./nexus.js > ~/.config/nexus/compositor.js
pub fn config_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("NEXUS_CONFIG") {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
        tracing::warn!("NEXUS_CONFIG={p:?} not found, ignoring");
    }
    let cwd = PathBuf::from("./nexus.js");
    if cwd.is_file() {
        return Some(cwd);
    }
    if let Some(home) = std::env::var_os("HOME") {
        let p = PathBuf::from(home).join(".config/nexus/compositor.js");
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn run_config_code(js: &mut NexusJs, name: &'static str, code: String) {
    // 購読の重複登録を避けるため、設定実行前にリセットする
    if js
        .exec("nexus:reset-handlers", "__nexus_reset_handlers();".to_string())
        .is_err()
    {
        return;
    }
    match js.exec(name, code) {
        Ok(()) => tracing::info!("JS config loaded ({name})"),
        Err(e) => tracing::warn!("JS config failed ({name}): {e:?}"),
    }
}

// ---------------------------------------------------------------------------
// ランタイム所有者
// ---------------------------------------------------------------------------

pub struct NexusJs {
    runtime: Option<deno_core::JsRuntime>,
    /// 非同期op駆動用。current-threadのみ (メインスレッド専用)。
    tokio_rt: Option<tokio::runtime::Runtime>,
}

impl NexusJs {
    pub fn new() -> Self {
        let disabled = Self {
            runtime: None,
            tokio_rt: None,
        };
        let tokio_rt = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(rt) => rt,
            Err(e) => {
                tracing::warn!("tokio runtime unavailable, JS async disabled: {e}");
                return disabled;
            }
        };
        let runtime = deno_core::JsRuntime::new(deno_core::RuntimeOptions {
            extensions: vec![nexus_ext::init()],
            ..Default::default()
        });
        let mut this = Self {
            runtime: Some(runtime),
            tokio_rt: Some(tokio_rt),
        };

        let boot = include_str!("boot.js").to_string();
        match this.exec("nexus:boot", boot) {
            Ok(()) => {
                tracing::info!("JS runtime booted (deno_core, async enabled)");
                this.load_config_file();
                // 往復テスト用: NEXUS_JS_TEST=1 のときJSからfootを起動する
                if std::env::var_os("NEXUS_JS_TEST").is_some() {
                    let test = r#"
                        (async () => {
                            await Nexus.sleep(150);
                            Nexus.spawn("foot");
                            console.log("[nexus:js] test spawn requested (after sleep)");
                        })();
                    "#
                    .to_string();
                    if let Err(e) = this.exec("nexus:test", test) {
                        tracing::warn!("JS test script failed: {e:?}");
                    }
                }
                this
            }
            Err(e) => {
                tracing::warn!("JS boot failed, continuing without JS: {e:?}");
                disabled
            }
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.runtime.is_some()
    }

    /// スクリプト実行の唯一の窓口。必ずtokioリアクタ内で実行する。
    /// (deno_core 0.412のopドライバはasync opを呼び出し時に即時pollするため、
    ///  リアクタ無しではop_nexus_sleep等のfuture生成時にpanicする)
    fn exec(&mut self, name: &'static str, code: String) -> anyhow::Result<()> {
        let run = |runtime: &mut deno_core::JsRuntime| {
            runtime
                .execute_script(name, code)
                .map(|_| ())
                .map_err(|e| anyhow::anyhow!("{e:?}"))
        };
        match (self.runtime.as_mut(), self.tokio_rt.as_ref()) {
            (Some(runtime), Some(rt)) => rt.block_on(async { run(runtime) }),
            (Some(runtime), None) => run(runtime),
            (None, _) => Err(anyhow::anyhow!("JS runtime disabled")),
        }
    }

    /// 設定ファイルを(再)読み込みする。
    pub fn load_config_file(&mut self) {
        if self.runtime.is_none() {
            return;
        }
        match config_path() {
            Some(path) => match std::fs::read_to_string(&path) {
                Ok(code) => run_config_code(self, "nexus:config", code),
                Err(e) => tracing::warn!("JS config read failed ({path:?}): {e}"),
            },
            None => {
                tracing::info!("no JS config file, using built-in default");
                run_config_code(self, "nexus:default-config", DEFAULT_CONFIG.to_string());
            }
        }
    }

    pub fn reload_config(&mut self) {
        tracing::info!("reloading JS config");
        self.load_config_file();
    }

    /// JSのレイアウト関数に配置計算を依頼する。
    /// 設定が未定義・失敗時はNone (呼び出し側がRustグリッドにフォールバック)。
    pub fn request_layout(&mut self, windows_json: &str, output_json: &str) -> Option<String> {
        self.runtime.as_ref()?;
        // 前回の残骸を捨てる
        take_layout_result();
        let code = format!("__nexus_request_layout({windows_json},{output_json});");
        if let Err(e) = self.exec("nexus:layout", code) {
            tracing::warn!("JS layout call failed: {e:?}");
            return None;
        }
        take_layout_result()
    }

    /// メインループから毎イテレーション呼ぶ。
    /// - JS→Rustリクエストを適用 (呼び出し側がcompositor操作を行う)
    /// - Rust→JSイベントを配送
    /// - 非同期op (タイマ等) を最大2msの予算で駆動する
    pub fn pump(&mut self, apply: impl FnOnce(Vec<JsRequest>)) {
        if self.runtime.is_none() {
            return;
        }
        // 1. JS→Rust (リロードはランタイム所有者が直接処理する)
        let requests = std::mem::take(&mut bridge().requests);
        let mut reload = false;
        let rest: Vec<JsRequest> = requests
            .into_iter()
            .filter(|r| {
                if matches!(r, JsRequest::ReloadConfig) {
                    reload = true;
                    false
                } else {
                    true
                }
            })
            .collect();
        if reload {
            self.reload_config();
        }
        if !rest.is_empty() {
            apply(rest);
        }
        // 2. Rust→JS
        let events = std::mem::take(&mut bridge().events);
        if !events.is_empty() {
            let payload = serde_json::to_string(&events).unwrap_or_else(|_| "[]".into());
            let code = format!("__nexus_dispatch({payload});");
            if let Err(e) = self.exec("nexus:dispatch", code) {
                tracing::warn!("JS dispatch failed: {e:?}");
            }
        }
        // 3. 非同期駆動: 保留中のPromise/タイマを進める。
        // 完了待ちではなく予算付きポーリングのため、compositorを止めない。
        if let (Some(runtime), Some(rt)) = (self.runtime.as_mut(), self.tokio_rt.as_ref()) {
            rt.block_on(async {
                let _ = tokio::time::timeout(
                    std::time::Duration::from_millis(2),
                    runtime.run_event_loop(Default::default()),
                )
                .await;
            });
        }
    }
}
