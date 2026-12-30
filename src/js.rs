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
    collections::{HashMap, VecDeque},
    hash::{Hash, Hasher},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, LazyLock, Mutex,
    },
    time::{Duration, Instant},
};

use deno_core::{extension, op2};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

// ---------------------------------------------------------------------------
// 共有型
// ---------------------------------------------------------------------------

/// JS→Rustへの操作リクエスト。メインループが回収して適用する。
#[derive(Debug)]
pub enum JsRequest {
    Spawn(String),
    /// アプリID指定起動 (apps.launch用。解決は適用時に行う)
    Launch(String),
    CloseActive,
    Focus(u32),
    /// 全窓のフォーカスを解除 (`Misty.blur()`)
    Blur,
    ReloadConfig,
    /// JSからの再レイアウト要求 (`Misty.relayout()`)
    RequestLayout,
    /// 注釈/ホットスポット表 (`Misty.setMarks([...])` のJSON)
    Marks(String),
    /// `Misty.configure({...})` のJSONペイロード
    Configure(String),
    /// `Misty.setOverlay(html)` のHTML (空=内蔵既定に戻す)
    Overlay(String),
    /// `Misty.setOverlayFor(outputName, html)` — 出力専用オーバーレイ
    OverlayFor(String, String),
    /// `Misty.setLayer(id, spec)` のlayer定義 (JSON)。
    /// `spec` は空文字/"null" でlayer削除。
    Layer(String, String),
    /// `Misty.setLayerFor(outputName, id, spec)` の出力専用layer定義 (JSON)。
    /// `spec` は空文字/"null" で出力専用定義を削除 (globalへ戻る)。
    LayerFor(String, String, String),
    /// `Misty.setTile(id, spec)` のタイル定義 (JSON)。
    /// `spec` は空文字/"null" でタイル削除。
    Tile(String, String),
    /// `Misty.setTileFor(outputName, id, spec)` の出力専用タイル定義 (JSON)。
    /// `spec` は空文字/"null" で出力専用定義を削除 (globalへ戻る)。
    TileFor(String, String, String),
    /// `Misty.setTheme(patch)` のテーマ patch (JSON)。
    Theme(String),
    /// `Misty.setThemeFor(output, patch)` の出力別テーマ patch (JSON)。
    ThemeFor(String, String),
    /// `Misty.dom.*` のDOM変更要求 (JSON: {op,selector,...})。
    /// 適用結果 (セレクタ一致/変化あり) を reply へ返す。
    Dom(String, tokio::sync::oneshot::Sender<bool>),
    /// `Misty.setKeybinds([...])` のJSON (宣言的キーバインド表)
    Keybinds(String),
    /// `Misty.timeline({...})` のJSON (アニメーションtimeline宣言)
    Timeline(String),
    /// `Misty.cancelTimeline(id)` のtimeline ID
    CancelTimeline(String),
    /// `Misty.setInputPolicy({...})` のJSON (click-to-focus等の入力ポリシー)
    InputPolicy(String),
    /// `Misty.setInputCapture({...})` のJSON (生入力フック/グラブ)
    InputCapture(String),
    /// `Misty.setWindowRules([...])` のJSON (宣言的ウィンドウルール)
    WindowRules(String),
    /// `POST /api/rules` — 外部ホストが登録するウィンドウルールを追記する。
    AppendWindowRules(String),
    /// `DELETE /api/rules` — 外部ホスト由来のウィンドウルールを解除する。
    ClearBridgeRules,
    /// `/api/input` からの疑似入力イベント (テスト・自動化用)
    SyntheticInput(String),
    /// `Misty.setWindowFlags({...})` / `/api/window/flags` のJSON
    WindowFlags(String),
    /// `Misty.setWorkspace(n)` / `/api/workspace`
    Workspace(u32),
    /// 設定リロード時にRust側の設定由来状態を初期化する内部通知
    ResetAppliedState,
    /// デバッグ用式評価 (`/api/eval`)。結果はreplyへ返す。
    Eval(String, mpsc::Sender<Result<String, String>>),
    /// 指定IDの窓を閉じる (`Misty.close(id)`)
    Close(u32),
    /// 開発用インスペクタ HUD の表示切替 (`Misty.setInspect`)
    Inspect(bool),
    /// `Misty.publishTemplateState(state)` のJSON (Template 状態の公開)
    TemplateState(String),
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
    /// XWayland (X11) の窓かどうか。
    #[serde(default)]
    pub x11: bool,
    #[serde(default)]
    pub maximized: bool,
    #[serde(default)]
    pub fullscreen: bool,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub output: String,
    /// ポインタがその窓上にあるか (装飾 scene の hover 連動と同じ状態)。
    ///
    /// `__misty_on_decoration` に渡す窓JSONには既に `hovered` が含まれるが、
    /// `Misty.windows()` / `GET /api/windows` からは観測できなかった。
    /// hover 連動を自動検証できるよう、ここでも公開する。
    #[serde(default)]
    pub hovered: bool,
    /// ネイティブ最小化 (`Misty.setWindowFlags({minimized})`)
    #[serde(default)]
    pub minimized: bool,
    /// 常に前面 (`Misty.setWindowFlags({alwaysOnTop})`)
    #[serde(rename = "alwaysOnTop", default)]
    pub always_on_top: bool,
    /// 所属ワークスペース (null=全WS)
    #[serde(default)]
    pub workspace: Option<u32>,
    /// フロート矩形 (null=タイル配置)
    #[serde(default)]
    pub floating: Option<crate::wm::FloatRect>,
    /// 非表示理由 (`js`=Misty.hide / `wm`=最小化・別WS)。表示中は省略。
    #[serde(rename = "hiddenBy", default, skip_serializing_if = "Option::is_none")]
    pub hidden_by: Option<String>,
}

/// レイアウト配置の退避座標 (出力ローカル論理px)。
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct PlacementPoint {
    pub x: i32,
    pub y: i32,
}

/// レイアウト配置のクリップ矩形 (出力ローカル論理px)。
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct PlacementClip {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// JSがレイアウト応答で返す配置1件。
/// `hidden`/`z`/`output`は省略可 (未指定時は現状維持・既定順・主出力)。
/// `bufW`/`bufH`は backing canvas サイズ (光学ズーム用)。
/// 省略時は表示サイズと同値扱い (従来通りconfigureし直す)。
/// 指定時はconfigureがcanvasに追従し、表示はGPUスケールされる
/// (ズームアウトしても内容は縮小表示され、再流動しない)。
/// `clip`: 描画・入力判定を矩形へクリップする (タイル内スライド用)。
/// `interactive`: falseならポインタ入力とクリックフォーカスから除外する。
/// `park`: hidden時、再度unhideする際の開始位置 (未指定は現在位置)。
#[derive(Debug, Clone, Deserialize)]
pub struct Placement {
    pub id: u32,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub z: Option<f64>,
    #[serde(default)]
    pub output: Option<String>,
    #[serde(rename = "bufW", default)]
    pub buf_w: Option<i32>,
    #[serde(rename = "bufH", default)]
    pub buf_h: Option<i32>,
    /// 表示サイズの制約 (レイアウト契約v2)。タイル窓にのみ適用。
    #[serde(rename = "minW", default)]
    pub min_w: Option<i32>,
    #[serde(rename = "minH", default)]
    pub min_h: Option<i32>,
    #[serde(rename = "maxW", default)]
    pub max_w: Option<i32>,
    #[serde(rename = "maxH", default)]
    pub max_h: Option<i32>,
    #[serde(default)]
    pub park: Option<PlacementPoint>,
    #[serde(default)]
    pub clip: Option<PlacementClip>,
    #[serde(default)]
    pub interactive: Option<bool>,
}

/// JSに公開する出力情報1件。
#[derive(Debug, Clone, Serialize)]
pub struct OutputInfo {
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    /// 現在フォーカスされている出力か (ポインタ直下 > アクティブ窓 > 先頭)。
    #[serde(default)]
    pub active: bool,
    /// 出力のfractional scale (通常1.0)。
    #[serde(default = "default_scale")]
    pub scale: f64,
    /// 排他ゾーン (パネル等) を除いた利用可能領域。JSレイアウトの基準。
    #[serde(rename = "usableX", default)]
    pub usable_x: i32,
    #[serde(rename = "usableY", default)]
    pub usable_y: i32,
    #[serde(rename = "usableW", default)]
    pub usable_w: i32,
    #[serde(rename = "usableH", default)]
    pub usable_h: i32,
    /// 出力 scene の世代 ID。unplug/replug で変化する。
    #[serde(rename = "sceneId", default)]
    pub scene_id: Option<u64>,
}

#[allow(dead_code)]
fn default_scale() -> f64 {
    1.0
}

/// Rust→JSのイベントとJS→Rustのリクエストを運ぶ共有ブリッジ。
/// OpStateを介さずstaticで共有する (単一スレッド運用のためMutexで十分)。
#[derive(Debug, Default)]
struct JsBridge {
    requests: Vec<JsRequest>,
    events: Vec<Value>,
    /// op_misty_windows() が返す一覧の実体 (compositorが更新)
    window_geoms: Vec<WindowGeom>,
    /// op_misty_output() が返す出力サイズ (compositorが更新)
    output_wh: (i32, i32),
    /// op_misty_outputs() が返す出力一覧 (compositorが更新)
    output_infos: Vec<OutputInfo>,
    /// アクティブ出力の利用可能領域 (x,y,w,h)
    usable: (i32, i32, i32, i32),
    /// 最後に適用したMarks表のJSON (観測・デバッグ用)
    marks_json: String,
    /// op_misty_keyboard() が返す修飾キー状態JSON (compositorが更新)
    keyboard_json: String,
    /// 最後の描画フレームで有効だったレイヤー状態JSON (デバッグ用)
    debug_json: String,
    /// __misty_request_layout応答の一時置き場
    layout_result: Option<String>,
    /// __misty_request_transition応答の一時置き場
    transition_result: Option<String>,
    /// 汎用フック (`__misty_on_<name>`) 応答の一時置き場 (name→JSON)
    hook_results: std::collections::HashMap<String, String>,
    /// `Misty.hitTest` / `/api/hit-test` 用のシーン (直近レイアウトの窓と名前付きMarks)
    hit_scene_json: String,
    /// `/api/ime` が返すIME状態JSON (compositorが更新)
    ime_json: String,
    /// `/api/accessibility` が返すAccessKit semantics snapshot (compositor updates).
    accessibility_json: String,
    /// `/api/layers` が返すlayer-shell面の一覧JSON (compositorが更新)
    layers_json: String,
    /// `/api/stats/frame` が返すフレーム統計JSON (compositorが更新)
    frame_stats_json: String,
    /// アニメーション設定・予算の統計JSON (compositorが更新)
    animation_json: String,
    /// 現在のテーマの公開JSON (compositorが更新)。
    ///
    /// `{global:{...}, perOutput:{...}}` の形。
    theme_json: String,
    /// 現在のタイル定義一覧の公開JSON (compositorが更新)。
    ///
    /// `{items:[...], count:N, maxTilesPerOutput:M}` の形。
    tiles_json: String,
    /// SSE (/events) 配信先。切断済みは次回emit時に除去。
    sse: Vec<mpsc::Sender<String>>,
    /// JS例外のリングバッファ (新しいものが末尾、最大32件)
    errors: VecDeque<Value>,
    /// 現在の設定エラー (履歴リングとは別)。
    ///
    /// overlayの "config error" バナーはこの現在エラーだけを参照する。設定
    /// 再読込の開始でclearし、再読込が失敗したときだけ記録し直す。履歴
    /// リングは失敗的事实の記録として残す。
    current_errors: Vec<Value>,
    /// `/api/state` が返す適用状態スナップショット
    state_json: String,
    /// `/api/config` が返す現在設定スナップショット
    config_json: String,
    /// `/api/xwayland` が返すXWayland状態JSON (compositorが更新)
    xwayland_json: String,
    /// `Misty.publishTemplateState` が公開した最新の Template 状態。
    template_state: Option<Value>,
    /// Template 状態の revision (テンプレート読み込みごとに 0 から増加)。
    template_revision: u64,
}

/// JSランタイムが起動済みか (HTTPブリッジからeval可否を判断するため)。
static JS_RUNTIME_OK: AtomicBool = AtomicBool::new(false);

pub(crate) fn js_runtime_ok() -> bool {
    JS_RUNTIME_OK.load(Ordering::Relaxed)
}

/// `Misty.onFrame` の購読が1件以上あるか。あれば毎フレームJSを起こし、
/// 描画も時間依存として連続させる。
static FRAME_ACTIVE: AtomicBool = AtomicBool::new(false);

pub(crate) fn frame_active() -> bool {
    FRAME_ACTIVE.load(Ordering::Relaxed)
}

static BRIDGE: LazyLock<Mutex<JsBridge>> = LazyLock::new(|| Mutex::new(JsBridge::default()));

/// グローバルなエラー状態 (履歴/現在の設定エラー) を触るテスト同士の直列化。
///
/// bridgeはプロセス-globalなので、cargo testの並列実行でテスト同士が
/// 干渉しないよう同じlockを使う。
#[cfg(test)]
pub(crate) static ERROR_STATE_LOCK: Mutex<()> = Mutex::new(());
/// `MISTY_CONFIG` を差し替えるテスト同士 (設定なしフォールバック検証) を直列化する。
#[cfg(test)]
static CONFIG_ENV_LOCK: Mutex<()> = Mutex::new(());

fn bridge() -> std::sync::MutexGuard<'static, JsBridge> {
    // パニック時のpoisonでも致命化させない (状態は次回更新で上書きされる)
    BRIDGE.lock().unwrap_or_else(|e| e.into_inner())
}

/// エラーメッセージを履歴用のJSONエントリへ整形する。
fn error_entry(message: impl Into<String>) -> Value {
    const MAX_MESSAGE: usize = 8 * 1024;
    let mut message = message.into();
    if message.len() > MAX_MESSAGE {
        let mut end = MAX_MESSAGE;
        while !message.is_char_boundary(end) {
            end -= 1;
        }
        message.truncate(end);
        message.push_str("...[truncated]");
    }
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    json!({ "ts": ts, "message": message })
}

/// JS実行エラーなどを履歴リングへ記録する (最大32件、1件あたり8KiB)。
pub(crate) fn record_error(message: impl Into<String>) {
    let entry = error_entry(message);
    let mut b = bridge();
    b.errors.push_back(entry);
    while b.errors.len() > 32 {
        b.errors.pop_front();
    }
}

/// 現在の設定エラーとして記録する (履歴リングにも残す)。
///
/// overlayの "config error" バナーは「現在の設定エラー」だけを参照する。
/// 設定の読み込み/評価に失敗したときだけ呼ぶ。
pub(crate) fn record_config_error(message: impl Into<String>) {
    let entry = error_entry(message);
    let mut b = bridge();
    b.errors.push_back(entry.clone());
    while b.errors.len() > 32 {
        b.errors.pop_front();
    }
    b.current_errors.push(entry);
}

/// `/api/errors` の本文。
///
/// `errors` は履歴リング、`current` は現在の設定エラー。
pub(crate) fn errors_json() -> String {
    let b = bridge();
    json!({
        "errors": b.errors,
        "count": b.errors.len(),
        "current": b.current_errors,
    })
    .to_string()
}

/// 履歴リングと現在の設定エラーを両方クリアする。
pub(crate) fn clear_errors() {
    let mut b = bridge();
    b.errors.clear();
    b.current_errors.clear();
}

/// 現在の設定エラーだけをクリアする (履歴リングは残す)。
///
/// 設定再読込の開始時に呼ぶ。直前の失敗は履歴として残るが、現在の設定
/// エラーは再読込結果で決まるため消える。
pub(crate) fn clear_current_errors() {
    bridge().current_errors.clear();
}

/// 直近のエラーメッセージ (新しい順に最大3件)。履歴リングからの取得。
pub(crate) fn error_messages() -> Vec<String> {
    bridge()
        .errors
        .iter()
        .rev()
        .take(3)
        .filter_map(|v| {
            v.get("message")
                .and_then(|m| m.as_str())
                .map(|s| s.to_string())
        })
        .collect()
}

/// 現在の設定エラーメッセージ (新しい順に最大3件)。
///
/// overlayの "config error" バナー表示用。履歴リングではなく、設定再読込で
/// 解消された過去のエラーを表示しない。
pub(crate) fn current_error_messages() -> Vec<String> {
    bridge()
        .current_errors
        .iter()
        .rev()
        .take(3)
        .filter_map(|v| {
            v.get("message")
                .and_then(|m| m.as_str())
                .map(|s| s.to_string())
        })
        .collect()
}

pub(crate) fn set_state_status(json: String) {
    bridge().state_json = json;
}

pub(crate) fn snapshot_state_json() -> String {
    let s = bridge().state_json.clone();
    if s.is_empty() {
        "{}".into()
    } else {
        s
    }
}

pub(crate) fn set_config_status(json: String) {
    bridge().config_json = json;
}

pub(crate) fn snapshot_config_json() -> String {
    let s = bridge().config_json.clone();
    if s.is_empty() {
        "{}".into()
    } else {
        s
    }
}

