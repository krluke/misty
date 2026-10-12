//! Phase 2: JSランタイム基盤 (deno_core埋め込み)。
//!
//! 方針 (基盤成功の定義):
//! - V8を同一プロセス・同一スレッドに埋め込み、起動スクリプトを実行できる
//! - JS→Rust: 同期op経由のリクエスト (spawn/windows/close/focus/log)
//! - Rust→JS: ウィンドウ開閉イベントの配送
//! - 非同期op・タイマ・モジュールローダはPhase 2.x以降 (要tokio駆動)
//!
//! スレッド: JsRuntimeは!Sendのため、生成・実行ともメインスレッドのみ。

use std::sync::{LazyLock, Mutex};

use deno_core::{extension, op2};
use serde_json::{Value, json};

/// JS→Rustへの操作リクエスト。メインループが回収して適用する。
#[derive(Debug)]
pub enum JsRequest {
    Spawn(String),
    CloseActive,
    Focus(u32),
}

/// Rust→JSのイベントとJS→Rustのリクエストを運ぶ共有ブリッジ。
/// OpStateを介さずstaticで共有する (単一スレッド運用のためMutexで十分)。
/// window_idsは「JSに見せるウィンドウID集合」
/// (op_nexus_windows() が返す一覧の実体)。
#[derive(Debug, Default)]
struct JsBridge {
    requests: Vec<JsRequest>,
    events: Vec<Value>,
    window_ids: std::collections::BTreeSet<u32>,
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
    let ids: Vec<u32> = bridge().window_ids.iter().copied().collect();
    serde_json::to_string(&ids).unwrap_or_else(|_| "[]".into())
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

extension!(
    nexus_ext,
    ops = [
        op_nexus_log,
        op_nexus_spawn,
        op_nexus_windows,
        op_nexus_close_active,
        op_nexus_focus,
    ]
);

// ---------------------------------------------------------------------------
// イベント送出 (Rust側から呼ぶ)
// ---------------------------------------------------------------------------

pub fn register_window(id: u32) {
    bridge().window_ids.insert(id);
}

pub fn unregister_window(id: u32) {
    bridge().window_ids.remove(&id);
}

pub fn emit(event: Value) {
    bridge().events.push(event);
}

pub fn emit_window_opened(id: u32) {
    register_window(id);
    emit(json!({ "type": "window-opened", "id": id }));
}

pub fn emit_window_closed(id: u32) {
    unregister_window(id);
    emit(json!({ "type": "window-closed", "id": id }));
}

// ---------------------------------------------------------------------------
// ランタイム所有者
// ---------------------------------------------------------------------------

pub struct NexusJs {
    runtime: Option<deno_core::JsRuntime>,
}

impl NexusJs {
    pub fn new() -> Self {
        let mut runtime = deno_core::JsRuntime::new(deno_core::RuntimeOptions {
            extensions: vec![nexus_ext::init()],
            ..Default::default()
        });

        let boot = include_str!("boot.js").to_string();
        match runtime.execute_script("nexus:boot", boot) {
            Ok(_) => {
                tracing::info!("JS runtime booted (deno_core)");
                // 往復テスト用: NEXUS_JS_TEST=1 のときJSからfootを起動する
                if std::env::var_os("NEXUS_JS_TEST").is_some() {
                    let test = r#"Nexus.spawn("foot"); console.log("[nexus:js] test spawn requested");"#.to_string();
                    if let Err(e) = runtime.execute_script("nexus:test", test) {
                        tracing::warn!("JS test script failed: {e:?}");
                    }
                }
                Self {
                    runtime: Some(runtime),
                }
            }
            Err(e) => {
                tracing::warn!("JS boot failed, continuing without JS: {e:?}");
                Self { runtime: None }
            }
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.runtime.is_some()
    }

    /// メインループから毎イテレーション呼ぶ。
    /// - JS→Rustリクエストを適用 (呼び出し側がcompositor操作を行う)
    /// - Rust→JSイベントを配送
    pub fn pump(&mut self, apply: impl FnOnce(Vec<JsRequest>)) {
        let Some(runtime) = self.runtime.as_mut() else {
            return;
        };
        // 1. JS→Rust
        let requests = std::mem::take(&mut bridge().requests);
        if !requests.is_empty() {
            apply(requests);
        }
        // 2. Rust→JS
        let events = std::mem::take(&mut bridge().events);
        if !events.is_empty() {
            let payload = serde_json::to_string(&events).unwrap_or_else(|_| "[]".into());
            let code = format!("__nexus_dispatch({payload});");
            if let Err(e) = runtime.execute_script("nexus:dispatch", code) {
                tracing::warn!("JS dispatch failed: {e:?}");
            }
        }
    }
}
