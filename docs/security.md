# セキュリティと権限モデル

Misty は **単一ユーザーのローカルデスクトップ compositor** を想定する。
ここでは既定の安全側の挙動、信頼境界、危険な opt-in、外部プロジェクトが守るべき
前提をまとめる。実装の正本は `src/bridge.rs` / `src/privileged.rs` /
`src/state.rs` / `src/js.rs` / `src/session_lock.rs`。

## 1. 前提と信頼境界

- compositor プロセスは起動ユーザーの権限で動く。設定 JS (`MISTY_CONFIG` /
  テンプレート / `//@misty-import`) は V8 で実行され、**compositor と同じ権限**を持つ。
- Wayland クライアントは通常のクライアント。ただし実行ファイル allowlist で保護
  された特権 global (IME / virtual-keyboard / data-control / session-lock) は例外。
- HTTP bridge は同一ユーザーのローカルプロセス / 同一マシン上のブラウザ UI を
  接続対象とする。**TCP を LAN や公開ネットワークへ露出しない**。
- 外部プロジェクト（テンプレート、dashboard、browser host 等）は、コアの
  セキュリティ境界を迂回する独自の特権プロトコルを要求しない。

## 2. Bridge の認証・転送

既定の設定は fail-closed 側に倒す。

- **Unix socket** (`$XDG_RUNTIME_DIR/misty-bridge.sock`):
  - パーミッション 0600 で bind する。
  - 親ディレクトリが本人所有かつ group/other 権限なし (例 `0700`) の場合だけ、
    同一ユーザーの Unix 接続をトークン省略で信頼する。
  - 親ディレクトリが共有・信頼できない場合はトークン必須。
  - `MISTY_BRIDGE_SOCK` で差し替え可能。stale な socket だけを安全に再利用する。
- **TCP** (`127.0.0.1:3939`, `MISTY_BRIDGE_PORT`):
  - `/api/*` と `/events` は**読み取り系 GET も含めて**トークン必須。
  - トークンは `X-Misty-Token` ヘッダまたは `Authorization: Bearer`。
    読み取り GET と `/events` (EventSource) は Cookie `misty_token` も許容する。
  - `?token=` クエリはログ漏えい防止のため受理しない。
  - トークンは `MISTY_BRIDGE_TOKEN`、または起動時に自動生成して
    `$XDG_RUNTIME_DIR/misty-bridge-token` (0600) に書く。既存ファイルも 0600 に揃える。
  - 乱数源異常でトークンを生成できない場合は TCP を起動しない (fail closed)。
- **Origin**: 値が存在する場合は `scheme://loopback[:port]` の完全一致のみ許可し、
  外部サイトからの CSRF/DNS リバインドを拒否する。Origin ヘッダの無いローカル CLI は
  トークン認証を前提に許可する。
- **入力上限**: リクエスト行・ヘッダ 8KiB/行・合計 64KiB・本文 1MiB。
  同時接続数・SSE 同時接続数 (16)・状態変更系レート制限 (1 秒 30 回/peer) で
  DoS を抑える。超過は 400 / 413 / 429 / 503。
- **`/ui/<path>`**: トークン不要だが、テンプレートの `ui/` と共有 `_shared/` 配下の
  静的ファイルだけを配信し、`..`・絶対パス・バックスラッシュ等の traversal を拒否する。
- **`MISTY_BRIDGE_INSECURE=1`**: 認証を無効化する開発専用フラグ。**既定・本番で
  有効にしない**。有効時はログに警告を出す。

## 3. 危険な API と opt-in

トークンを持つクライアントは同一ユーザーのローカル操作権限を持つため、信頼できる
プロセスのみ接続する。

| API / 環境変数 | 挙動 | 既定 | 注意 |
|---|---|---|---|
| `POST /api/spawn` | 文字列を `split_argv` で分割し、シェルを経由せず実行 | 認証後に利用可 | 任意のユーザープロセス起動。トークン保持者 = コード実行権限 |
| `POST /api/launch` | `.desktop` エントリを解決して argv 実行 | 認証後に利用可 | `/api/spawn` と同じ信頼境界 |
| `POST /api/eval` | V8 上で任意 JS 式を評価 | **無効**。`MISTY_ALLOW_EVAL=1` で有効 | 2 秒 watchdog・出力 1MiB 上限。本番では有効化しない。起動時警告あり |
| `POST /api/input` | 疑似入力 (`forward` で実クライアント配送も可) | 認証後に利用可 (experimental) | テスト・自動化用。通常の入力経路を迂回し得る |
| `POST /api/rules`, `DELETE /api/rules` | 外部ホスト由来 window rule の追加/解除 | 認証後に利用可 | 設定 JS の rules は上書きされない |
| `/api/emit` | `emit:<name>` キーバインド相当の疑似発火 | 認証後に利用可 (experimental) | テスト・デバッグ用 |

`/api/eval` はビルド種別に関係なく既定無効。有効化時は起動ログに明示される。
`/api/capabilities` の `eval` 要素も有効時のみ現れる。

## 4. Wayland 特権 global の allowlist