pub(crate) fn set_xwayland_status(json: String) {
    bridge().xwayland_json = json;
}

pub(crate) fn snapshot_xwayland_json() -> String {
    let s = bridge().xwayland_json.clone();
    if s.is_empty() {
        r#"{"running":false}"#.into()
    } else {
        s
    }
}

// ---------------------------------------------------------------------------
// ops (JSから呼べるRust関数。すべて同期・即時)
// ---------------------------------------------------------------------------

/// `Misty.log(level, ...args)`。JS側のログレベル指定を受ける。
#[op2(fast)]
fn op_misty_log(#[string] level: String, #[string] msg: String) {
    match level.as_str() {
        "error" => tracing::error!("[js] {msg}"),
        "warn" => tracing::warn!("[js] {msg}"),
        "debug" => tracing::debug!("[js] {msg}"),
        _ => tracing::info!("[js] {msg}"),
    }
}

/// `Misty.onFrame` 購読の有無をJSから通知する (描画の連続判定に使う)。
#[op2(fast)]
fn op_misty_set_frame_active(#[bigint] active: i64) {
    FRAME_ACTIVE.store(active != 0, Ordering::Relaxed);
}

#[op2(fast)]
fn op_misty_spawn(#[string] cmd: String) -> bool {
    bridge().requests.push(JsRequest::Spawn(cmd));
    true
}

/// `Misty.env(name)`。環境変数を読む (未設定は null)。
#[op2]
#[serde]
fn op_misty_env(#[string] name: String) -> serde_json::Value {
    match std::env::var(name) {
        Ok(v) => serde_json::Value::String(v),
        Err(_) => serde_json::Value::Null,
    }
}

#[op2]
#[string]
fn op_misty_windows() -> String {
    let geoms = bridge().window_geoms.clone();
    serde_json::to_string(&geoms).unwrap_or_else(|_| "[]".into())
}

/// `Misty.workspace()` — 現在のアクティブワークスペース index。
#[op2(fast)]
fn op_misty_workspace() -> u32 {
    let s = snapshot_state_json();
    serde_json::from_str::<serde_json::Value>(&s)
        .ok()
        .and_then(|v| v.get("workspace").and_then(serde_json::Value::as_u64))
        .unwrap_or(0) as u32
}

#[op2]
#[string]
fn op_misty_keyboard() -> String {
    let s = bridge().keyboard_json.clone();
    if s.is_empty() {
        "{}".into()
    } else {
        s
    }
}

/// `Misty.idleInhibited()` — idle inhibit が有効かどうかを返す (D-8)。
#[op2(fast)]
#[allow(dead_code)]
fn op_misty_idle_inhibited() -> bool {
    let s = snapshot_state_json();
    serde_json::from_str::<serde_json::Value>(&s)
        .ok()
        .and_then(|v| v.get("idleInhibited").and_then(|v| v.as_bool()))
        .unwrap_or(false)
}

#[op2]
#[string]
fn op_misty_output() -> String {
    snapshot_output_json()
}

#[op2]
#[string]
fn op_misty_outputs() -> String {
    outputs_json()
}

pub(crate) fn outputs_json() -> String {
    let infos = bridge().output_infos.clone();
    serde_json::to_string(&infos).unwrap_or_else(|_| "[]".into())
}

#[op2(fast)]
fn op_misty_close_active() -> bool {
    bridge().requests.push(JsRequest::CloseActive);
    true
}

#[op2(fast)]
fn op_misty_close(id: u32) -> bool {
    bridge().requests.push(JsRequest::Close(id));
    true
}

#[op2(fast)]
fn op_misty_focus(id: u32) -> bool {
    bridge().requests.push(JsRequest::Focus(id));
    true
}

#[op2(fast)]
fn op_misty_blur() -> bool {
    bridge().requests.push(JsRequest::Blur);
    true
}

/// ブリッジ API のバージョン (semver)。
///
/// **互換境界はメジャー**。クライアントは `api` (メジャー) だけで互換性を判定し、
/// `apiVersion` で細かい機能差を判定する。同一メジャー内の変更は追加・修正のみで、
/// 既存フィールドの削除・意味変更はメジャーを上げる。
/// 詳細は [docs/bridge-api.md](../../docs/bridge-api.md) を参照。
pub(crate) const API_VERSION: &str = "1.1.0";

/// 互換境界 (メジャー)。`api` フィールドは従来通りこの文字列を返す。
pub(crate) const API_MAJOR: &str = "1";

/// APIバージョンとcompositorバージョン。
///
/// `api` は既存クライアントとの互換のためメジャーのみを返し続ける
/// (`apiVersion` 追加は同一メジャー内の追加なので `api` は "1" のまま)。
pub(crate) fn version_json() -> String {
    // 将来の削除予定 API を機械可読に列挙する。空配列でもキーは常に出す
    // (クライアントが「キーが無い=非対応」と区別できるようにする)。
    let deprecated: Vec<&str> = Vec::new();
    serde_json::to_string(&json!({
        "api": API_MAJOR,
        "apiVersion": API_VERSION,
        "compositor": env!("CARGO_PKG_VERSION"),
        "deprecated": deprecated,
    }))
    .unwrap_or_else(|_| "{}".into())
}

#[op2]
#[string]
fn op_misty_version() -> String {
    version_json()
}

/// 使える機能一覧 (機能検出用。機能追加時はここも更新する)。
pub(crate) fn capabilities_json() -> String {
    let mut caps = vec![
        "windows",
        "spawn",
        "layout",
        "overlay",
        "layer",
        "tile",
        "configure",
        "keybinds",
        "keyboard",
        "sleep",
        "apps",
        "theme",
        "stats",
        "battery",
        "network",
        "bridge",
        "animations",
        "effects",
        "drag",
        "style",
        "input-policy",
        "window-flags",
        "window-rules",
        "workspaces",
        "window-close",
        "state",
        "errors",
        "config",
        "input",
        "hit-test",
        "ime",
        "layer-shell",
        "screencopy",
        "pointer-gestures",
        "pointer-constraints",
        "keyboard-shortcuts-inhibit",
        "data-control",
        "ext-data-control",
        "tearing-control",
        "ext-workspace",
        "session-lock",
        "xdg-foreign",
        "security-context",
        // 日常用: タッチ入力・マルチ出力・条件付きキーバインド
        "touch",
        "multi-output",
        "output-focus",
        "output-management",
        "keybind-conditions",
        "backend-winit",
        "fractional-scale",
        "template-events",
        "template-state",
    ];
    if cfg!(feature = "drm") {
        caps.push("backend-drm");
    }
    if crate::bridge::eval_allowed() {
        caps.push("eval");
    }
    if crate::session::enabled() {
        caps.push("session-restore");
    }
    if crate::xwayland::enabled() {
        caps.push("xwayland");
    }
    json!(caps).to_string()
}

#[op2]
#[string]
fn op_misty_capabilities() -> String {
    capabilities_json()
}

// ---------------------------------------------------------------------------
// apps (.desktop走査・起動)
// ---------------------------------------------------------------------------

/// `apps.list()` の1件。
#[derive(Debug, Clone, Serialize)]
pub struct AppEntry {
    pub id: String,
    pub name: String,
    pub exec: String,
    pub icon: String,
    pub categories: Vec<String>,
}

/// Exec行の `%f` 等フィールドコードを除去する。
/// 仕様外だが quoted 部分は尊重しない簡易実装ではなく、
/// ダブルクォートを意識した分割の前処理として使う。
pub fn clean_exec(exec: &str) -> String {
    let mut out = String::with_capacity(exec.len());
    let mut chars = exec.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '%' {
            match chars.peek() {
                Some('%') => {
                    out.push('%');
                    chars.next();
                }
                // フィールドコードは捨てる (未知コード含む)
                Some(_) => {
                    chars.next();
                }
                None => out.push('%'),
            }
        } else {
            out.push(c);
        }
    }
    // フィールドコード除去で残った空白は詰めるが、クォート内の連続空白は
    // そのまま保持する (例: `--msg="a  b"`)。引数分割は split_argv が行う。
    let mut normalized = String::with_capacity(out.len());
    let mut in_quotes = false;
    let mut pending_space = false;
    for c in out.chars() {
        if c == '"' {
            in_quotes = !in_quotes;
            if pending_space && !normalized.is_empty() {
                normalized.push(' ');
            }
            pending_space = false;
            normalized.push(c);
            continue;
        }
        if !in_quotes && c.is_whitespace() {
            pending_space = true;
            continue;
        }
        if pending_space && !normalized.is_empty() {
            normalized.push(' ');
        }
        pending_space = false;
        normalized.push(c);
    }
    normalized
}

/// ダブルクォートを意識した簡易argv分割。
pub fn split_argv(s: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut has_token = false;
    for c in s.chars() {
        match c {
            '"' => {
                in_quotes = !in_quotes;
                has_token = true;
            }
            c if c.is_whitespace() && !in_quotes => {
                if has_token {
                    args.push(std::mem::take(&mut cur));
                    has_token = false;
                }
            }
            _ => {
                cur.push(c);
                has_token = true;
            }
        }
    }
    if has_token {
        args.push(cur);
    }
    args
}

/// .desktopテキストをパースする。表示対象外はNone。
pub fn parse_desktop(id: &str, text: &str) -> Option<AppEntry> {
    let mut in_entry = false;
    let mut name = None;
    let mut exec = None;
    let mut icon = String::new();
    let mut categories = Vec::new();
    let mut hidden = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry || line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        match k.trim() {
            "Name" if name.is_none() => name = Some(v.trim().to_string()),
            "Exec" if exec.is_none() => exec = Some(clean_exec(v.trim())),
            "Icon" if icon.is_empty() => icon = v.trim().to_string(),
            "Categories" => {
                categories = v
                    .trim()
                    .trim_end_matches(';')
                    .split(';')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            }
            "NoDisplay" => {
                if v.trim().eq_ignore_ascii_case("true") {
                    hidden = true;
                }
            }
            "Hidden" => {
                if v.trim().eq_ignore_ascii_case("true") {
                    hidden = true;
                }
            }
            "Type" if v.trim() != "Application" => {
                return None;
            }
            _ => {}
        }
    }
    if hidden {
        return None;
    }
    Some(AppEntry {
        id: id.to_string(),
        name: name?,
        exec: exec?,
        icon,
        categories,
    })
}

fn desktop_dirs() -> Vec<std::path::PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = std::env::var_os("XDG_DATA_HOME") {
        dirs.push(std::path::PathBuf::from(home).join("applications"));
    } else if let Some(home) = std::env::var_os("HOME") {
        dirs.push(std::path::PathBuf::from(home).join(".local/share/applications"));
    }
    if let Some(dirs_env) = std::env::var_os("XDG_DATA_DIRS") {
        for d in std::env::split_paths(&dirs_env) {
            dirs.push(d.join("applications"));
        }
    } else {
        dirs.push(std::path::PathBuf::from("/usr/share/applications"));
    }
    dirs
}

/// .desktop走査結果のTTLキャッシュ (HTTPポーリング毎のFS走査を避ける)。
#[derive(Debug, Default)]
struct AppsCache {
    apps: Vec<AppEntry>,
    fetched_at: Option<std::time::Instant>,
}

static APPS_CACHE: LazyLock<Mutex<AppsCache>> = LazyLock::new(|| Mutex::new(AppsCache::default()));
const APPS_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(10);

/// .desktopを走査してアプリ一覧を作る。id順で安定ソートする。
/// 10秒TTLでキャッシュする (ランチャーのポーリング対策)。
pub(crate) fn scan_apps() -> Vec<AppEntry> {
    {
        let cache = APPS_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(at) = cache.fetched_at {
            if at.elapsed() < APPS_CACHE_TTL {
                return cache.apps.clone();
            }
        }
    }
    let apps = scan_apps_uncached();
    *APPS_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = AppsCache {
        apps: apps.clone(),
        fetched_at: Some(std::time::Instant::now()),
    };
    apps
}

fn scan_apps_uncached() -> Vec<AppEntry> {
    let mut apps: Vec<AppEntry> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for dir in desktop_dirs() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.filter_map(|e| e.ok()) {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("desktop") {
                continue;
            }
            let id = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();
            if id.is_empty() || !seen.insert(id.clone()) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            if let Some(app) = parse_desktop(&id, &text) {
                apps.push(app);
            }
        }
    }
    apps.sort_by(|a, b| a.id.cmp(&b.id));
    apps
}

/// アプリIDから起動argvを解決する。
pub(crate) fn resolve_app(id: &str) -> Option<Vec<String>> {
    let app = scan_apps().into_iter().find(|a| a.id == id)?;
    let argv = split_argv(&app.exec);
    if argv.is_empty() {
        return None;
    }
    Some(argv)
}

#[op2]
#[string]
fn op_misty_apps() -> String {
    apps_json()
}

pub(crate) fn apps_json() -> String {
    serde_json::to_string(&scan_apps()).unwrap_or_else(|_| "[]".into())
}

#[op2(fast)]
fn op_misty_launch(#[string] id: String) -> bool {
    bridge().requests.push(JsRequest::Launch(id));
    true
}

// ---------------------------------------------------------------------------
// theme (E-3: 共有テーマ + 出力別テーマ + CSS custom property)
// ---------------------------------------------------------------------------

/// 現在のテーマの公開JSON。
///
/// compositor がテーマを適用するたびに更新される (初期値は既定テーマ)。
pub(crate) fn theme_json() -> String {
    let snapshot = bridge().theme_json.clone();
    if snapshot.is_empty() {
        crate::theme::ThemeState::default().to_json().to_string()
    } else {
        snapshot
    }
}

/// compositor 側からのテーマスナップショット更新。
pub fn set_theme_snapshot(json: String) {
    bridge().theme_json = json;
}

#[op2]
#[string]
fn op_misty_theme() -> String {
    theme_json()
}

/// `Misty.setTheme(patch)` — 共有テーマを更新する。
///
/// patch は global テーマへの差分。適用はメインループで行う。
#[op2(fast)]
fn op_misty_theme_set(#[string] json: String) -> bool {
    bridge().requests.push(JsRequest::Theme(json));
    true
}

/// `Misty.setThemeFor(output, patch)` — 出力別テーマを更新する。
///
/// patch は global テーマへの相対差分 (global を変えても追従する)。
#[op2(fast)]
fn op_misty_theme_set_for(#[string] output: String, #[string] json: String) -> bool {
    bridge().requests.push(JsRequest::ThemeFor(output, json));
    true
}

// ---------------------------------------------------------------------------
// stats (/proc直読み。ブロックしない)
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct CpuSample {
    total: u64,
    idle: u64,
}

static CPU_LAST: LazyLock<Mutex<CpuSample>> = LazyLock::new(|| Mutex::new(CpuSample::default()));

fn read_cpu_sample() -> Option<(u64, u64)> {
    let text = std::fs::read_to_string("/proc/stat").ok()?;
    let line = text.lines().find(|l| l.starts_with("cpu "))?;
    let nums: Vec<u64> = line
        .split_whitespace()
        .skip(1)
        .filter_map(|s| s.parse().ok())
        .collect();
    if nums.len() < 4 {
        return None;
    }
    let idle = nums[3] + nums.get(4).copied().unwrap_or(0);
    let total: u64 = nums.iter().sum();
    Some((total, idle))
}

pub(crate) fn stats_cpu_json() -> String {
    let (usage, total, idle) = match read_cpu_sample() {
        Some((total, idle)) => {
            let mut last = CPU_LAST.lock().unwrap_or_else(|e| e.into_inner());
            let usage = if total > last.total && total - last.total > 0 {
                let dt = (total - last.total) as f64;
                let di = idle.saturating_sub(last.idle) as f64;
                ((1.0 - di / dt) * 100.0).clamp(0.0, 100.0)
            } else {
                0.0
            };
            *last = CpuSample { total, idle };
            (usage, total, idle)
        }
        None => (0.0, 0, 0),
    };
    serde_json::to_string(&json!({ "usage": usage, "total": total, "idle": idle }))
        .unwrap_or_else(|_| "{}".into())
}

#[op2]
#[string]
fn op_misty_stats_cpu() -> String {
    stats_cpu_json()
}

/// `/api/stats/frame` 用のフレーム統計を更新する。
pub fn set_frame_stats(json: String) {
    bridge().frame_stats_json = json;
}

/// `/api/stats/frame` が返すフレーム統計 (未初期化時は `{}`)。
pub(crate) fn frame_stats_json() -> String {
    let s = bridge().frame_stats_json.clone();
    if s.is_empty() {
        "{}".into()
    } else {
        s
    }
}

/// アニメーション設定・予算の統計を更新する (JSの `Misty.animationState()`)。
pub(crate) fn set_animation_state(json: String) {
    bridge().animation_json = json;
}

/// アニメーション設定・予算の統計 (未初期化時は `{}`)。
#[op2]
#[string]
fn op_misty_animation_state() -> String {
    let s = bridge().animation_json.clone();
    if s.is_empty() {
        "{}".into()
    } else {
        s
    }
}

