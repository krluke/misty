# ブリッジ API 契約 (HTTP / JS)

Compositor の外部インタフェース (HTTP ブリッジ、SSE、設定 JS の `Misty.*`) を
**外部プロジェクトが安全に依存できる契約**として定義する。

- エンドポイント一覧と各ペイロード: [js-api.md](js-api.md)
- 設定キーの受理範囲 (正本): `src/schema.rs` (Q-6)
- バージョン情報の実装: `src/js.rs` の `version_json`

## 1. バージョン

`GET /api/version` が互換性判定の唯一の入口。

```json
{
  "api": "1",
  "apiVersion": "1.0.0",
  "compositor": "0.1.0",
  "deprecated": []
}
```

| フィールド | 意味 | クライアントの扱い |
|---|---|---|
| `api` | 互換境界 (メジャー)。文字列 | **これだけで互換性を判定する**。`"1"` 以外なら接続を中止する |
| `apiVersion` | API の semver (`major.minor.patch`) | 同一メジャー内の機能差の判定に使う |
| `compositor` | バイナリのバージョン (`CARGO_PKG_VERSION`) | ログ・診断用。互換判定には使わない |
| `deprecated` | 削除予定 API 名の配列 (常に存在) | 含まれていたら移行する。空でもキーは消さない |

`api` は既存クライアントが `api == "1"` で比較しているため、メジャーのみを返し続ける。
`apiVersion` の追加は同一メジャー内の**追加**であり、`api` の値は変えない。

### バージョン判定の例

```js
const v = await (await fetch(`${base}/api/version`)).json();
if (v.api !== "1") throw new Error(`unsupported api ${v.api}`);
const [major, minor, patch] = v.apiVersion.split(".").map(Number);
if (minor < 2) {
  // 1.2.0 で入った機能を使わない経路へ
}
if (v.deprecated.includes("/api/notify")) {
  // 移行する
}
```

## 2. 互換ポリシー

**1.0.0 が最初の固定契約**。これ以前 (`api: "1"` のみを返していた期間) は契約未固定で、
2026-12-16 のコア分離に伴う通知 API 削除もこの期間の変更として扱う。

| 変更 | 可否 | 例 |
|---|---|---|
| 応答へのフィールド追加 | 可 (マイナー) | `apiVersion` / `deprecated` の追加 |
| エンドポイント追加 | 可 (マイナー) | `POST /api/tile-for` |
| capability 追加 | 可 (マイナー) | `/api/capabilities` の要素追加 |
| 設定キー追加 | 可 (マイナー) | `layout.per_output` |
| 既存フィールドの削除・型変更・意味変更 | **不可** (メジャー) | `{api}` を数値へ変える |
| エンドポイント削除・パス変更 | **不可** (メジャー) | `/api/overlay` → `/api/v2/overlay` |
| 既定値の変更 | 原則不可 (メジャー) | タイムアウト既定値の短縮 |

削除は **最低1マイナーを `deprecated` に載せてから**行う。セキュリティ修正のみ例外
(即時削除し、`apiVersion` のパッチと CHANGELOG で告知する)。

### 未知キーの扱い (Q-6)

| 経路 | 未知キー |
|---|---|
| HTTP (`/api/configure` 等) | **400** (`{"ok":false,"error":"..."}`) |
| 設定 JS (`Misty.configure` 等) | 無視 + 警告ログ (前方互換) |

受理キーの正本は Rust 側の型定義 (`src/schema.rs`) で、HTTP と JS は同じ表を通る。
クライアントは**応答に未知のフィールドがあっても無視できること**を前提にする。

## 3. 安定性ティア

| ティア | 対象 | 保証 |
|---|---|---|
| **stable** | `docs/js-api.md` に記載された全エンドポイント / `Misty.*` | 上記の互換ポリシー |
| **experimental** | `/api/eval` (既定無効)、`/api/emit`、`/api/input` (合成入力)、`/api/hit-test` | 予告なく変更可。テスト・自動化専用 |
| **debug** | `/api/state`、`/api/stats/*`、`/api/errors` | フィールド追加のみ。監視用途で依存可 |

