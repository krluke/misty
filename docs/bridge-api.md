# ブリッジ API 契約 (HTTP / JS)

Compositor の外部インタフェース (HTTP ブリッジ、SSE、設定 JS の `Nexus.*`) を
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
| 設定 JS (`Nexus.configure` 等) | 無視 + 警告ログ (前方互換) |

受理キーの正本は Rust 側の型定義 (`src/schema.rs`) で、HTTP と JS は同じ表を通る。
クライアントは**応答に未知のフィールドがあっても無視できること**を前提にする。

## 3. 安定性ティア

| ティア | 対象 | 保証 |
|---|---|---|
| **stable** | `docs/js-api.md` に記載された全エンドポイント / `Nexus.*` | 上記の互換ポリシー |
| **experimental** | `/api/eval` (既定無効)、`/api/emit`、`/api/input` (合成入力)、`/api/hit-test` | 予告なく変更可。テスト・自動化専用 |
| **debug** | `/api/state`、`/api/stats/*`、`/api/errors` | フィールド追加のみ。監視用途で依存可 |

`/ui/<path>` はテンプレート配布物の静的配信で、API 契約の対象外
(テンプレート側の資産構成は [templates.md](templates.md))。

## 4. 転送と認証

- TCP: `127.0.0.1:3939` (`NEXUS_BRIDGE_PORT`)。`/api/*` と `/events` は**読み取りも含めて**
  トークン必須。トークンは `X-Nexus-Token` ヘッダ、または Cookie `nexus_token`
  (`/events` の `EventSource` 用)。
- Unix socket: `$XDG_RUNTIME_DIR/nexus-bridge.sock` (0600)。親ディレクトリが本人専用なら
  同一ユーザ接続はトークン省略可。共有ディレクトリではトークン必須。
- Origin は完全一致 (`scheme://loopback[:port]`) のみ許可。
- `/ui/<path>` はトークン不要 (静的資産のみ)。
- `NEXUS_BRIDGE_INSECURE=1` は開発専用。既定にしない。

## 5. エラー形式

```json
{"ok": false, "error": "unknown key: notifications"}
```

- 状態変更系の成功は `{"ok": true}` (または `{"ok": true, "result": ...}`)。
- バリデーション失敗は **400**、認証失敗は **403**、レート制限は **429**。
- エラー文字列は人間向け。**機械判定には HTTP ステータスを使う**
  (文言は予告なく改善される)。

## 6. API を変更するときの手順

1. `src/schema.rs` の受理キー / 型を更新する (設定キーの場合)。
2. `docs/js-api.md` を更新する (エンドポイント・ペイロード)。
3. 互換性の判断:
   - 追加のみ → `API_VERSION` の**マイナー**を上げる。
   - 削除・意味変更 → `API_MAJOR` を上げ、旧メジャーを並走させる期間を決める。
4. `tests/e2e.sh` に契約テストを足す (フィールド存在・型・未知キー 400 等)。
5. `cargo test` / `tests/e2e.sh` / CI を緑にする。

## 7. 既知の未固定点

- JS API 側の `Nexus.*` には独立したバージョン番号が無い。`Nexus.version()` は
  同じ `version_json()` を返すため、**HTTP と JS は同一バージョン**として扱う。
- 破壊変更時の並走 (旧 `/api/v1` と新 `/api/v2`) は未実装。メジャーを上げる際に
  パス前置きかヘッダ選択を決める。
- レート制限の具体的な閾値は実装依存 (契約ではなく安全装置)。