pub(crate) fn stats_memory_json() -> String {
    let mut total_kb = 0u64;
    let mut avail_kb = 0u64;
    if let Ok(text) = std::fs::read_to_string("/proc/meminfo") {
        for line in text.lines() {
            let mut parts = line.split_whitespace();
            match (parts.next(), parts.next()) {
                (Some("MemTotal:"), Some(v)) => total_kb = v.parse().unwrap_or(0),
                (Some("MemAvailable:"), Some(v)) => avail_kb = v.parse().unwrap_or(0),
                _ => {}
            }
        }
    }
    serde_json::to_string(&json!({ "totalKb": total_kb, "availKb": avail_kb }))
        .unwrap_or_else(|_| "{}".into())
}

#[op2]
#[string]
fn op_misty_stats_memory() -> String {
    stats_memory_json()
}

/// sysfsの値を1行で読む (改行・空白を除去)。
fn read_sysfs(path: &std::path::Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// バッテリー状態 (`/sys/class/power_supply`)。デスクトップ等で無い場合は
/// `present:false` を返す。複数バッテリーは容量を平均する。
pub(crate) fn stats_battery_json() -> String {
    let mut present = false;
    let mut capacity_sum = 0u32;
    let mut capacity_n = 0u32;
    let mut status = String::new();
    let mut ac = false;

    if let Ok(entries) = std::fs::read_dir("/sys/class/power_supply") {
        for entry in entries.flatten() {
            let dir = entry.path();
            match read_sysfs(&dir.join("type")).as_deref() {
                Some("Battery") => {
                    present = true;
                    if let Some(cap) =
                        read_sysfs(&dir.join("capacity")).and_then(|s| s.parse::<u32>().ok())
                    {
                        capacity_sum += cap.min(100);
                        capacity_n += 1;
                    }
                    let st = read_sysfs(&dir.join("status")).unwrap_or_default();
                    // Charging を優先表示する (複数バッテリー時)。
                    if status.is_empty() || st == "Charging" {
                        status = st;
                    }
                }
                Some("Mains" | "AC" | "USB" | "USB_C")
                    if read_sysfs(&dir.join("online")).as_deref() == Some("1") =>
                {
                    ac = true;
                }
                _ => {}
            }
        }
    }

    let capacity = capacity_sum.checked_div(capacity_n).map(|c| c as u8);
    serde_json::to_string(&json!({
        "present": present,
        "capacity": capacity,
        "status": status,
        "ac": ac,
    }))
    .unwrap_or_else(|_| "{}".into())
}

#[op2]
#[string]
fn op_misty_stats_battery() -> String {
    stats_battery_json()
}

/// `/proc/net/wireless` の link quality (0..100) をインターフェース名で返す。
fn parse_wireless_signal(text: &str) -> HashMap<String, f64> {
    let mut out = HashMap::new();
    for line in text.lines().skip(2) {
        let Some((iface, rest)) = line.split_once(':') else {
            continue;
        };
        let iface = iface.trim();
        if iface.is_empty() {
            continue;
        }
        let fields: Vec<&str> = rest.split_whitespace().collect();
        // fields = [status, link, level, noise, ...]
        if let Some(link) = fields
            .get(1)
            .and_then(|s| s.trim_end_matches('.').parse::<f64>().ok())
        {
            out.insert(iface.to_string(), link.clamp(0.0, 100.0));
        }
    }
    out
}

/// Wi-Fi / 有線ネットワークの状態。Wi-Fi はインターフェースの有無・接続・
/// 電波強度を返す (SSIDは取得しない)。
pub(crate) fn stats_network_json() -> String {
    let signals = std::fs::read_to_string("/proc/net/wireless")
        .map(|s| parse_wireless_signal(&s))
        .unwrap_or_default();

    let mut wifi = false;
    let mut wifi_iface = String::new();
    let mut connected_iface = String::new();
    let mut wifi_connected = false;
    let mut wired = false;

    if let Ok(entries) = std::fs::read_dir("/sys/class/net") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == "lo" {
                continue;
            }
            let dir = entry.path();
            let is_wifi = dir.join("wireless").is_dir() || dir.join("phy80211").is_dir();
            let up = read_sysfs(&dir.join("operstate")).as_deref() == Some("up");
            let carrier = read_sysfs(&dir.join("carrier")).as_deref() == Some("1");
            if is_wifi {
                wifi = true;
                if wifi_iface.is_empty() {
                    wifi_iface = name.clone();
                }
                if up && carrier {
                    wifi_connected = true;
                    connected_iface = name;
                }
            } else if up && carrier && dir.join("device").is_dir() {
                // 物理イーサネットのみ (bridge/veth等の仮想IFを除外)。
                wired = true;
            }
        }
    }

    let signal_iface = if connected_iface.is_empty() {
        &wifi_iface
    } else {
        &connected_iface
    };
    let signal = signals.get(signal_iface).copied();
    let iface = if connected_iface.is_empty() {
        wifi_iface
    } else {
        connected_iface
    };
    let online = wifi_connected || wired;

    serde_json::to_string(&json!({
        "wifi": wifi,
        "connected": wifi_connected,
        "interface": iface,
        "signal": signal,
        "wired": wired,
        "online": online,
    }))
    .unwrap_or_else(|_| "{}".into())
}

#[op2]
#[string]
fn op_misty_stats_network() -> String {
    stats_network_json()
}

/// __misty_request_layout (boot.js) が結果を返すためのop。
#[op2(fast)]
fn op_misty_layout_result(#[string] json: String) {
    bridge().layout_result = Some(json);
}

/// __misty_request_transition (boot.js) が結果を返すためのop。
#[op2(fast)]
fn op_misty_transition_result(#[string] json: String) {
    bridge().transition_result = Some(json);
}

/// 汎用フック (`__misty_on_<name>`) の結果を返すためのop。
/// boot.jsの `__misty_hook(name, ...)` から呼ばれる。
#[op2(fast)]
fn op_misty_hook_result(#[string] name: String, #[string] json: String) {
    bridge().hook_results.insert(name, json);
}

/// `Misty.setInputPolicy({...})` を受け取り、そのままRust側へ渡す。
#[op2(fast)]
fn op_misty_input_policy(#[string] json: String) -> bool {
    bridge().requests.push(JsRequest::InputPolicy(json));
    true
}

/// `Misty.setInputCapture({...})` を受け取り、そのままRust側へ渡す。
#[op2(fast)]
fn op_misty_input_capture(#[string] json: String) -> bool {
    bridge().requests.push(JsRequest::InputCapture(json));
    true
}

/// `Misty.setWindowRules([...])` を受け取り、そのままRust側へ渡す。
#[op2(fast)]
fn op_misty_window_rules(#[string] json: String) -> bool {
    bridge().requests.push(JsRequest::WindowRules(json));
    true
}

/// `Misty.setWindowFlags(id, {...})` を受け取り、そのままRust側へ渡す。
///
/// HTTP (`POST /api/window/flags`) と同じ検証を通して未知キーを警告する。
#[op2(fast)]
fn op_misty_window_flags(#[string] json: String) -> bool {
    let errors = crate::config::validate_section_errors("windowFlags", &json);
    if !errors.is_empty() {
        tracing::warn!(
            "windowFlags: {} (ignored on the JS path)",
            errors.join("; ")
        );
    }
    bridge().requests.push(JsRequest::WindowFlags(json));
    true
}

/// `Misty.setInspect(bool)` — 開発用インスペクタ HUD の切替。
#[op2(fast)]
fn op_misty_set_inspect(enabled: u32) -> bool {
    bridge().requests.push(JsRequest::Inspect(enabled != 0));
    true
}

/// `Misty.setWorkspace(n)` を受け取り、そのままRust側へ渡す。
#[op2(fast)]
fn op_misty_set_workspace(index: u32) -> bool {
    bridge().requests.push(JsRequest::Workspace(index));
    true
}

/// テンプレート状態の保存先 (`$XDG_STATE_HOME/misty/<template>.json`)。
fn state_file_path() -> Option<PathBuf> {
    // 状態キー: アクティブテンプレート名。`--config` 指定でも
    // `templates/<name>/config.js` ならその名前を使う (キー衝突を避ける)。
    let name = active_template()
        .map(|t| t.name)
        .or_else(|| {
            let cfg = config_path()?;
            let parent = cfg.parent()?;
            if parent.parent()?.file_name()? == "templates" {
                parent.file_name().map(|s| s.to_string_lossy().into_owned())
            } else {
                None
            }
        })
        .unwrap_or_else(|| "default".to_string());
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?;
    Some(base.join("misty").join(format!("{name}.json")))
}

/// `Misty.saveState(obj)` — テンプレート固有状態を保存する (WS/タイル/カメラ等)。
#[op2(fast)]
fn op_misty_state_save(#[string] json: String) -> bool {
    let Some(path) = state_file_path() else {
        return false;
    };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, json.as_bytes()).is_err() {
        return false;
    }
    std::fs::rename(&tmp, &path).is_ok()
}

/// `Misty.loadState()` — 保存済みテンプレート状態 (無ければ "")。
#[op2]
#[string]
fn op_misty_state_load() -> String {
    state_file_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_default()
}

/// `Misty.publishTemplateState(state)` — Template 状態を公開する。
///
/// 実体の更新・revision 更新・SSE 通知はメインループ側で行う。
#[op2(fast)]
fn op_misty_template_state_publish(#[string] json: String) -> bool {
    bridge().requests.push(JsRequest::TemplateState(json));
    true
}

/// `Misty.hitTest(x, y)`。直近レイアウトのシーンから最前面の窓と
/// 最前面の名前付きMarkを返す (同期)。座標は論理px。
#[op2]
#[string]
fn op_misty_hit_test(x: f64, y: f64) -> String {
    hit_test_json(x, y)
}

/// `Misty.configure({...})` を受け取り、そのままRust側へ渡す。
///
/// 解釈はcompositor側。JS経路は将来互換のため未知キーは無視するが、
/// **HTTP 経路と同じ検証** を通して未知キー (タイポ) を警告ログに出す。
/// HTTP (`POST /api/configure`) は未知キーで 400 になる。
#[op2(fast)]
fn op_misty_configure(#[string] json: String) -> bool {
    let errors = crate::config::validate_section_errors("configure", &json);
    if !errors.is_empty() {
        tracing::warn!("configure: {} (ignored on the JS path)", errors.join("; "));
    }
    bridge().requests.push(JsRequest::Configure(json));
    true
}

/// 非同期タイマop。`Misty.sleep(ms)` の実体。
/// tokioタイマで待つだけの最小実装 (setTimeout等の土台)。
/// deferred: ポーリング駆動 (pump内のrun_event_loop) で進行する。
#[op2(async(deferred), fast)]
async fn op_misty_sleep(millis: u32) {
    tokio::time::sleep(std::time::Duration::from_millis(millis as u64)).await;
}

/// `Misty.dom.*` のDOM変更要求 (JSON: {op,selector,...})。
///
/// 適用はメインループで行うため、結果は Promise で返す
/// (`true`=適用, `false`=セレクタ不一致/変化なし)。
#[op2(async(deferred), fast)]
async fn op_misty_dom(#[string] json: String) -> bool {
    let (tx, rx) = tokio::sync::oneshot::channel();
    bridge().requests.push(JsRequest::Dom(json, tx));
    // 適用結果が返らない場合 (JS無効/リロード等) は false。
    rx.await.unwrap_or(false)
}

/// オーバーレイHTML差し替え。空文字で内蔵既定に戻す。
#[op2(fast)]
fn op_misty_overlay_set(#[string] html: String) -> bool {
    bridge().requests.push(JsRequest::Overlay(html));
    true
}

/// 出力専用オーバーレイHTML差し替え (`Misty.setOverlayFor(name, html)`)。
#[op2(fast)]
fn op_misty_overlay_set_for(#[string] output: String, #[string] html: String) -> bool {
    bridge().requests.push(JsRequest::OverlayFor(output, html));
    true
}

/// 出力別layer (バー/パネル) の設定 (`Misty.setLayer(id, spec)`)。
///
/// `spec` はJSON文字列。空文字/"null" はlayer削除を意味する。
#[op2(fast)]
fn op_misty_layer_set(#[string] id: String, #[string] spec: String) -> bool {
    bridge().requests.push(JsRequest::Layer(id, spec));
    true
}

/// 出力専用layerの設定 (`Misty.setLayerFor(output, id, spec)`)。
#[op2(fast)]
fn op_misty_layer_set_for(
    #[string] output: String,
    #[string] id: String,
    #[string] spec: String,
) -> bool {
    bridge()
        .requests
        .push(JsRequest::LayerFor(output, id, spec));
    true
}

/// カスタムタイルの設定 (`Misty.setTile(id, spec)`)。
///
/// `spec` はJSON文字列。空文字/"null" はタイル削除を意味する。
#[op2(fast)]
fn op_misty_tile_set(#[string] id: String, #[string] spec: String) -> bool {
    bridge().requests.push(JsRequest::Tile(id, spec));
    true
}

/// 出力専用タイルの設定 (`Misty.setTileFor(output, id, spec)`)。
#[op2(fast)]
fn op_misty_tile_set_for(
    #[string] output: String,
    #[string] id: String,
    #[string] spec: String,
) -> bool {
    bridge().requests.push(JsRequest::TileFor(output, id, spec));
    true
}

/// `Misty.setKeybinds([...])` を受け取り、そのままRust側へ渡す。
///
/// 解釈 (mods/code/action) はcompositor側。不正は警告して無視。
/// HTTP (`POST /api/keybinds`) と同じ検証を通して未知キーを警告する。
#[op2(fast)]
fn op_misty_keybinds(#[string] json: String) -> bool {
    let errors = crate::config::validate_section_errors("keybinds", &json);
    if !errors.is_empty() {
        tracing::warn!("keybinds: {} (ignored on the JS path)", errors.join("; "));
    }
    bridge().requests.push(JsRequest::Keybinds(json));
    true
}

/// レイアウト再計算を要求する (カメラ移動後などに呼ぶ)。
#[op2(fast)]
fn op_misty_relayout() -> bool {
    bridge().requests.push(JsRequest::RequestLayout);
    true
}

/// `Misty.timeline({...})` の宣言を受け取り、そのままRust側へ渡す。
///
/// 時刻の解決・補間・frame budget はRust側が行う。完了通知は
/// `timeline-done` イベントとしてJSへ届く。
#[op2(fast)]
fn op_misty_timeline(#[string] json: String) -> bool {
    bridge().requests.push(JsRequest::Timeline(json));
    true
}

/// `Misty.cancelTimeline(id)` を受け取り、そのままRust側へ渡す。
#[op2(fast)]
fn op_misty_cancel_timeline(#[string] id: String) -> bool {
    bridge().requests.push(JsRequest::CancelTimeline(id));
    true
}

/// 注釈/ホットスポット表を受け取り、そのままRust側へ渡す。
#[op2(fast)]
fn op_misty_marks(#[string] json: String) -> bool {
    bridge().requests.push(JsRequest::Marks(json));
    true
}