`/ui/<path>` はテンプレート配布物の静的配信で、API 契約の対象外
(テンプレート側の資産構成は [templates.md](templates.md))。

### 3.1 イベント契約 (`/events` / `Misty.on`)

`/events` は SSE で、各 `data:` に 1 個の JSON オブジェクトを流す。設定 JS の
`Misty.on(type, cb)` には同じオブジェクトが配送される。**未知の `type` と未知の
フィールドは無視する**こと (前方互換)。イベントはメインループの状態遷移に対して
発火し、再接続時のリプレイは無い。初期状態は必ず `GET /api/state` / `Misty.*()` で
取得してから購読する。

| `type` | 主なフィールド | 発火条件 |
|---|---|---|
| `window-opened` | `id,title,appId,pid,cmd` | toplevel 生成時 |
| `window-updated` | `id,title,appId,maximized,fullscreen` | タイトル/app_id/状態の変化時 |
| `window-closed` | `id` | toplevel 破棄時 |
| `window-focused` | `id` | キーボードフォーカス変更時 |
| `window-transition-done` | `id,kind` | ウィンドウの `open`/`move`/`zoom` トランジション完了時 |
| `window-tagged` | `id,tag` | `xdg-toplevel-tag` タグ設定時 |
| `window-described` | `id,description` | `xdg-toplevel-tag` 説明設定時 |
| `window-drag-drop` | `id,x,y` | Ctrl+Alt+左ドラッグ終了時 (global logical 座標) |
| `key` | `name` | キーバインド `emit:<name>` 発火時 |
| `mark` | `name` | Mark ホットスポット押下時 |
| `timeline-done` | `id` | `Misty.timeline` の完了時 |
| `theme-changed` | `scope,theme` | テーマ patch 適用時 (`scope` は `"global"` または出力名) |
| `template-event` | `name,payload` | `POST /api/template/event` で Template へ配送されたイベント |
| `template-state` | `template,revision,state` | `Misty.publishTemplateState` による状態公開時 |
| `template-reloaded` | `template` | 設定再読み込み開始時 (Template 状態はリセットされる) |
| `state-changed` | `appliedSeq,domains,workspace` | 外部 UI 向けの低頻度通知。ウィンドウ・出力・workspace の変化を coalesce して送る。クライアントは通知を受けてスナップショットを再取得する (`workspace` は追加フィールド) |
| `bridge-ready` | `{}` | 外部 bridge クライアントの接続完了を JS クライアント側で通知するローカルイベント (compositor からは送らない) |

`template-event` / `template-state` / `template-reloaded` は Template と外部 UI を結ぶ
汎用制御チャネル。`GET /api/template/state` が最新状態
`{template,revision,state}` を返す。`POST /api/template/event` は認証済み mutation で、
body は `{name,payload}`。Template は `Misty.on("template-event", e => ...)` で受信し、
`Misty.publishTemplateState(state)` で状態を公開する。`state-changed` は通知のみで
状態本体を含まないため、クライアントは `/api/windows` / `/api/outputs` / `/api/state`
を再取得する。初期状態は従来どおり取得してから購読する。

イベントの `type` 名と既存フィールドの意味は stable 契約。イベントの追加と
フィールド追加はマイナー。ハンドラが例外を投げても compositor は継続し、エラーは
`/api/errors` / ログに記録される。

### 3.2 `/api/state` の監視フィールド契約

`/api/state` は安定性ティア上は **debug** (追加のみ保証) だが、外部クライアントが
待機・監視に使う次のフィールドは意味を固定する。

- `appliedSeq`: JS/HTTP 由来の状態変更を適用するたびに単調増加する整数。クライアントは
  変更要求後に増加を待って適用完了を判定できる (要求ごとの ID ではない)。
- `js`: JS ランタイムが起動済みか。`configPath`: 現在の設定パス (無ければ null)。
- `workspace`, `windows` (表示中の窓数), `hiddenWindows` (除外中の窓数), `activeWindow`。
- `uiScenes[]`: `output`, `sceneId`, `layer`, `decoration`, `tile`, `focused`,
  `hovered`, `wantsKeyboard`, `hasDocument`, `animating`, `viewport`, `focusedTextLen`,
  `focusedSemantics`, `images`。配列要素の一部フィールドは null になり得る。