実行ファイル同意は basename 照合ではなく、起動時に canonical path + device/inode +
size/mode/owner/ctime の metadata stamp へ固定し、接続クライアントの
`/proc/<pid>/exe` の同値と照合する。対象ファイルは root または実行ユーザー所有で
group/other 書込不可の通常の実行ファイルに限る。相対パスは拒否し、PATH 検索名は
絶対ディレクトリの PATH だけで解決する。

| 環境変数 | 対象 global / 権限 | 未設定時 |
|---|---|---|
| `MISTY_IME_CLIENTS` | `zwp_input_method_manager_v2` / `zwp_virtual_keyboard_manager_v1` (キー傍受・注入) | 既定 `fcitx5,fcitx,ibus-daemon,ibus` を解決。明示的に空文字なら全て不許可 |
| `MISTY_DATA_CONTROL_CLIENTS` | `zwlr_data_control_manager_v1` / `ext_data_control_manager_v1` (非フォーカスでクリップボード読取) | 空 = 誰にも広告しない (fail-closed) |
| `MISTY_SESSION_LOCK_CLIENTS` | `ext_session_lock_manager_v1` (ロック画面表示) | 空 = 誰にも広告しない (fail-closed) |
| `MISTY_SESSION_LOCK_RECOVERY_CLIENTS` | 死亡した lock owner の recovery takeover | 空 = 誰も引き継げない (fail-closed)。`MISTY_SESSION_LOCK_CLIENTS` とは別 allowlist |

- allowlist 項目はカンマ区切り。個別の解決失敗はその項目だけ無効化し、警告ログを出す。
- 設定時点でファイルが後から差し替えられても、metadata stamp が変われば照合失敗する。
- ラッパーを allowlist に指定した場合、実際に Wayland へ接続する exec 後の実体まで
  個別に判定できない。権限を委譲しない helper だけを指定する (詳細は
  [ime.md](ime.md) の注意を参照)。
- `security-context` 内のクライアントには他の特権 global を広告しない (分離用)。

## 5. 設定ファイル・テンプレート・import の信頼

- 設定 JS は V8 で実行されるため、信頼できるファイルだけを読む。テンプレートの
  `config.js`・`//@misty-import` 先・CWD 相対 `./misty.js` は、本人または root 所有で
  group/other 書換不可のものを要求する。CWD の信頼検査を明示的に外す場合だけ
  `MISTY_TRUST_CWD=1` を使う。
- `MISTY_CONFIG` を明示してファイルが無い場合、別の設定へ勝手にフォールバックしない。
- 設定リロードは旧設定が適用した UX/状態 (overlay/layer/tile/focus 等) をリセットして
  から新設定を評価する。失敗時は現在の設定エラーとして記録し、既存の compositor は
  落とさずに継続する (可能なら Rust フォールバック / エラーバナー)。
- 外部 URL の CSS/画像は読み込まない (`/ui/` 名前空間のみ)。

## 6. session-lock と recovery

- session-lock は allowlist 必須。未設定なら global 自体を広告しない。
- lock 中は通常描画・入力を停止し、全出力の lock 表示または opaque black fallback を
  使う。lock surface 未作成・破棄時も black を維持する (fail-secure)。
- recovery takeover は **別 allowlist** に属する client が owner 死亡後に限り可能。
  認証は recovery client の責務。token は `MISTY_RECOVERY_TOKEN` /
  `MISTY_RECOVERY_TOKEN_FILE` (既定 `~/.config/misty/recovery.token`) を
  定数時間比較で扱う。token ファイルは本人だけが読める権限で管理する。
- PAM 等の OS 認証 backend は recovery client 側の課題であり、コアは提供しない。

## 7. 依存・第三者ソフトウェアと配布

- Misty 本体のライセンスは MIT (`LICENSE`)。Smithay の local patch は upstream の
  MIT ライセンスを保持する。
- Rust 依存クレートには MIT / Apache-2.0 / BSD / MPL-2.0 / Unicode-3.0 / Zlib 等が
  含まれる。配布物を作る場合は `THIRD_PARTY_NOTICES.md` と各依存のライセンス条項を
  確認し、必要な notice を同梱する (詳細は [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md))。
- Deno/V8・Blitz/Stylo 等の外部コンポーネントはそれぞれのライセンスとサプライチェーン
  管理に従う。Misty は通知・ブラウザ・IME 等の外部ソフトウェアを Repository に
  同梱せず、ユーザーが選択して標準プロトコル / bridge 経由で接続する。

## 8. 既定の安全側挙動の確認

- 認証なしの `/api/*` は 403。`?token=` も拒否。Unix socket は 0600。
- `MISTY_ALLOW_EVAL` 未設定時は `/api/eval` が無効。`/api/capabilities` に `eval` が
  出ない。
- IME / data-control / session-lock の allowlist 未設定時は対応 global が
  クライアントへ広告されない (E2E `allowlist fail-closed`)。
- 回帰テスト: `tests/e2e.sh` の auth/SSE/allowlist/leases 検査、`src/privileged.rs` の
  identity 照合 unit test、`src/session_lock.rs` の recovery/denied object テスト。