extension!(
    misty_ext,
    ops = [
        op_misty_log,
        op_misty_set_frame_active,
        op_misty_env,
        op_misty_spawn,
        op_misty_windows,
        op_misty_workspace,
        op_misty_keyboard,
        op_misty_output,
        op_misty_outputs,
        op_misty_close_active,
        op_misty_close,
        op_misty_focus,
        op_misty_blur,
        op_misty_layout_result,
        op_misty_transition_result,
        op_misty_hook_result,
        op_misty_input_policy,
        op_misty_input_capture,
        op_misty_window_rules,
        op_misty_window_flags,
        op_misty_set_workspace,
        op_misty_hit_test,
        op_misty_configure,
        op_misty_sleep,
        op_misty_dom,
        op_misty_overlay_set,
        op_misty_overlay_set_for,
        op_misty_layer_set,
        op_misty_layer_set_for,
        op_misty_tile_set,
        op_misty_tile_set_for,
        op_misty_keybinds,
        op_misty_relayout,
        op_misty_timeline,
        op_misty_cancel_timeline,
        op_misty_marks,
        op_misty_set_inspect,
        op_misty_state_save,
        op_misty_state_load,
        op_misty_template_state_publish,
        op_misty_version,
        op_misty_capabilities,
        op_misty_apps,
        op_misty_launch,
        op_misty_theme,
        op_misty_theme_set,
        op_misty_theme_set_for,
        op_misty_stats_cpu,
        op_misty_stats_memory,
        op_misty_stats_battery,
        op_misty_stats_network,
        op_misty_animation_state,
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

/// アクティブ出力の利用可能領域 (x,y,w,h) を保存する。
pub fn set_usable_area(area: (i32, i32, i32, i32)) {
    bridge().usable = area;
}

/// `Misty.hitTest` / `/api/hit-test` 用のシーンを更新する。
/// 形式: `{"windows":[{id,x,y,w,h}...], "marks":[{name,x,y,w,h}...]}`
pub(crate) fn set_hit_scene(json: String) {
    bridge().hit_scene_json = json;
}

/// `/api/ime` が返すIME状態を更新する。
pub(crate) fn set_ime_status(json: String) {
    bridge().ime_json = json;
}

/// Update the cached `/api/accessibility` snapshot.
pub(crate) fn set_accessibility_status(json: String) {
    bridge().accessibility_json = json;
}

/// Latest accessibility snapshot (empty scene list before initialization).
pub fn accessibility_json() -> String {
    let b = bridge();
    if b.accessibility_json.is_empty() {
        r#"{"scenes":[]}"#.to_string()
    } else {
        b.accessibility_json.clone()
    }
}

/// 直近のIME状態 (未初期化時は空オブジェクト)。
pub fn ime_json() -> String {
    let b = bridge();
    if b.ime_json.is_empty() {
        "{}".to_string()
    } else {
        b.ime_json.clone()
    }
}

/// 利用可能なテンプレート一覧と現在のテンプレート。
pub fn templates_json() -> String {
    let list = list_templates();
    let items = list_templates_detailed();
    let active = active_template().map(|t| t.name);
    serde_json::json!({ "templates": list, "active": active, "items": items }).to_string()
}

/// Template 状態のスナップショット (`GET /api/template/state`)。
pub fn template_state_snapshot_json() -> String {
    let (revision, state) = {
        let b = bridge();
        (b.template_revision, b.template_state.clone())
    };
    serde_json::json!({
        "template": active_template().map(|t| t.name),
        "revision": revision,
        "state": state,
    })
    .to_string()
}

/// Template から公開された状態を保存し、revision を進めて SSE と JS へ通知する。
pub fn publish_template_state(json: String) -> Result<u64, String> {
    const MAX_TEMPLATE_STATE: usize = 512 * 1024;
    if json.len() > MAX_TEMPLATE_STATE {
        return Err(format!(
            "template state too large ({} bytes, max {MAX_TEMPLATE_STATE})",
            json.len()
        ));
    }
    let value: Value =
        serde_json::from_str(&json).map_err(|e| format!("invalid template state JSON: {e}"))?;
    let canonical =
        serde_json::to_string(&value).map_err(|e| format!("template state encode: {e}"))?;
    if canonical.len() > MAX_TEMPLATE_STATE {
        return Err(format!(
            "template state too large ({} bytes, max {MAX_TEMPLATE_STATE})",
            canonical.len()
        ));
    }
    let (revision, template) = {
        let mut b = bridge();
        b.template_revision = b.template_revision.wrapping_add(1);
        b.template_state = Some(value.clone());
        (b.template_revision, active_template().map(|t| t.name))
    };
    emit(json!({
        "type": "template-state",
        "template": template,
        "revision": revision,
        "state": value,
    }));
    Ok(revision)
}

/// 設定リロード時に Template 状態を破棄し、`template-reloaded` を通知する。
fn reset_template_state_for_reload() {
    {
        let mut b = bridge();
        b.template_state = None;
        b.template_revision = 0;
    }
    emit(json!({
        "type": "template-reloaded",
        "template": active_template().map(|t| t.name),
    }));
}

/// 新しい JS ランタイム開始時に前回の Template 状態を消す (通知なし)。
fn clear_template_state() {
    let mut b = bridge();
    b.template_state = None;
    b.template_revision = 0;
}

/// HTTP から Template へ汎用イベントを配送する (`POST /api/template/event`)。
pub fn emit_template_event(name: &str, payload: Value) {
    emit(json!({
        "type": "template-event",
        "name": name,
        "payload": payload,
    }));
}

/// 直近のlayer-shell面一覧を更新する。
pub(crate) fn set_layers_status(json: String) {
    bridge().layers_json = json;
}

/// 直近のlayer-shell面一覧 (未初期化時は空配列)。
pub fn layers_json() -> String {
    let b = bridge();
    if b.layers_json.is_empty() {
        "[]".to_string()
    } else {
        b.layers_json.clone()
    }
}

// ---------------------------------------------------------------------------
// tile (E-1c: カスタムタイル)
// ---------------------------------------------------------------------------

/// 直近のタイル定義一覧を更新する。
pub(crate) fn set_tiles_snapshot(json: String) {
    bridge().tiles_json = json;
}

/// 現在のタイル定義一覧 (未初期化時は空)。
pub(crate) fn tiles_json() -> String {
    let b = bridge();
    if b.tiles_json.is_empty() {
        r#"{"items":[],"count":0}"#.to_string()
    } else {
        b.tiles_json.clone()
    }
}

/// タイル定義の公開JSON (観測用)。
pub(crate) fn tile_specs_json(state: &crate::MistyState) -> String {
    let mut items: Vec<Value> = Vec::new();
    for (id, spec) in state.tiles.global_specs() {
        items.push(tile_spec_json(id, spec, None));
    }
    for (output, map) in state.tiles.per_output_specs() {
        for (id, spec) in map {
            items.push(tile_spec_json(id, spec, Some(output)));
        }
    }
    json!({
        "items": items,
        "count": items.len(),
        "maxTilesPerOutput": crate::tile::MAX_TILES,
    })
    .to_string()
}

/// タイル定義1件のJSON。
fn tile_spec_json(id: &str, spec: &crate::tile::TileSpec, output: Option<&str>) -> Value {
    json!({
        "id": id,
        "output": output,
        "html": spec.html,
        "rect": {
            "x": spec.rect.x,
            "y": spec.rect.y,
            "w": spec.rect.w,
            "h": spec.rect.h,
        },
        "input": spec.input,
        "z": spec.z,
    })
}

/// 直近シーンから `(x,y)` を含む最前面の窓と名前付きMarkを返す。
pub fn hit_test_json(x: f64, y: f64) -> String {
    let scene: Value = {
        let b = bridge();
        serde_json::from_str(&b.hit_scene_json).unwrap_or(Value::Null)
    };
    let contains = |v: &Value| -> bool {
        let (Some(px), Some(py), Some(w), Some(h)) = (
            v["x"].as_f64(),
            v["y"].as_f64(),
            v["w"].as_f64(),
            v["h"].as_f64(),
        ) else {
            return false;
        };
        x >= px && x < px + w && y >= py && y < py + h
    };
    let mark = scene["marks"]
        .as_array()
        .and_then(|a| a.iter().rev().find(|m| contains(m)))
        .and_then(|m| m["name"].as_str())
        .map(|s| s.to_string());
    let window = scene["windows"]
        .as_array()
        .and_then(|a| a.iter().rev().find(|m| contains(m)))
        .cloned();
    json!({"window": window, "mark": mark}).to_string()
}

pub fn take_layout_result() -> Option<String> {
    bridge().layout_result.take()
}

pub fn take_transition_result() -> Option<String> {
    bridge().transition_result.take()
}

impl MistyJs {
    /// `Misty.onFrame` の購読者へ1フレーム分を配送する。`now_ms` は
    /// プロセス起動からの単調ミリ秒 (JS側でdt算出に使う)。
    pub fn run_frame(&mut self, now_ms: f64) {
        if self.runtime.is_none() || !frame_active() {
            return;
        }
        let code = format!("globalThis.__misty_frame && globalThis.__misty_frame({now_ms});");
        let _ = self.exec("misty:frame", code);
    }
}

pub fn set_outputs(infos: Vec<OutputInfo>) {
    bridge().output_infos = infos;
}

pub(crate) fn set_marks_snapshot(json: String) {
    bridge().marks_json = json;
}

pub(crate) fn snapshot_marks_json() -> String {
    let s = bridge().marks_json.clone();
    if s.is_empty() {
        "[]".into()
    } else {
        s
    }
}

/// 最後の描画フレームで有効だったレイヤー状態を保存 (デバッグ用)
pub(crate) fn set_debug_snapshot(json: String) {
    bridge().debug_json = json;
}

pub(crate) fn snapshot_debug_json() -> String {
    let s = bridge().debug_json.clone();
    if s.is_empty() {
        "{}".into()
    } else {
        s
    }
}

/// 修飾キー/ロック状態のスナップショットを保存 (op_misty_keyboard用)
pub(crate) fn set_keyboard_snapshot(json: String) {
    bridge().keyboard_json = json;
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
    let (ux, uy, uw, uh) = bridge().usable;
    let (uw, uh) = if uw <= 0 { (w, h) } else { (uw, uh) };
    serde_json::to_string(&json!({
        "w": w,
        "h": h,
        "usable": { "x": ux, "y": uy, "w": uw, "h": uh },
    }))
    .unwrap_or_else(|_| "{}".into())
}

pub(crate) fn register_sse() -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    bridge().sse.push(tx);
    rx
}

pub fn emit_window_opened(id: u32, title: &str, app_id: &str, pid: i32, cmd: &str) {
    emit(
        json!({ "type": "window-opened", "id": id, "title": title, "appId": app_id, "pid": pid, "cmd": cmd }),
    );
}

/// テーマ変更を通知する (`Misty.theme.on("changed", cb)` / `Misty.on(...)`)。
///
/// `scope` は "global" または出力名。`theme` には現在のテーマ全体のJSON。
pub fn emit_theme_changed(scope: &str, theme: &serde_json::Value) {
    emit(json!({
        "type": "theme-changed",
        "scope": scope,
        "theme": theme,
    }));
}

pub fn emit_window_closed(id: u32) {
    emit(json!({ "type": "window-closed", "id": id }));
}

/// キーバインド `emit:<name>` の配送 (`Misty.on("key", e => ...)` で受ける)。
pub fn emit_key(name: &str) {
    emit(json!({ "type": "key", "name": name }));
}

/// Marksホットスポットの配送 (`Misty.on("mark", e => ...)` で受ける)。
pub fn emit_mark(name: &str) {
    emit(json!({ "type": "mark", "name": name }));
}

/// フォーカス変更の配送 (`Misty.on("window-focused", e => ...)` で受ける)。
pub fn emit_window_focused(id: u32) {
    emit(json!({ "type": "window-focused", "id": id }));
}

pub fn emit_window_updated(id: u32, title: &str, app_id: &str, maximized: bool, fullscreen: bool) {
    emit(
        json!({ "type": "window-updated", "id": id, "title": title, "appId": app_id, "maximized": maximized, "fullscreen": fullscreen }),
    );
}

/// xdg-toplevel-tag のタグ設定を配送 (`Misty.on("window-tagged", e => ...)`)。
pub fn emit_window_tagged(id: u32, tag: &str) {
    emit(json!({ "type": "window-tagged", "id": id, "tag": tag }));
}

/// xdg-toplevel-tag の説明設定を配送 (`Misty.on("window-described", e => ...)`)。
pub fn emit_window_described(id: u32, description: &str) {
    emit(json!({ "type": "window-described", "id": id, "description": description }));
}

/// Ctrl+Alt+左ドラッグの終了位置を配送 (`Misty.on("window-drag-drop", e => ...)`)。
/// グローバル論理座標。JS側で最寄りセル/タイルへスナップする。
pub fn emit_window_drag_drop(id: u32, x: f64, y: f64) {
    emit(json!({ "type": "window-drag-drop", "id": id, "x": x, "y": y }));
}

/// ウィンドウの配置トランジション完了を配送
/// (`Misty.on("window-transition-done", e => ...)` / WebDeskの `windows.transitionDone`)。
pub fn emit_window_transition_done(id: u32, kind: &str) {
    emit(json!({
        "type": "window-transition-done",
        "id": id,
        "kind": kind,
    }));
}

// ---------------------------------------------------------------------------
// 設定ファイル
// ---------------------------------------------------------------------------

/// 現在アクティブなテンプレート (名前, ディレクトリ, 探索ルート)。
#[derive(Clone, Debug)]
pub struct ActiveTemplate {
    pub name: String,
    pub dir: PathBuf,
}

static ACTIVE_TEMPLATE: Mutex<Option<ActiveTemplate>> = Mutex::new(None);

/// アクティブテンプレートの更新を直列化するロック。
///
/// テンプレートの解決は設定の読み込みと独立に走るため、並列テストで
/// 別テストの `MistyJs::new()` が同じグローバルを書き換えることがある。
/// 読み書きを直列化して観測の一貫性を保つ。
static TEMPLATE_LOCK: Mutex<()> = Mutex::new(());

/// 現在アクティブなテンプレート情報 (UI配信ルート算出などに使う)。
pub fn active_template() -> Option<ActiveTemplate> {
    ACTIVE_TEMPLATE.lock().ok().and_then(|g| g.clone())
}

/// テンプレート探索ルート。`$MISTY_TEMPLATE_DIR` (コロン区切り) が最優先。
pub fn template_search_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(d) = std::env::var("MISTY_TEMPLATE_DIR") {
        for r in d.split(':').filter(|s| !s.is_empty()) {
            roots.push(PathBuf::from(r));
        }
    }
    roots.push(PathBuf::from("./templates"));
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
        roots.push(PathBuf::from(xdg).join("misty/templates"));
    } else if let Some(home) = std::env::var_os("HOME") {
        roots.push(PathBuf::from(home).join(".config/misty/templates"));
    }
    roots.push(PathBuf::from("/usr/share/misty/templates"));
    roots.push(PathBuf::from(
        "/run/current-system/sw/share/misty/templates",
    ));
    roots
}

/// テンプレート名がディレクトリ名として安全か。
fn valid_template_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
}

/// 名前からテンプレートを解決し `config.js` のパスを返す。見つかれば
/// アクティブテンプレートとして記録する。
fn resolve_template(name: &str) -> Option<PathBuf> {
    activate_template(&template_search_roots(), name)
}

/// 探索ルート配下からテンプレートを探して、アクティブテンプレートとして記録する。
///
/// 戻り値は `config.js` のパス。所有権検査 (信頼できないファイルは使わない) は
/// 他の設定ファイルと同じ基準で行う。
fn activate_template(roots: &[PathBuf], name: &str) -> Option<PathBuf> {
    let _guard = TEMPLATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    activate_template_locked(roots, name)
}

/// `activate_template` の本体 (ロック保持済みの前提)。
fn activate_template_locked(roots: &[PathBuf], name: &str) -> Option<PathBuf> {
    if !valid_template_name(name) {
        tracing::warn!("invalid template name: {name:?}");
        return None;
    }
    for root in roots {
        let dir = root.join(name);
        let cfg = dir.join("config.js");
        if cfg.is_file() {
            // テンプレート設定も他の設定と同じ所有権検査を通す
            // (検査が場所ごとに違うと抜け道になる)。
            if !config_file_trusted(&cfg) {
                warn_once_untrusted(&cfg, "not owned by you/root, or group/other-writable");
                continue;
            }
            if let Ok(mut g) = ACTIVE_TEMPLATE.lock() {
                *g = Some(ActiveTemplate {
                    name: name.to_string(),
                    dir,
                });
            }
            return Some(cfg);
        }
    }
    None
}

/// アクティブテンプレートを **設定ファイルの出所によらず** 解決する。
///
/// `MISTY_CONFIG` で設定ファイルを明示した場合はテンプレートの探索が
/// スキップされるが、テンプレートの `ui/` はアセット探索ルート
/// (`/ui/` 名前空間) として使う。そのためテンプレート解決は
/// 設定ファイルの解決とは独立に実行する。
pub fn resolve_active_template() {
    let name = std::env::var("MISTY_TEMPLATE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "standard".to_string());
    let name = name.trim().to_string();
    if resolve_template(&name).is_none() && std::env::var("MISTY_TEMPLATE").is_ok() {
        tracing::warn!("template {name:?} not found; falling back");
    }
}

/// `/ui/<path>` の配信ルート (アクティブテンプレートの `ui/`、各探索ルートの
/// `_shared/`、旧 `./samples`)。
pub fn ui_search_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(t) = active_template() {
        roots.push(t.dir.join("ui"));
    }
    for r in template_search_roots() {
        roots.push(r.join("_shared"));
    }
    roots.push(PathBuf::from("./samples"));
    roots
}

/// 利用可能なテンプレート名の一覧 (探索ルート上の `<name>/config.js`)。
pub fn list_templates() -> Vec<String> {
    list_templates_in(&template_search_roots())
}

/// 指定した探索ルート群からテンプレート名を列挙する (`_`/`.` 始まりは除外)。
fn list_templates_in(roots: &[PathBuf]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for root in roots {
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            if name.starts_with('_') || name.starts_with('.') {
                continue;
            }
            if entry.path().join("config.js").is_file() && !names.iter().any(|n| n == name) {
                names.push(name.to_string());
            }
        }
    }
    names.sort();
    names
}

/// テンプレート名の表示名 (例: "my-theme" -> "My Theme")。
pub fn display_name(name: &str) -> String {
    let mut out = String::new();
    for (i, part) in name.split(['-', '_']).filter(|s| !s.is_empty()).enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let mut chars = part.chars();
        if let Some(c) = chars.next() {
            out.extend(c.to_uppercase());
            out.push_str(chars.as_str());
        }
    }
    if out.is_empty() {
        name.to_string()
    } else {
        out
    }
}

/// テンプレートのメタ情報。`template.json` があればその内容で上書きする。
fn template_meta(dir: &std::path::Path, name: &str) -> serde_json::Value {
    let mut v = serde_json::json!({
        "name": name,
        "displayName": display_name(name),
        "dir": dir.display().to_string(),
    });
    if let Ok(s) = std::fs::read_to_string(dir.join("template.json")) {
        if let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(&s) {
            for (k, val) in map {
                v[k] = val;
            }
            v["name"] = serde_json::json!(name);
        }
    }
    v
}