- `accessibility.highContrast`: boolean。
- `overlaySources` / `layerSources` / `tileSources`: source policy の観測値。
- `overlayIme`, `theme` (`{global,perOutput,effective}`), `inputDevices`, `assetCache`,
  `animation`: 診断用の構造化情報。`pointer` は `{x,y}` (global logical)。

`/api/stats/*` と `/api/errors` も既存フィールドの意味を維持し、追加のみ行う。
UI 診断の詳細は [js-api.md](js-api.md) の `/api/state` 節を参照。

## 4. 転送と認証

- TCP: `127.0.0.1:3939` (`MISTY_BRIDGE_PORT`)。`/api/*` と `/events` は**読み取りも含めて**
  トークン必須。トークンは `X-Misty-Token` ヘッダ、または Cookie `misty_token`
  (`/events` の `EventSource` 用)。
- Unix socket: `$XDG_RUNTIME_DIR/misty-bridge.sock` (0600)。親ディレクトリが本人専用なら
  同一ユーザ接続はトークン省略可。共有ディレクトリではトークン必須。
- Origin は完全一致 (`scheme://loopback[:port]`) のみ許可。
- `/ui/<path>` はトークン不要 (静的資産のみ)。
- `MISTY_BRIDGE_INSECURE=1` は開発専用。既定にしない。

## 5. エラー形式

```json
{"ok": false, "error": "unknown key: notifications"}
```

- 状態変更系の成功は `{"ok": true}` (または `{"ok": true, "result": ...}`)。
- バリデーション失敗は **400**、認証失敗は **403**、レート制限は **429**。
- エラー文字列は人間向け。**機械判定には HTTP ステータスを使う**
  (文言は予告なく改善される)。

## 6. 契約回帰テストと変更手順

現行の契約テスト:

- unit: `src/js.rs` の `version_json_exposes_a_stable_compatibility_contract` /
  `check_template_validates_a_fixture_config` / `check_template_validates_requires_contract` /
  `template_state_publish_updates_snapshot_and_event`、`src/bridge.rs` の
  `ui_static_assets_have_web_mime_types_and_no_cache_headers`、
  `src/config.rs` の schema parity テスト、`src/layout.rs` の `layout_output_v1_and_v2`。
- headless E2E: `tests/e2e.sh` の `stage1 api` (`/api/version` の
  `api`/`apiVersion`/`deprecated`、`/api/capabilities`、`/api/state` の監視フィールド、
  `/api/stats/frame`、`/api/outputs`)、`template check`、未知キー 400、auth/SSE 検査。
- 実機: [device-testing.md](device-testing.md) の bundle 同期 + DRM/headless smoke +
  E2E を参照。

API を変更する手順:

1. `src/schema.rs` の受理キー / 型を更新する (設定キーの場合)。
2. `docs/js-api.md` を更新する (エンドポイント・ペイロード)。レイアウト/タイル/
   イベントの契約に関わる場合は [layout-contract.md](layout-contract.md) /
   [tile-contract.md](tile-contract.md) / 本ドキュメントも更新する。
3. 互換性の判断:
   - 追加のみ → `API_VERSION` の**マイナー**を上げる。
   - 削除・意味変更 → `API_MAJOR` を上げ、旧メジャーを並走させる期間を決める。
4. `tests/e2e.sh` に契約テストを足す (フィールド存在・型・未知キー 400 等)。
5. `cargo test` / `tests/e2e.sh` / CI を緑にする。

## 7. 既知の未固定点

- JS API 側の `Misty.*` には独立したバージョン番号が無い。`Misty.version()` は
  同じ `version_json()` を返すため、**HTTP と JS は同一バージョン**として扱う。
- 破壊変更時の並走 (旧 `/api/v1` と新 `/api/v2`) は未実装。メジャーを上げる際に
  パス前置きかヘッダ選択を決める。
- レート制限の具体的な閾値は実装依存 (契約ではなく安全装置)。