/// 利用可能なテンプレートの詳細一覧 (探索ルート順、名前でdedupe)。
pub fn list_templates_detailed() -> Vec<serde_json::Value> {
    let mut out: Vec<serde_json::Value> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for root in template_search_roots() {
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            if name.starts_with('_') || name.starts_with('.') {
                continue;
            }
            if !entry.path().join("config.js").is_file() || seen.iter().any(|n| n == name) {
                continue;
            }
            seen.push(name.to_string());
            out.push(template_meta(&entry.path(), name));
        }
    }
    out.sort_by(|a, b| {
        a["name"]
            .as_str()
            .unwrap_or("")
            .cmp(b["name"].as_str().unwrap_or(""))
    });
    out
}

/// `templates/_template` を雛形として `<root>/<name>/` を生成する。
pub fn scaffold_template(name: &str) -> Result<PathBuf, String> {
    if !valid_template_name(name) {
        return Err(format!("invalid template name: {name:?}"));
    }
    let scaffold = template_search_roots()
        .into_iter()
        .map(|r| r.join("_template"))
        .find(|p| p.join("config.js").is_file())
        .ok_or_else(|| "template scaffold not found (templates/_template)".to_string())?;
    let root = std::env::var("MISTY_TEMPLATE_DIR")
        .ok()
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .or_else(|| {
            let p = PathBuf::from("./templates");
            p.is_dir().then_some(p)
        })
        .ok_or_else(|| {
            "no templates directory to write to (create ./templates or set MISTY_TEMPLATE_DIR)"
                .to_string()
        })?;
    let dest = root.join(name);
    if dest.exists() {
        return Err(format!("already exists: {}", dest.display()));
    }
    copy_template_dir(&scaffold, &dest, name).map_err(|e| e.to_string())?;
    Ok(dest)
}

/// 雛形ディレクトリを再帰コピーし、`{{name}}` / `{{displayName}}` を展開する。
fn copy_template_dir(
    src: &std::path::Path,
    dst: &std::path::Path,
    name: &str,
) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let ft = entry.file_type()?;
        let to = dst.join(entry.file_name());
        if ft.is_dir() {
            copy_template_dir(&entry.path(), &to, name)?;
        } else {
            match std::fs::read_to_string(entry.path()) {
                Ok(text) => {
                    let filled = text
                        .replace("{{name}}", name)
                        .replace("{{displayName}}", &display_name(name));
                    std::fs::write(&to, filled)?;
                }
                Err(_) => {
                    std::fs::copy(entry.path(), &to)?;
                }
            }
        }
    }
    Ok(())
}

/// 設定ファイルの解決順:
///   `$MISTY_CONFIG` (ファイル) >
///   `$MISTY_TEMPLATE` / 既定テンプレート (`standard`) >
///   `./misty.js` > `~/.config/misty/compositor.js` >
///   `./templates/standard/config.js`
/// UX テンプレート (`standard` 等) はコアへ同梱せず、探索ルート
/// (`$MISTY_TEMPLATE_DIR` 等) から実行時に解決する。
/// 見つからない場合は None を返し、Rust の内蔵フォールバックで起動する。
/// `MISTY_CONFIG` が明示されていて存在しない場合はフォールバックせず None を返す
/// (別設定を勝手に読む/一時的な消失で既定へ戻るのを防ぐ)。
pub fn config_path() -> Option<PathBuf> {
    static MISSING_CONFIG_WARN: std::sync::Once = std::sync::Once::new();
    if let Some(p) = std::env::var_os("MISTY_CONFIG") {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
        MISSING_CONFIG_WARN.call_once(|| {
            tracing::warn!("MISTY_CONFIG={p:?} not found; config unavailable");
        });
        return None;
    }

    // テンプレート選択 ($MISTY_TEMPLATE、未指定なら standard)。
    let template = std::env::var("MISTY_TEMPLATE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "standard".to_string());
    let template = template.trim().to_string();
    match resolve_template(&template) {
        Some(cfg) => {
            tracing::debug!("template: {template}");
            return Some(cfg);
        }
        None => {
            if std::env::var("MISTY_TEMPLATE").is_ok() {
                tracing::warn!("template {template:?} not found; falling back");
            }
        }
    }

    // CWD相対の設定は、他ユーザーが置いたファイルによる任意コード実行を避けるため
    // 信頼できる場合のみ読む。`MISTY_TRUST_CWD=1` を明示するか、ファイルが自分所有で
    // group/other書き込み不可なら読む。
    let trust_cwd = trust_cwd_enabled();
    let cwd_config = |p: &std::path::Path| -> Option<PathBuf> {
        if !p.is_file() {
            return None;
        }
        if trust_cwd || config_file_trusted(p) {
            return Some(p.to_path_buf());
        }
        warn_once_untrusted_cwd(p);
        None
    };
    if let Some(p) = cwd_config(std::path::Path::new("./misty.js")) {
        return Some(p);
    }
    if let Some(home) = std::env::var_os("HOME") {
        let p = PathBuf::from(home).join(".config/misty/compositor.js");
        // $HOME 配下も所有権検査を通す (CWD だけ検査すると非対称になる)。
        if p.is_file() {
            if config_file_trusted(&p) {
                return Some(p);
            }
            warn_once_untrusted(&p, "not owned by you/root, or group/other-writable");
        }
    }
    // リポジトリ直下での開発時フォールバック。
    // 無ければ設定なし (None) として Rust フォールバックで起動する。
    if let Some(p) = cwd_config(std::path::Path::new("./templates/standard/config.js")) {
        return Some(p);
    }
    None
}

/// 設定ファイルを読み込んで信頼できるか (所有権検査の唯一の判定点)。
///
/// - group/other が書き込めるファイルは他ユーザーが改変できるので信頼しない
/// - 所有者は本人か root のみ
///   (root 所有の読み取り専用ファイル = システム管理者が配置したもので、
///   本人所有のファイルより信頼度は下がらない)
///
/// テンプレート設定・CWD相対設定・`$HOME` 設定・import したJSで
/// 共通してこの判定を使う。検査が場所ごとに違うと抜け道になる。
fn config_file_trusted(path: &std::path::Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if meta.mode() & 0o022 != 0 {
        return false;
    }
    let euid = unsafe { libc::geteuid() } as u32;
    meta.uid() == euid || meta.uid() == 0
}

/// `MISTY_TRUST_CWD=1` で CWD 相対の信頼検査を無効化できるか。
fn trust_cwd_enabled() -> bool {
    std::env::var("MISTY_TRUST_CWD")
        .map(|v| v == "1")
        .unwrap_or(false)
}

/// 信頼できない設定を無視したことを一度だけ警告する。
fn warn_once_untrusted(path: &std::path::Path, hint: &str) {
    static WARNED: std::sync::Once = std::sync::Once::new();
    WARNED.call_once(|| {
        tracing::warn!("ignoring untrusted config {path:?} ({hint})");
    });
}

/// 信頼できないCWD設定を無視したことを一度だけ警告する。
fn warn_once_untrusted_cwd(path: &std::path::Path) {
    warn_once_untrusted(path, "set MISTY_TRUST_CWD=1 to allow");
}

/// 設定ファイルの変更検出用シグネチャ (path, 内容ハッシュ)。
/// mtime+sizeでは同サイズの高速編集を取りこぼすため内容をハッシュする。
/// 存在しない/読めない場合はNone (呼び出し側はリロードしない)。
///
/// `//@misty-import` で読み込まれるファイルも対象にする。
/// (ライブラリのJSだけ編集した場合はメインファイルが変わらないため、
///  昔のままではホットリロードが働かなかった。)
pub fn config_signature() -> Option<(PathBuf, u64)> {
    let path = config_path()?;
    let mut files = Vec::new();
    collect_import_files(&path, &mut files, 0);
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for f in &files {
        f.hash(&mut hasher);
        match std::fs::read(f) {
            Ok(contents) => contents.hash(&mut hasher),
            // 読めないファイルは「読めない」こと自体をシグネチャに含める。
            Err(_) => 0u8.hash(&mut hasher),
        }
    }
    Some((path, hasher.finish()))
}

/// `//@misty-import` の参照を再帰的に辿り、依存ファイル一覧を集める。
/// 正規化済みパスで重複排除する (循環参照でも無限再帰しない)。
fn collect_import_files(path: &std::path::Path, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > 16 {
        return;
    }
    let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if out.contains(&canon) {
        return;
    }
    out.push(canon);
    let Ok(code) = std::fs::read_to_string(path) else {
        return;
    };
    let base = path.parent().unwrap_or_else(|| std::path::Path::new("."));
    for line in code.lines() {
        let t = line.trim_start();
        if let Some(rest) = t.strip_prefix("//@misty-import") {
            let rel = rest.trim().trim_matches(|c| c == '"' || c == '\'').trim();
            if rel.is_empty() {
                continue;
            }
            collect_import_files(&base.join(rel), out, depth + 1);
        }
    }
}

/// テンプレートJSの `//@misty-import "./x.js"` を再帰展開する。
///
/// ディレクティブ行を参照先ファイルの内容で置き換える (ビルド手順不要の
/// モジュール化)。参照パスはそのファイルからの相対。循環はスキップ、
/// 深さ上限16。展開できなかった参照はエラーとして返す。
///
/// 同じファイルは**一度だけ**展開される (同一スコープで `const` を二重に
/// 宣言しないため)。2つ目の import は黙って空になる。
fn resolve_template_imports(base: &std::path::Path, code: &str) -> (String, Vec<String>) {
    let mut errors = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let out = expand_imports(base, code, 0, &mut seen, &mut errors);
    // import先とメイン設定が同じ名前を宣言すると、JS 字句スコープの
    // `const`/`let`/`class` が衝突して設定全体が実行不能になる。重複した
    // 識別子だけを `var` 相当へ緩め、固有な宣言は lexical declaration のまま保つ。
    let out = deduplicate_lexical_declarations(&out);
    (out, errors)
}

fn expand_imports(
    base: &std::path::Path,
    code: &str,
    depth: usize,
    seen: &mut std::collections::HashSet<PathBuf>,
    errors: &mut Vec<String>,
) -> String {
    if depth > 16 {
        errors.push("misty-import: depth limit exceeded".to_string());
        return String::new();
    }
    let mut out = String::with_capacity(code.len());
    for line in code.lines() {
        let t = line.trim_start();
        if let Some(rest) = t.strip_prefix("//@misty-import") {
            let rel = rest.trim().trim_matches(|c| c == '"' || c == '\'').trim();
            if rel.is_empty() {
                errors.push("misty-import: missing path".to_string());
                out.push('\n');
                continue;
            }
            let path = base.join(rel);
            let canon = path.canonicalize().unwrap_or_else(|_| path.clone());
            if !seen.insert(canon) {
                // 既読 (循環含む) はスキップ。
                out.push('\n');
                continue;
            }
            // import されたJSも実行されるので、メイン設定と同じ所有権検査を
            // 通す (検査が場所ごとに違うと抜け道になる)。
            if !trust_cwd_enabled() && !config_file_trusted(&path) {
                errors.push(format!(
                    "misty-import: untrusted file (not owned by you/root, or group/other-writable): {}",
                    path.display()
                ));
                out.push('\n');
                continue;
            }
            match std::fs::read_to_string(&path) {
                Ok(src) => {
                    let sub_base = path.parent().unwrap_or(base).to_path_buf();
                    out.push_str(&expand_imports(&sub_base, &src, depth + 1, seen, errors));
                    if !out.ends_with('\n') {
                        out.push('\n');
                    }
                }
                Err(e) => {
                    errors.push(format!("misty-import not found: {} ({e})", path.display()));
                    out.push('\n');
                }
            }
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// 構文検証用のV8 isolateをTokio context内で生成・実行する。
///
/// deno_core 0.412はisolate生成時のTokio handleを記録する。context外で生成すると、
/// V8の遅延GCタスクが登録済みhandleを見つけられず`process::abort()`する。
/// 構文検証専用isolateも、生成からdropまで同じlifetimeのTokio runtimeを維持する。
fn with_syntax_check_runtime<T>(
    f: impl FnOnce(&mut deno_core::JsRuntime) -> T,
) -> Result<T, String> {
    let tokio_rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("tokio runtime unavailable: {e}"))?;
    let guard = tokio_rt.enter();
    let mut runtime = deno_core::JsRuntime::new(deno_core::RuntimeOptions::default());
    let result = f(&mut runtime);
    // isolateのdropでplatform registryからentryを消す前に、runtimeとcontextを
    // 生き。让V8 background threadが孤立したhandleへpostできないようにする。
    drop(runtime);
    drop(guard);
    drop(tokio_rt);
    Ok(result)
}

/// 構文検証用に、async function の body としてJSをコンパイルする。
///
/// `AsyncFunction` コンストラクタは body を実行せず構文だけ検証するため、
/// 副作用は発生しない。トップレベル `await` も有効なので、実行時設定と
/// `--check-template` の構文条件がずれない。
fn syntax_check_async(code: &str) -> Result<(), String> {
    let src = serde_json::to_string(code).map_err(|e| e.to_string())?;
    with_syntax_check_runtime(|rt| {
        rt.execute_script(
            "misty:check-syntax-async",
            format!("new (Object.getPrototypeOf(async function() {{}}).constructor)({src});"),
        )
        .map(|_| ())
        .map_err(|e| e.exception_message)
    })
    .and_then(|result| result)
}

/// V8の重複宣言エラーから識別子名を取り出す。
fn duplicate_identifier(message: &str) -> Option<String> {
    for quote in ['\'', '"'] {
        let marker = format!("Identifier {quote}");
        let Some(start) = message.find(&marker) else {
            continue;
        };
        let rest = &message[start + marker.len()..];
        let Some(end) = rest.find(quote) else {
            continue;
        };
        let name = &rest[..end];
        let suffix = &rest[end..];
        if !name.is_empty() && suffix.contains("already") && suffix.contains("declared") {
            return Some(name.to_string());
        }
    }
    None
}

/// JSコード中の識別子/記号を軽量に列挙する。
///
/// import 重複の缓和に必要な `const`/`let`/`class` と宣言名だけを見るため、
/// JavaScriptの完全なパーサではなく文字列・コメント・テンプレート・正規表現を
/// スキップする 字句スキanner を使う。バイト位置は元の文字列と一致する。
#[derive(Debug, Clone)]
struct JsCodeToken {
    start: usize,
    end: usize,
    text: String,
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'$' || b >= 0x80
}

fn is_ident_continue(b: u8) -> bool {
    is_ident_start(b) || b.is_ascii_digit()
}

fn skip_js_string(bytes: &[u8], mut i: usize, quote: u8) -> usize {
    i += 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i = (i + 2).min(bytes.len()),
            b if b == quote => return i + 1,
            _ => i += 1,
        }
    }
    i
}

fn skip_js_template(bytes: &[u8], mut i: usize) -> usize {
    i += 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i = (i + 2).min(bytes.len()),
            b'`' => return i + 1,
            b'$' if i + 1 < bytes.len() && bytes[i + 1] == b'{' => {
                // ${...} の中もテンプレート文字列とコメントを見積もる。
                i += 2;
                let mut depth = 1usize;
                while i < bytes.len() && depth > 0 {
                    match bytes[i] {
                        b'\\' => i = (i + 2).min(bytes.len()),
                        b'\'' | b'"' => {
                            i = skip_js_string(bytes, i, bytes[i]);
                        }
                        b'`' => i = skip_js_template(bytes, i),
                        b'{' => {
                            depth += 1;
                            i += 1;
                        }
                        b'}' => {
                            depth -= 1;
                            i += 1;
                        }
                        _ => i += 1,
                    }
                }
            }
            _ => i += 1,
        }
    }
    i
}

fn skip_js_regex(bytes: &[u8], mut i: usize) -> usize {
    i += 1;
    let mut in_class = false;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i = (i + 2).min(bytes.len()),
            b'[' => {
                in_class = true;
                i += 1;
            }
            b']' => {
                in_class = false;
                i += 1;
            }
            b'/' if !in_class => {
                i += 1;
                while i < bytes.len() && is_ident_continue(bytes[i]) {
                    i += 1;
                }
                return i;
            }
            b'\n' | b'\r' => return i,
            _ => i += 1,
        }
    }
    i
}

/// 直前のトークンから `/` が正規表現の先頭かを推測する。
fn slash_can_start_regex(previous: Option<&str>) -> bool {
    let Some(prev) = previous else {
        return true;
    };
    matches!(
        prev,
        "(" | "["
            | "{"
            | ","
            | ";"
            | ":"
            | "="
            | "=>"
            | "!"
            | "?"
            | "+"
            | "-"
            | "*"
            | "/"
            | "%"
            | "&"
            | "|"
            | "^"
            | "~"
            | "<"
            | ">"
            | "=="
            | "!="
            | "==="
            | "!=="
            | "<="
            | ">="
            | "+="
            | "-="
            | "*="
            | "/="
            | "%="
            | "&&"
            | "||"
            | "**"
            | "..."
            | "return"
            | "throw"
            | "case"
            | "delete"
            | "void"
            | "typeof"
            | "instanceof"
            | "in"
            | "of"
            | "yield"
            | "await"
    )
}

fn js_code_tokens(code: &str) -> Vec<JsCodeToken> {
    let bytes = code.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        if b == b'\'' || b == b'"' {
            i = skip_js_string(bytes, i, b);
            continue;
        }
        if b == b'`' {
            i = skip_js_template(bytes, i);
            continue;
        }
        if is_ident_start(b) {
            let start = i;
            i += 1;
            while i < bytes.len() && is_ident_continue(bytes[i]) {
                i += 1;
            }
            tokens.push(JsCodeToken {
                start,
                end: i,
                text: code[start..i].to_string(),
            });
            continue;
        }
        if b.is_ascii_digit() {
            i += 1;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'.' || bytes[i] == b'_')
            {
                i += 1;
            }
            continue;
        }
        if b == b'/' && slash_can_start_regex(tokens.last().map(|t| t.text.as_str())) {
            i = skip_js_regex(bytes, i);
            continue;
        }
        tokens.push(JsCodeToken {
            start: i,
            end: i + 1,
            text: code[i..i + 1].to_string(),
        });
        i += 1;
    }
    tokens
}

/// 宣言が束縛する destructuring pattern の終端を探す。
fn pattern_end(tokens: &[JsCodeToken], start: usize) -> Option<usize> {
    let opener = tokens.get(start)?.text.as_str();
    if opener != "{" && opener != "[" {
        return None;
    }
    let mut depth = 0usize;
    for (idx, token) in tokens.iter().enumerate().skip(start) {
        match token.text.as_str() {
            "{" | "[" => depth += 1,
            "}" | "]" => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

/// class 式 ( `const C = class C {}` ) と class 宣言を区別する。
fn is_class_declaration(tokens: &[JsCodeToken], index: usize) -> bool {
    let Some(prev) = index.checked_sub(1).and_then(|i| tokens.get(i)) else {
        return true;
    };
    !matches!(
        prev.text.as_str(),
        "=" | "("
            | "["
            | ","
            | ":"
            | "?"
            | "=>"
            | "+"
            | "-"
            | "*"
            | "/"
            | "%"
            | "&"
            | "|"
            | "^"
            | "!"
            | "<"
            | ">"
            | "return"
            | "yield"
            | "await"
            | "default"
    )
}

/// 指定した識別子を宣言する lexical declaration を `var` 相当へ変換する。
///
/// `const`/`let` は `var` へ、`class` は `var Name = class Name` へ変換する。
/// これにより同じスコープで宣言が複数あってもJSの `var` 再宣言規則により
/// 構文エラーにならない。文字列・コメント・正規表現は変更しない。
fn relax_lexical_declaration(code: &str, name: &str) -> String {
    let tokens = js_code_tokens(code);
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    for (idx, token) in tokens.iter().enumerate() {
        match token.text.as_str() {
            "const" | "let" => {
                // `obj.let` のようなプロパティ名は宣言ではない。
                if idx > 0 && tokens[idx - 1].text == "." {
                    continue;
                }
                let Some(next) = tokens.get(idx + 1) else {
                    continue;
                };
                let binds_name = if next.text == name {
                    true
                } else if next.text == "{" || next.text == "[" {
                    let Some(end) = pattern_end(&tokens, idx + 1) else {
                        continue;
                    };
                    tokens[idx + 2..end].iter().any(|t| t.text == name)
                } else {
                    false
                };
                if binds_name {
                    edits.push((token.start, token.end, "var".to_string()));
                }
            }
            "class" => {
                if !is_class_declaration(&tokens, idx) {
                    continue;
                }
                let Some(next) = tokens.get(idx + 1) else {
                    continue;
                };
                if next.text != name {
                    continue;
                }
                edits.push((token.start, next.end, format!("var {name} = class {name}")));
            }
            _ => {}
        }
    }
    if edits.is_empty() {
        return code.to_string();
    }
    edits.sort_by_key(|edit| edit.0);
    let mut out = String::with_capacity(code.len());
    let mut cursor = 0usize;
    for (start, end, replacement) in edits {
        if start < cursor || end > code.len() {
            continue;
        }
        out.push_str(&code[cursor..start]);
        out.push_str(&replacement);
        cursor = end;
    }
    out.push_str(&code[cursor..]);
    out
}

/// import展開後の lexical declaration 重複を緩和する。
///
/// V8自身に構文を診断させ、`already been declared` の識別子だけを対象にする。
/// 構文エラーが別 reasons の場合はコードを変更せず、既存の検証へ渡す。
fn deduplicate_lexical_declarations(code: &str) -> String {
    let mut current = code.to_string();
    // 1つのファイルに複数の重複識別子があっても対応できるよう、有限回で再試行する。
    for _ in 0..32 {
        let Err(message) = syntax_check_async(&current) else {
            break;
        };
        let Some(name) = duplicate_identifier(&message) else {
            break;
        };
        let next = relax_lexical_declaration(&current, &name);
        if next == current {
            break;
        }
        current = next;
    }
    current
}

/// 既知の `Misty.*` メンバ (boot.js)。静的検証で未知APIを弾く。
const KNOWN_MISTY_MEMBERS: &[&str] = &[
    "version",
    "capabilities",
    "ready",
    "log",
    "env",
    "reducedMotion",
    "windows",
    "output",
    "outputs",
    "modifiers",
    "spawn",
    "closeActive",
    "close",
    "focus",
    "blur",
    "configure",
    "sleep",
    "setInterval",
    "onFrame",
    "ease",
    "tween",
    "timeline",
    "cancelTimeline",
    "setKeybinds",
    "dom",
    "setOverlay",
    "setLayer",
    "setInputPolicy",
    "setInputCapture",
    "setWindowRules",
    "setWindowFlags",
    "setWorkspace",
    "hitTest",
    "relayout",
    "setOverlayFor",
    "setLayerFor",
    "setTile",
    "setTileFor",
    "setTheme",
    "setThemeFor",
    "setMarks",
    "setInspect",
    "saveState",
    "loadState",
    "publishTemplateState",
    "layout",
    "apps",
    "theme",
    "stats",
    "on",
];

/// `Misty.<ident>` の識別子を列挙する (最初の `Misty.` 出現のみ)。
fn scan_misty_members(code: &str) -> Vec<String> {
    let bytes = code.as_bytes();
    let needle = b"Misty.";
    let mut out = Vec::new();
    let mut i = 0;
    while i + needle.len() < bytes.len() {
        if &bytes[i..i + needle.len()] == needle {
            let mut j = i + needle.len();
            while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                j += 1;
            }
            if j > i + needle.len() {
                out.push(code[i + needle.len()..j].to_string());
            }
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

/// `new Function` でコンパイルだけ行い構文を検証する (実行はしない)。
fn syntax_check(code: &str) -> Result<(), String> {
    let src = serde_json::to_string(code).map_err(|e| e.to_string())?;
    with_syntax_check_runtime(|rt| {
        rt.execute_script("misty:check-syntax", format!("new Function({src});"))
            .map(|_| ())
            .map_err(|e| e.exception_message)
    })
    .and_then(|result| result)
}

/// `--check-template` の対象を解決する。
/// 代表: パス (`./x.js`) か テンプレート名 (`atlas`)。
fn resolve_check_target(target: &str) -> Option<(PathBuf, Option<PathBuf>)> {
    let p = std::path::Path::new(target);
    if target.ends_with(".js") || target.contains('/') {
        return p
            .is_file()
            .then(|| (p.to_path_buf(), p.parent().map(|d| d.to_path_buf())));
    }
    for root in template_search_roots() {
        let dir = root.join(target);
        let cfg = dir.join("config.js");
        if cfg.is_file() {
            return Some((cfg, Some(dir)));
        }
    }
    None
}

/// ざっくりした semver 比較 (`a < b` なら true)。数値以外は0扱い。
fn valid_semver(value: &str) -> bool {
    let parts: Vec<&str> = value.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
}

fn semver_lt(a: &str, b: &str) -> bool {
    let pa: Vec<u64> = a.split('.').map(|s| s.parse().unwrap_or(0)).collect();
    let pb: Vec<u64> = b.split('.').map(|s| s.parse().unwrap_or(0)).collect();
    for i in 0..pa.len().max(pb.len()) {
        let x = pa.get(i).copied().unwrap_or(0);
        let y = pb.get(i).copied().unwrap_or(0);
        if x != y {
            return x < y;
        }
    }
    false
}

/// テンプレート/設定JSを起動せずに検証する。
/// 構文エラー、未知の `Misty.*`、`template.json` の不備を報告する。
pub fn check_template(target: &str) -> Result<(), Vec<String>> {
    let (config_path, template_dir) = resolve_check_target(target)
        .ok_or_else(|| vec![format!("template/config not found: {target}")])?;
    let raw = std::fs::read_to_string(&config_path)
        .map_err(|e| vec![format!("read {}: {e}", config_path.display())])?;
    let base = config_path
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."));
    let (code, mut issues) = resolve_template_imports(base, &raw);
    if let Err(e) = syntax_check(&code) {
        issues.push(format!("syntax error: {e}"));
    }
    for name in scan_misty_members(&code) {
        if !KNOWN_MISTY_MEMBERS.contains(&name.as_str()) {
            issues.push(format!("unknown API: Misty.{name}"));
        }
    }
    if let Some(dir) = &template_dir {
        let tj = dir.join("template.json");
        if tj.is_file() {
            match std::fs::read_to_string(&tj)
                .ok()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            {
                Some(v) => {
                    if v.get("name").and_then(|x| x.as_str()).is_none() {
                        issues.push("template.json: missing \"name\"".to_string());
                    }
                    // 任意: requires { api, minVersion } の互換チェック。
                    if let Some(req) = v.get("requires") {
                        if let Some(req) = req.as_object() {
                            if let Some(api) = req.get("api") {
                                if api.as_i64() != Some(1) {
                                    issues.push(format!(
                                        "template.json: requires api {api}, compositor api is 1"
                                    ));
                                }
                            }
                            if let Some(minv) = req.get("minVersion") {
                                match minv.as_str() {
                                    Some(minv) if valid_semver(minv) => {
                                        if semver_lt(env!("CARGO_PKG_VERSION"), minv) {
                                            issues.push(format!(
                                                "template.json: requires compositor >= {minv}, got {}",
                                                env!("CARGO_PKG_VERSION")
                                            ));
                                        }
                                    }
                                    Some(minv) => issues.push(format!(
                                        "template.json: invalid requires.minVersion '{minv}' (expected X.Y.Z)"
                                    )),
                                    None => issues.push(
                                        "template.json: requires.minVersion must be a string"
                                            .to_string(),
                                    ),
                                }
                            }
                        } else {
                            issues.push("template.json: requires must be an object".to_string());
                        }
                    }
                }
                None => issues.push("template.json: invalid JSON".to_string()),
            }
        }
    }
    if issues.is_empty() {
        Ok(())
    } else {
        Err(issues)
    }
}

/// JS実行エラーの記録先。
#[derive(Clone, Copy, PartialEq, Eq)]
enum ErrorScope {
    /// 履歴リングのみ (実行時エラー)。
    History,
    /// 履歴リングと「現在の設定エラー」の両方 (設定の読み込み/評価失敗)。
    Current,
}

fn run_config_code(js: &mut MistyJs, name: &'static str, code: String) {
    // 購読の重複登録を避けるため、設定実行前にリセットする
    if js
        .exec(
            "misty:reset-handlers",
            "__misty_reset_handlers();".to_string(),
        )
        .is_err()
    {
        return;
    }
    // 設定の評価失敗は「現在の設定エラー」として記録する。overlayの
    // "config error" バナーはこの現在エラーだけを参照する。
    match js.exec_scoped(name, code, ErrorScope::Current) {
        Ok(()) => tracing::info!("JS config loaded ({name})"),
        Err(e) => tracing::warn!("JS config failed ({name}): {e:?}"),
    }
}

// ---------------------------------------------------------------------------
// ランタイム所有者
// ---------------------------------------------------------------------------

pub struct MistyJs {
    runtime: Option<deno_core::JsRuntime>,
    /// 非同期op駆動用。current-threadのみ (メインスレッド専用)。
    tokio_rt: Option<tokio::runtime::Runtime>,
}

impl MistyJs {
    pub fn new() -> Self {
        // アクティブテンプレートは設定ファイルの出所 (既定/ `$MISTY_CONFIG`/
        // `--config`) によらず解決する。テンプレートの `ui/` はアセット
        // 探索ルートとして使われるため。
        resolve_active_template();
        clear_template_state();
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
                JS_RUNTIME_OK.store(false, Ordering::Relaxed);
                return disabled;
            }
        };
        // deno_coreはアイソレート生成時にtokioコンテキスト有無を記録し、無いと
        // 遅延タスク (Misty.sleep等) でpanicする。生成前にリアクタへ入っておく。
        let runtime = {
            let _guard = tokio_rt.enter();
            deno_core::JsRuntime::new(deno_core::RuntimeOptions {
                extensions: vec![misty_ext::init()],
                ..Default::default()
            })
        };
        let mut this = Self {
            runtime: Some(runtime),
            tokio_rt: Some(tokio_rt),
        };

        let js = match this.exec("misty:boot", include_str!("boot.js").to_string()) {
            Ok(()) => {
                tracing::info!("JS runtime booted (deno_core, async enabled)");
                this.load_config_file();
                // 往復テスト用: MISTY_JS_TEST=1 のときJSからfootを起動する
                if crate::env_flag("MISTY_JS_TEST") {
                    let test = r#"
                        (async () => {
                            await Misty.sleep(150);
                            Misty.spawn("foot");
                            console.log("[misty:js] test spawn requested (after sleep)");
                        })();
                    "#
                    .to_string();
                    if let Err(e) = this.exec("misty:test", test) {
                        tracing::warn!("JS test script failed: {e:?}");
                    }
                }
                this
            }
            Err(e) => {
                tracing::warn!("JS boot failed, continuing without JS: {e:?}");
                disabled
            }
        };
        JS_RUNTIME_OK.store(js.runtime.is_some(), Ordering::Relaxed);
        js
    }

    pub fn is_enabled(&self) -> bool {
        self.runtime.is_some()
    }

    /// スクリプト実行の唯一の窓口。必ずtokioリアクタ内で実行する。
    /// (deno_core 0.412のopドライバはasync opを呼び出し時に即時pollするため、
    ///  リアクタ無しではop_misty_sleep等のfuture生成時にpanicする)
    fn exec(&mut self, name: &'static str, code: String) -> anyhow::Result<()> {
        self.exec_scoped(name, code, ErrorScope::History)
    }

    /// [`Self::exec`] の記録先を指定する版。
    ///
    /// `ErrorScope::Current` は設定の読み込み/評価にだけ使う。失敗は履歴
    /// リングへ残し、同時に「現在の設定エラー」としても記録する。
    fn exec_scoped(
        &mut self,
        name: &'static str,
        code: String,
        scope: ErrorScope,
    ) -> anyhow::Result<()> {
        let run = |runtime: &mut deno_core::JsRuntime| {
            runtime
                .execute_script(name, code)
                .map(|_| ())
                .map_err(|e| anyhow::anyhow!("{e:?}"))
        };
        let result = match (self.runtime.as_mut(), self.tokio_rt.as_ref()) {
            (Some(runtime), Some(rt)) => rt.block_on(async { run(runtime) }),
            (Some(runtime), None) => run(runtime),
            (None, _) => Err(anyhow::anyhow!("JS runtime disabled")),
        };
        if let Err(e) = &result {
            let message = format!("{name}: {e:?}");
            match scope {
                ErrorScope::History => record_error(message),
                ErrorScope::Current => record_config_error(message),
            }
        }
        result
    }

    /// 設定ファイルを(再)読み込みする。
    ///
    /// 再読込のたびに「現在の設定エラー」を消してから評価し直す。直前の失敗は
    /// 履歴リングへ残るので、overlayの "config error" バナーだけ解消される。
    pub fn load_config_file(&mut self) {
        if self.runtime.is_none() {
            return;
        }
        clear_current_errors();
        match config_path() {
            Some(path) => match std::fs::read_to_string(&path) {
                Ok(code) => {
                    // `//@misty-import` を展開してから評価する (テンプレートの分割)。
                    let base = path
                        .parent()
                        .unwrap_or_else(|| std::path::Path::new("."))
                        .to_path_buf();
                    let (code, errs) = resolve_template_imports(&base, &code);
                    for e in errs {
                        tracing::warn!("{e}");
                        record_config_error(e);
                    }
                    run_config_code(self, "misty:config", code)
                }
                Err(e) => {
                    tracing::warn!("JS config read failed ({path:?}): {e}");
                    record_config_error(format!("config read failed ({path:?}): {e}"));
                }
            },
            None => {
                tracing::info!("no JS config file, using Rust fallback");
            }
        }
    }

    pub fn reload_config(&mut self) {
        tracing::info!("reloading JS config");
        // 新設定は Template 状態を再公開する。ホストが古い状態を保持しないよう
        // リロード境界をイベントで知らせる。
        reset_template_state_for_reload();
        self.load_config_file();
    }

    /// デバッグ用に任意のJS式を評価し、JSON文字列を返す (`/api/eval`)。
    /// 例外はErrとして返し、リングバッファにも記録する。
    pub fn eval_expr(&mut self, code: &str) -> Result<String, String> {
        if self.runtime.is_none() {
            return Err("JS runtime disabled".into());
        }
        bridge().hook_results.remove("__eval");
        let code = serde_json::to_string(code).map_err(|e| e.to_string())?;
        let script = format!(
            "Deno.core.ops.op_misty_hook_result(\"__eval\", JSON.stringify((() => {{ return eval({code}); }})() ?? null));"
        );

        // evalだけは無限ループでメインループを止めないようwatchdogで打ち切る。
        const EVAL_TIMEOUT: Duration = Duration::from_secs(2);
        const EVAL_MAX_OUTPUT: usize = 1 << 20;
        let handle = self
            .runtime
            .as_mut()
            .expect("runtime checked above")
            .v8_isolate()
            .thread_safe_handle();
        let done = Arc::new(AtomicBool::new(false));
        let timed_out = Arc::new(AtomicBool::new(false));
        let watchdog = {
            let handle = handle.clone();
            let done = done.clone();
            let timed_out = timed_out.clone();
            std::thread::spawn(move || {
                let deadline = Instant::now() + EVAL_TIMEOUT;
                while !done.load(Ordering::Relaxed) {
                    if Instant::now() >= deadline {
                        timed_out.store(true, Ordering::Relaxed);
                        handle.terminate_execution();
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            })
        };
        let result = self.exec("misty:eval", script);
        done.store(true, Ordering::Relaxed);
        let _ = watchdog.join();
        // 打ち切った場合は次回実行のために解除する。
        handle.cancel_terminate_execution();
        result.map_err(|e| {
            if timed_out.load(Ordering::Relaxed) {
                format!("eval timed out after {EVAL_TIMEOUT:?}")
            } else {
                format!("{e:?}")
            }
        })?;
        let out = bridge()
            .hook_results
            .remove("__eval")
            .unwrap_or_else(|| "null".into());
        if out.len() > EVAL_MAX_OUTPUT {
            return Err(format!(
                "eval result too large ({} bytes, max {EVAL_MAX_OUTPUT})",
                out.len()
            ));
        }
        Ok(out)
    }

    /// JSのレイアウト関数に配置計算を依頼する。
    /// 設定が未定義・失敗時はNone (呼び出し側がRustグリッドにフォールバック)。
    /// 第3引数に出力一覧を渡す (旧2引数設定とも互換。余分な引数は無視される)。
    pub fn request_layout(
        &mut self,
        windows_json: &str,
        output_json: &str,
        outputs_json: &str,
    ) -> Option<String> {
        self.runtime.as_ref()?;
        // 前回の残骸を捨てる
        take_layout_result();
        let code = format!("__misty_request_layout({windows_json},{output_json},{outputs_json});");
        if let Err(e) = self.exec("misty:layout", code) {
            tracing::warn!("JS layout call failed: {e:?}");
            return None;
        }
        take_layout_result()
    }

    /// JSのトランジションフックに個別指定を問い合わせる。
    /// 未定義・失敗・null時はNone (呼び出し側が全体設定を使う)。
    pub fn request_transition(&mut self, kind: &str, win_json: &str) -> Option<String> {
        self.runtime.as_ref()?;
        take_transition_result();
        let code = format!("__misty_request_transition({kind:?},{win_json});");
        if let Err(e) = self.exec("misty:transition", code) {
            tracing::warn!("JS transition call failed: {e:?}");
            return None;
        }
        take_transition_result().filter(|s| s != "null" && !s.is_empty())
    }

    /// 汎用フック `__misty_on_<name>(args...)` を呼び、戻りJSONを返す。
    /// `args_json` はカンマ区切りのJSON引数列 (例: `{...}` や `"open",{...}`)。
    /// 未定義・失敗・null時はNone。
    pub fn call_hook(&mut self, name: &str, args_json: &str) -> Option<String> {
        self.runtime.as_ref()?;
        bridge().hook_results.remove(name);
        let code = format!(
            "__misty_hook({name:?}{}{});",
            if args_json.is_empty() { "" } else { "," },
            args_json
        );
        if let Err(e) = self.exec("misty:hook", code) {
            tracing::warn!("JS hook '{name}' call failed: {e:?}");
            return None;
        }
        bridge()
            .hook_results
            .remove(name)
            .filter(|s| s != "null" && !s.is_empty())
    }

    /// per-windowスタイル (`__misty_on_style`) に問い合わせる。
    /// 窓のJSON (`{id,title,appId,active,maximized,fullscreen}`) を渡し、
    /// `{effects:{...},window:{...}}` を返す。
    pub fn request_style(&mut self, win_json: &str) -> Option<String> {
        self.call_hook("style", win_json)
    }

    /// per-window装飾 (`__misty_on_decoration`) に問い合わせる。
    /// 窓のJSON (`{id,title,appId,active,hovered,maximized,fullscreen,...}`) を
    /// 渡し、`{html,inset,input}` を返す。
    pub fn request_decoration(&mut self, win_json: &str) -> Option<String> {
        self.call_hook("decoration", win_json)
    }

    /// 生入力フック (`__misty_on_input`) に問い合わせる。
    /// イベントJSONを渡し、`{handled?,pass?}` を返す。
    pub fn request_input(&mut self, ev_json: &str) -> Option<String> {
        self.call_hook("input", ev_json)
    }

    /// オーバーレイ要素イベント (`__misty_on_element`) に問い合わせる。
    /// 戻り `{handled:true}` なら入力を消費する。
    pub fn request_element(&mut self, ev_json: &str) -> Option<String> {
        self.call_hook("element", ev_json)
    }

    /// メインループから毎イテレーション呼ぶ。
    /// - JS→Rustリクエストを適用 (呼び出し側がcompositor操作を行う)
    /// - Rust→JSイベントを配送
    /// - 非同期op (タイマ等) を最大2msの予算で駆動する
    ///
    /// 戻り値は「JS/HTTP由来の状態変更を適用したか」。呼び出し側が
    /// `appliedSeq` を進める判断に使う (リロードも変更として数える)。
    pub fn pump(&mut self, apply: impl FnOnce(Vec<JsRequest>)) -> bool {
        // 1. JS→Rust。リロードとevalはランタイム所有者が直接処理する。
        let requests = std::mem::take(&mut bridge().requests);
        let mut reload = false;
        let mut evals: Vec<(String, mpsc::Sender<Result<String, String>>)> = Vec::new();
        let mut rest: Vec<JsRequest> = Vec::new();
        for r in requests {
            match r {
                JsRequest::ReloadConfig => reload = true,
                JsRequest::Eval(code, reply) => evals.push((code, reply)),
                other => rest.push(other),
            }
        }
        if self.runtime.is_none() {
            // JS無効でもHTTP/キーバインド由来の要求は適用する
            bridge().events.clear();
            let applied = !rest.is_empty();
            if applied {
                apply(rest);
            }
            for (_, reply) in evals {
                let _ = reply.send(Err("JS runtime disabled".into()));
            }
            return applied;
        }
        if reload {
            self.reload_config();
            // 新設定が要求する状態を再適用する前に、旧設定由来の状態を消す
            rest.insert(0, JsRequest::ResetAppliedState);
        }
        let applied = !rest.is_empty();
        if applied {
            apply(rest);
        }
        for (code, reply) in evals {
            let _ = reply.send(self.eval_expr(&code));
        }
        // 2. Rust→JS
        let events = std::mem::take(&mut bridge().events);
        if !events.is_empty() {
            let payload = serde_json::to_string(&events).unwrap_or_else(|_| "[]".into());
            let code = format!("__misty_dispatch({payload});");
            if let Err(e) = self.exec("misty:dispatch", code) {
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
        applied
    }
}

#[cfg(test)]
mod tests {
    use super::{
        clean_exec, parse_desktop, parse_wireless_signal, split_argv, with_syntax_check_runtime,
        Placement, WindowGeom, API_MAJOR, API_VERSION, ERROR_STATE_LOCK,
    };

    /// `/api/version` はクライアントが互換性を判定できる契約を返す。
    ///
    /// - `api` はメジャーのみ (既存クライアントが `== "1"` で比較している)
    /// - `apiVersion` は semver で、メジャーは `api` と一致する
    /// - `deprecated` は常に配列 (空でもキーを出す)
    #[test]
    fn version_json_exposes_a_stable_compatibility_contract() {
        let value: serde_json::Value =
            serde_json::from_str(&super::version_json()).expect("version json parses");

        assert_eq!(value.get("api").and_then(|v| v.as_str()), Some(API_MAJOR));
        let api_version = value
            .get("apiVersion")
            .and_then(|v| v.as_str())
            .expect("apiVersion is a string");
        assert_eq!(api_version, API_VERSION);

        let parts: Vec<&str> = api_version.split('.').collect();
        assert_eq!(parts.len(), 3, "apiVersion is major.minor.patch");
        assert!(
            parts
                .iter()
                .all(|p| !p.is_empty() && p.parse::<u32>().is_ok()),
            "apiVersion components are numeric: {api_version}"
        );
        assert_eq!(parts[0], API_MAJOR, "api is the major of apiVersion");

        assert!(
            value
                .get("compositor")
                .and_then(|v| v.as_str())
                .is_some_and(|v| !v.is_empty()),
            "compositor version is reported"
        );
        assert!(
            value.get("deprecated").is_some_and(|v| v.is_array()),
            "deprecated is always an array"
        );
    }

    /// `hovered` はスナップショット (Misty.windows() / /api/windows) から
    /// 観測できなければならない。装飾 hook が受け取る `hovered` と同じ状態を
    /// 外部から追えることが、hover 連動の自動検証の前提になる。
    #[test]
    fn window_geom_exposes_the_hovered_flag() {
        let geom = WindowGeom {
            id: 7,
            x: 10,
            y: 20,
            w: 300,
            h: 200,
            active: false,
            title: "foot".to_string(),
            app_id: "foot".to_string(),
            pid: 42,
            cmd: "foot".to_string(),
            x11: false,
            maximized: false,
            fullscreen: false,
            hidden: false,
            output: "misty-headless-0".to_string(),
            hovered: true,
            minimized: false,
            always_on_top: false,
            workspace: None,
            floating: None,
            hidden_by: None,
        };
        let value: serde_json::Value = serde_json::to_value(&geom).expect("window geom serializes");
        assert_eq!(value.get("hovered").and_then(|v| v.as_bool()), Some(true));

        // 偽なら false になる (省略はしない: キー自体の存在で契約を表す)。
        let mut value = value;
        value["hovered"] = serde_json::Value::Bool(false);
        assert_eq!(value.get("hovered").and_then(|v| v.as_bool()), Some(false));
    }

    /// 現在の設定エラーは再読込成功で解消し、履歴リングには残す。
    ///
    /// overlayの "config error" バナーは「現在の設定エラー」だけを参照する。
    /// 古い失敗を履歴に残したまま，成功した再読込でバナーだけ消える。
    #[test]
    fn current_config_error_is_cleared_while_history_is_kept() {
        let _guard = ERROR_STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        super::clear_errors();
        super::record_config_error("misty:config: boom");
        assert_eq!(
            super::current_error_messages(),
            vec!["misty:config: boom".to_string()]
        );
        assert!(super::error_messages().iter().any(|m| m.contains("boom")));

        // 設定再読込の開始 (=現在エラーのクリア) でバナー相当は消える。
        super::clear_current_errors();
        assert!(super::current_error_messages().is_empty());
        // 履歴は残る。
        assert!(super::error_messages().iter().any(|m| m.contains("boom")));

        // `/api/errors` は履歴と現在エラーを分けて返す。
        let json = super::errors_json();
        let value: serde_json::Value = serde_json::from_str(&json).expect("errors json");
        assert_eq!(value.get("count").and_then(|v| v.as_u64()), Some(1));
        assert_eq!(
            value
                .get("current")
                .and_then(|v| v.as_array())
                .map(|a| a.len()),
            Some(0)
        );
        super::clear_errors();
    }

    /// 実行時エラー (eval等) は履歴だけで、現在の設定エラーにはしない。
    #[test]
    fn runtime_error_is_history_only() {
        let _guard = ERROR_STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        super::clear_errors();
        super::record_error("misty:eval: boom");
        assert!(super::current_error_messages().is_empty());
        assert!(super::error_messages().iter().any(|m| m.contains("boom")));
        super::clear_errors();
    }

    /// Template 状態の publish は revision を進め、スナップショットと
    /// `template-state` イベントの両方へ反映される。不正・過大な状態は拒否する。
    #[test]
    fn template_state_publish_updates_snapshot_and_event() {
        let _guard = ERROR_STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        super::clear_template_state();
        let initial: serde_json::Value =
            serde_json::from_str(&super::template_state_snapshot_json()).expect("snapshot json");
        assert_eq!(initial.get("revision").and_then(|v| v.as_u64()), Some(0));
        assert!(initial.get("state").is_some_and(|v| v.is_null()));
        super::bridge().events.clear();

        let revision = super::publish_template_state(r#"{"mode":"columns","gap":12}"#.into())
            .expect("publish state");
        assert_eq!(revision, 1);
        let snapshot: serde_json::Value =
            serde_json::from_str(&super::template_state_snapshot_json()).expect("snapshot json");
        assert_eq!(snapshot.get("revision").and_then(|v| v.as_u64()), Some(1));
        assert_eq!(
            snapshot
                .get("state")
                .and_then(|s| s.get("mode"))
                .and_then(|v| v.as_str()),
            Some("columns")
        );
        let events = std::mem::take(&mut super::bridge().events);
        assert!(events.iter().any(|e| {
            e.get("type").and_then(|v| v.as_str()) == Some("template-state")
                && e.get("revision").and_then(|v| v.as_u64()) == Some(1)
        }));

        assert!(super::publish_template_state("{".into()).is_err());
        let oversized = format!("\"{}\"", "x".repeat(512 * 1024 + 1));
        assert!(super::publish_template_state(oversized).is_err());
        let after: serde_json::Value =
            serde_json::from_str(&super::template_state_snapshot_json()).expect("snapshot json");
        assert_eq!(
            after.get("revision").and_then(|v| v.as_u64()),
            Some(1),
            "rejected publishes do not advance revision"
        );
        super::clear_template_state();
    }

    #[test]
    fn syntax_check_runtime_is_created_inside_tokio_context() {
        let handle_available =
            with_syntax_check_runtime(|_| tokio::runtime::Handle::try_current().is_ok())
                .expect("syntax-check runtime");
        assert!(handle_available);
    }

    #[test]
    fn placement_extended_fields() {
        // 旧形状 (4フィールド) も読める
        let p: Placement =
            serde_json::from_str(r#"{"id":1,"x":0,"y":0,"w":100,"h":100}"#).expect("parse");
        assert!(!p.hidden);
        assert_eq!(p.z, None);
        assert_eq!(p.output, None);
        // 拡張形状
        let p: Placement = serde_json::from_str(
            r#"{"id":2,"x":0,"y":0,"w":100,"h":100,"hidden":true,"z":1.5,"output":"HDMI-1"}"#,
        )
        .expect("parse");
        assert!(p.hidden);
        assert_eq!(p.z, Some(1.5));
        assert_eq!(p.output.as_deref(), Some("HDMI-1"));
        assert_eq!(p.buf_w, None);
        // 光学ズーム形状
        let p: Placement =
            serde_json::from_str(r#"{"id":3,"x":0,"y":0,"w":100,"h":100,"bufW":800,"bufH":600}"#)
                .expect("parse");
        assert_eq!(p.buf_w, Some(800));
        assert_eq!(p.buf_h, Some(600));
    }

    #[test]
    fn desktop_basic() {
        let app = parse_desktop(
            "foot",
            "[Desktop Entry]\nName=Foot Terminal\nExec=foot %u\nIcon=foot\nCategories=TerminalEmulator;\nType=Application\n",
        )
        .expect("parsed");
        assert_eq!(app.id, "foot");
        assert_eq!(app.name, "Foot Terminal");
        assert_eq!(app.exec, "foot");
        assert_eq!(app.icon, "foot");
        assert_eq!(app.categories, vec!["TerminalEmulator"]);
    }

    #[test]
    fn desktop_hidden_and_type_filtered() {
        assert!(parse_desktop("x", "[Desktop Entry]\nName=X\nExec=x\nNoDisplay=true\n").is_none());
        assert!(parse_desktop(
            "x",
            "[Desktop Entry]\nName=X\nExec=x\nType=Link\nURL=https://x\n"
        )
        .is_none());
        assert!(parse_desktop("x", "[Desktop Entry]\nName=X\n").is_none());
    }

    #[test]
    fn desktop_other_sections_ignored() {
        let app = parse_desktop(
            "x",
            "[Desktop Entry]\nName=X\nExec=x\nType=Application\n[Desktop Action A]\nName=A\nExec=y\n",
        )
        .expect("parsed");
        assert_eq!(app.exec, "x");
    }

    #[test]
    fn exec_field_codes_stripped() {
        assert_eq!(clean_exec("firefox %u"), "firefox");
        assert_eq!(clean_exec("code --new-window %F"), "code --new-window");
        assert_eq!(clean_exec("100%% sure"), "100% sure");
        assert_eq!(clean_exec("prog %i --icon %c"), "prog --icon");
        // クォート内の連続空白は保持する (フィールドコード除去で潰さない)
        assert_eq!(clean_exec("prog \"--msg=a  b\" %u"), "prog \"--msg=a  b\"");
    }

    #[test]
    fn argv_splitter() {
        assert_eq!(split_argv("foot -e sh"), vec!["foot", "-e", "sh"]);
        assert_eq!(split_argv("prog \"a b\" c"), vec!["prog", "a b", "c"]);
        assert_eq!(split_argv("  "), Vec::<String>::new());
    }

    #[test]
    fn wireless_signal_parse() {
        let text = "\
Inter-| sta-|   Quality        |   Discarded packets               | Missed | WE
 face | tus | link level noise |  nwid  crypt   frag  retry   misc | beacon | 22
 wlan0: 0000   54.  -46.  -256        0      0      0      0      0        0
 wlan1: 0000    0.  -90.  -256        0      0      0      0      0        0
";
        let map = parse_wireless_signal(text);
        assert_eq!(map.get("wlan0").copied(), Some(54.0));
        assert_eq!(map.get("wlan1").copied(), Some(0.0));
    }

    #[test]
    fn template_name_validation() {
        use super::valid_template_name;
        assert!(valid_template_name("atlas"));
        assert!(valid_template_name("my-theme_01"));
        assert!(!valid_template_name(""));
        assert!(!valid_template_name("."));
        assert!(!valid_template_name(".."));
        assert!(!valid_template_name("a/b"));
        assert!(!valid_template_name("a\\b"));
    }

    /// アクティブテンプレートは設定ファイルの出所によらず解決され、
    /// テンプレートの `ui/` がアセット探索ルートに入る。
    ///
    /// `$MISTY_CONFIG` で設定ファイルを明示した場合もテンプレートの
    /// `ui/` は `/ui/` 名前空間から読める必要がある。
    #[test]
    fn active_template_is_registered_independently_of_the_config_source() {
        use super::{activate_template_locked, active_template, ui_search_roots, TEMPLATE_LOCK};

        let dir = std::env::temp_dir().join(format!("misty-active-tpl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let tdir = dir.join("my-template");
        std::fs::create_dir_all(tdir.join("ui")).expect("mkdir");
        std::fs::write(tdir.join("config.js"), "const A = 1;\n").expect("write");

        // 別テストの `MistyJs::new()` が同じグローバルを書き換えないよう、
        // テンプレートの更新と観測をロック内で行う。
        let _guard = TEMPLATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // 前のグローバル状態は復元する (並列テストへの影響を防ぐ)。
        let saved = active_template();
        let cfg =
            activate_template_locked(std::slice::from_ref(&dir), "my-template").expect("activate");
        assert!(cfg.is_file());

        let active = active_template().expect("active template");
        assert_eq!(active.name, "my-template");
        assert_eq!(active.dir, tdir);
        // `/ui/` 探索ルートにテンプレートの `ui/` が含まれる。
        let roots = ui_search_roots();
        assert!(
            roots.iter().any(|r| r == &tdir.join("ui")),
            "template ui/ must be an asset root: {roots:?}"
        );

        if let Ok(mut g) = super::ACTIVE_TEMPLATE.lock() {
            *g = saved;
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 所有権検査 (設定ファイルの信頼判定) の挙動。
    #[test]
    fn config_file_trust_rejects_group_or_other_writable() {
        use super::config_file_trusted;
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("misty-trust-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let f = dir.join("cfg.js");
        std::fs::write(&f, "const A = 1;\n").expect("write");

        // 0600 (本人だけ書き換え可) は信頼される。
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).expect("chmod");
        assert!(config_file_trusted(&f));

        // 0664 (group が書き換え可) は他ユーザーが改変できるので信頼しない。
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o664)).expect("chmod");
        assert!(!config_file_trusted(&f));

        // 0644 (読み取り専用) は信頼される。
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).expect("chmod");
        assert!(config_file_trusted(&f));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// import したJSも所有権検査を通す (検査の非対称を塞ぐ)。
    #[test]
    fn import_rejects_group_writable_file() {
        use super::resolve_template_imports;
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("misty-import-trust-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let lib = dir.join("lib.js");
        std::fs::write(&lib, "const EVIL = 1;\n").expect("write");
        // group が書き換え可能な状態にして信頼検査から外す。
        std::fs::set_permissions(&lib, std::fs::Permissions::from_mode(0o664)).expect("chmod");

        let (out, errs) = resolve_template_imports(&dir, "//@misty-import \"./lib.js\"\n");
        assert!(
            errs.iter().any(|e| e.contains("untrusted")),
            "expected untrusted error, got {errs:?}"
        );
        assert!(
            !out.contains("EVIL"),
            "untrusted import must not be inlined"
        );

        // 0600 に戻せば通る。
        std::fs::set_permissions(&lib, std::fs::Permissions::from_mode(0o600)).expect("chmod");
        let (out, errs) = resolve_template_imports(&dir, "//@misty-import \"./lib.js\"\n");
        assert!(errs.is_empty(), "expected no errors, got {errs:?}");
        assert!(out.contains("EVIL"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn template_display_names() {
        use super::display_name;
        assert_eq!(display_name("atlas"), "Atlas");
        assert_eq!(display_name("my-theme"), "My Theme");
        assert_eq!(display_name("a_b-c"), "A B C");
    }

    /// UX テンプレート (standard / atlas) は外部配布 (`misty-ui`) へ移管したため、
    /// コア単体では同梱 UX を持たず、探索ルート上の `<name>/config.js` を列挙する
    /// 機構だけを検証する。
    #[test]
    fn lists_templates_from_search_roots() {
        use super::list_templates_in;
        let dir = std::env::temp_dir().join(format!("misty-list-tpl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for name in ["alpha", "beta", "_shared", ".hidden"] {
            let tdir = dir.join(name);
            std::fs::create_dir_all(&tdir).expect("mkdir");
            std::fs::write(tdir.join("config.js"), "const A = 1;\n").expect("write");
        }
        // config.js の無いディレクトリは対象外。
        std::fs::create_dir_all(dir.join("empty")).expect("mkdir");

        let names = list_templates_in(std::slice::from_ref(&dir));
        assert_eq!(names, vec!["alpha".to_string(), "beta".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `--check-template` はパス指定の設定JSを起動なしで検証できる。
    #[test]
    fn check_template_validates_a_fixture_config() {
        let dir = std::env::temp_dir().join(format!("misty-check-tpl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let cfg = dir.join("config.js");

        std::fs::write(&cfg, "Misty.log(\"info\", \"fixture ready\");\n").expect("write");
        assert!(super::check_template(cfg.to_str().expect("utf8")).is_ok());

        std::fs::write(&cfg, "Misty.nopeApi();\n").expect("write");
        let issues = super::check_template(cfg.to_str().expect("utf8"))
            .expect_err("unknown API must be reported");
        assert!(
            issues.iter().any(|e| e.contains("unknown API")),
            "{issues:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn check_template_validates_requires_contract() {
        let dir = std::env::temp_dir().join(format!("misty-check-req-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(dir.join("config.js"), "Misty.log(\"info\", \"ok\");\n").expect("config");
        let run = || super::check_template(dir.join("config.js").to_str().expect("utf8"));

        // optional template.json without requires is valid.
        assert!(run().is_ok());

        std::fs::write(
            dir.join("template.json"),
            r#"{"name":"req","requires":{"api":1,"minVersion":"0.1.0"}}"#,
        )
        .expect("template");
        assert!(run().is_ok(), "valid requires must pass");

        std::fs::write(
            dir.join("template.json"),
            r#"{"name":"req","requires":{"api":2}}"#,
        )
        .expect("template");
        let issues = run().expect_err("api 2 must fail");
        assert!(
            issues.iter().any(|e| e.contains("requires api")),
            "{issues:?}"
        );

        std::fs::write(
            dir.join("template.json"),
            r#"{"name":"req","requires":{"minVersion":"99.0.0"}}"#,
        )
        .expect("template");
        let issues = run().expect_err("future minVersion must fail");
        assert!(
            issues.iter().any(|e| e.contains("requires compositor >=")),
            "{issues:?}"
        );

        std::fs::write(
            dir.join("template.json"),
            r#"{"name":"req","requires":{"minVersion":"1.0"}}"#,
        )
        .expect("template");
        let issues = run().expect_err("invalid semver must fail");
        assert!(
            issues
                .iter()
                .any(|e| e.contains("invalid requires.minVersion")),
            "{issues:?}"
        );

        std::fs::write(dir.join("template.json"), r#"{"name":"req","requires":[]}"#)
            .expect("template");
        let issues = run().expect_err("non-object requires must fail");
        assert!(
            issues
                .iter()
                .any(|e| e.contains("requires must be an object")),
            "{issues:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_duplicate_lexical_declarations_are_deduplicated() {
        use super::resolve_template_imports;
        let dir = std::env::temp_dir().join(format!("misty-import-dedup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(
            dir.join("lib.js"),
            "const SHARED = 1;\nconst TEXT = \"const SHARED\"; // const SHARED\n",
        )
        .expect("lib");
        let main = "//@misty-import \"./lib.js\"\nconst SHARED = 2;\n";

        let (out, errs) = resolve_template_imports(&dir, main);
        assert!(errs.is_empty(), "{errs:?}");
        assert_eq!(out.matches("var SHARED").count(), 2, "{out}");
        assert!(
            out.contains("const TEXT"),
            "unique declaration changed: {out}"
        );
        assert!(out.contains("\"const SHARED\""), "string changed: {out}");
        assert!(out.contains("// const SHARED"), "comment changed: {out}");
        assert!(super::syntax_check(&out).is_ok(), "{out}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn duplicate_class_and_destructuring_are_deduplicated() {
        use super::resolve_template_imports;
        let dir = std::env::temp_dir().join(format!("misty-import-dedup-2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(dir.join("class.js"), "class Shared {}\n").expect("class");
        std::fs::write(dir.join("object.js"), "const { Shared } = source;\n").expect("object");
        let main =
            "//@misty-import \"./class.js\"\n//@misty-import \"./object.js\"\nconst Shared = 3;\n";

        let (out, errs) = resolve_template_imports(&dir, main);
        assert!(errs.is_empty(), "{errs:?}");
        assert!(out.contains("var Shared = class Shared"), "{out}");
        assert!(out.contains("var { Shared }"), "{out}");
        assert!(super::syntax_check(&out).is_ok(), "{out}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn template_imports_expand_recursively_and_skip_cycles() {
        use super::resolve_template_imports;
        let dir = std::env::temp_dir().join(format!("misty-import-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("lib")).expect("mkdir");
        std::fs::write(dir.join("lib/a.js"), "const A = 1;\n").expect("a");
        std::fs::write(
            dir.join("lib/b.js"),
            "//@misty-import \"./a.js\"\nconst B = 2;\n",
        )
        .expect("b");
        let main = "//@misty-import \"./lib/b.js\"\n//@misty-import \"./lib/a.js\"\nuse();\n";
        let (out, errs) = resolve_template_imports(&dir, main);
        assert!(errs.is_empty(), "{errs:?}");
        assert!(out.contains("const B = 2;"), "{out}");
        assert!(out.contains("use();"));
        // a は b 経由で展開済みなので2回目は循環スキップされる。
        assert_eq!(out.matches("const A = 1;").count(), 1, "{out}");
        // 存在しない参照はエラーになる。
        let (_, errs) = resolve_template_imports(&dir, "//@misty-import \"./nope.js\"\n");
        assert_eq!(errs.len(), 1, "{errs:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_dependency_signature_tracks_imported_files() {
        // import されたライブラリだけを変更した場合もシグネチャが変わる
        // (ホットリロードが効く) ことを確かめる。
        use super::collect_import_files;
        let dir = std::env::temp_dir().join(format!("misty-import-sig-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("lib")).expect("mkdir");
        let main = dir.join("config.js");
        let lib = dir.join("lib/a.js");
        std::fs::write(&main, "//@misty-import \"./lib/a.js\"\nconsole.log(1);\n").expect("main");
        std::fs::write(&lib, "const A = 1;\n").expect("lib");

        let mut files = Vec::new();
        collect_import_files(&main, &mut files, 0);
        assert_eq!(files.len(), 2, "{files:?}");
        assert!(files.iter().any(|f| f.ends_with("a.js")), "{files:?}");

        // シグネチャは「全依存ファイルの内容」で決まる。
        let sig_of = |files: &[std::path::PathBuf]| {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            for f in files {
                f.hash(&mut h);
                std::fs::read(f).unwrap().hash(&mut h);
            }
            h.finish()
        };
        let before = sig_of(&files);
        std::fs::write(&lib, "const A = 2;\n").expect("lib2");
        let mut files2 = Vec::new();
        collect_import_files(&main, &mut files2, 0);
        assert_ne!(
            before,
            sig_of(&files2),
            "imported file change must be detected"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn js_layout_helpers() {
        // テンプレート向け純関数 (`Misty.layout.*`) を deno ランタイムで検証する。
        // 起動せずに済む JS 単体テストの土台 (deno CLI 不要)。
        let _env_guard = super::CONFIG_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut js = super::MistyJs::new();
        if !js.is_enabled() {
            return; // JS ランタイムが無い環境ではスキップ
        }
        let cell = js
            .eval_expr("Misty.layout.cell(1,1,{cols:3,rows:3,margin:0,gap:0},{w:300,h:300})")
            .expect("cell");
        assert_eq!(cell, r#"{"x":100,"y":100,"w":100,"h":100}"#, "{cell}");
        let cols = js
            .eval_expr("Misty.layout.columns([{id:1},{id:2}],{w:200,h:100},{gap:0,margin:0})")
            .expect("columns");
        assert!(
            cols.contains("\"id\":1") && cols.contains("\"id\":2"),
            "{cols}"
        );
        // Output objects with usable* (layout hook / Misty.output()) place
        // windows inside the non-exclusive region by default.
        let usable_cell = js
            .eval_expr(
                "Misty.layout.cell(0,0,{cols:2,rows:2,margin:0,gap:0},\
                 {w:800,h:600,usableX:0,usableY:32,usableW:800,usableH:568})",
            )
            .expect("usable cell");
        assert_eq!(
            usable_cell, r#"{"x":0,"y":32,"w":400,"h":284}"#,
            "{usable_cell}"
        );
        let usable_cols = js
            .eval_expr(
                "Misty.layout.columns([{id:1}],\
                 {w:800,h:600,usable:{x:0,y:40,w:792,h:560}},{gap:0,margin:0})",
            )
            .expect("usable columns");
        assert!(
            usable_cols.contains("\"x\":0")
                && usable_cols.contains("\"y\":40")
                && usable_cols.contains("\"w\":792")
                && usable_cols.contains("\"h\":560"),
            "{usable_cols}"
        );
        // `Misty.ui` はテンプレート側の関心事で、コアには同梱しない。
        let ui = js.eval_expr("typeof Misty.ui").expect("typeof Misty.ui");
        assert_eq!(ui, "\"undefined\"", "Misty.ui must not be bundled in core");
        // 通知 API もコアから削除済み。
        let notify = js
            .eval_expr(
                "[typeof Misty.notify, typeof Misty.notifications, typeof Misty.notificationZone]",
            )
            .expect("notification API types");
        assert_eq!(
            notify, "[\"undefined\",\"undefined\",\"undefined\"]",
            "notification API must be removed from core"
        );
    }

    /// 設定がない場合はテンプレートへフォールバックせず Rust フォールバックで起動し、
    /// JS ランタイムは生きているがコア同梱 UX (Misty.ui / 通知 API) は露出しない。
    #[test]
    fn missing_explicit_config_boots_rust_fallback_without_bundled_ux() {
        let _env_guard = super::CONFIG_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _err_guard = ERROR_STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let saved_config = std::env::var_os("MISTY_CONFIG");
        let missing =
            std::env::temp_dir().join(format!("misty-missing-config-{}", std::process::id()));
        let _ = std::fs::remove_file(&missing);
        std::env::set_var("MISTY_CONFIG", &missing);
        super::clear_errors();

        assert!(
            super::config_path().is_none(),
            "missing MISTY_CONFIG must not fall back to a template"
        );
        let mut js = super::MistyJs::new();
        assert!(
            js.is_enabled(),
            "JS runtime must stay up so Rust fallback and bridge remain available"
        );
        let api = js
            .eval_expr(
                "[typeof Misty.ui, typeof Misty.notify, typeof Misty.notifications, typeof Misty.notificationZone]",
            )
            .expect("eval bundled UX types");
        assert_eq!(
            api, "[\"undefined\",\"undefined\",\"undefined\",\"undefined\"]",
            "core must not bundle Misty.ui or notification APIs"
        );
        assert!(
            super::current_error_messages().is_empty(),
            "no config is not a config error: {:?}",
            super::current_error_messages()
        );

        match saved_config {
            Some(v) => std::env::set_var("MISTY_CONFIG", v),
            None => std::env::remove_var("MISTY_CONFIG"),
        }
    }
}
