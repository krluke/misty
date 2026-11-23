# 内蔵オーバーレイの IME / テキスト入力 — スコープ判断

対象: 内蔵HTMLオーバーレイ (Blitz) 上の `<input>` / `<textarea>` への入力。
クライアントアプリ (GTK/Qt等) のIMEは既存の text-input-v3 + input-method-v2
経路 (`src/ime.rs`) でそのまま機能しており、本書の対象外。

## 結論 (スコープ)

入力方式が性質の異なる2段階に分かれるため、**Tier 1 / Tier 2** に分割する。

| | Tier 1: 直接キーボード入力 | Tier 2: 外部IME (変換) |
|---|---|---|
| 内容 | Latin文字と編集キー (矢印/Backspace/Home/End/Tab/Enter 等) | fcitx5/ibus による日本語等の変換入力 |
| 対象文字 | ASCII/ラテン | 任意 (IME依存) |
| 状態 | **実装済み** | **実装済み・実機検証済み** (fcitx5 + mozc) |
| 依存 | なし | `wayland-client` (in-process text-input client) + `zwp_virtual_keyboard_manager_v1` |

理由: Tier 1 は Blitz が持つ編集モデル (`TextInputData`) へキーを渡すだけで完結し、
自己完結・テスト可能。Tier 2 は smithay のプロトコル配線の制約により、
オーバーレイを「本物の text-input-v3 クライアント」にしないと変換結果を
受け取れないため、別マイルストーンとして切り出す。Tier 1 は Tier 2 の土台
(フォーカス判定・キー配送・描画) でもある。

## Tier 1: 直接キーボード入力 (実装済み)

- 使い方: `<input data-nexus="query">` を置く。クリックでフォーカスし、
  以降のキーはオーバーレイへ配送される (下のウィンドウへは流れない)。
- 実装:
  - `UiEngine::wants_keyboard()` … フォーカスノードが `<input>`/`<textarea>` か。
  - `UiEngine::handle_key(&UiKey)` … `BlitzKeyEvent` に翻訳し
    `Document::handle_ui_event(UiEvent::KeyDown)` へ渡す。
  - `src/input.rs` … キーボード転送 (`keyboard.input`) のフィルタで、
    オーバーレイがテキスト入力を要求していれば `FilterResult::Intercept` して
    クライアントへ流さない。keysym は `ui_key_from_keysym()` で `UiKey` 化
    (修飾付きショートカットは修飾前のラテン文字を採用)。
- 制限:
  - Latinate のみ (IME無し)。日本語等の変換入力は不可。
  - IME候補ウィンドウは出ない (Tier 2)。
  - `data-nexus` は **入力要素自身** に付ける (祖先に付けるとフォーカスが
    その祖先になり `wants_keyboard` が false になる)。

## Tier 2: 外部IME連携 (コア実装済み)

### 制約 (調査結果)

smithay 0.7 の input-method-v2 実装は、IMEの `commit_string` /
`set_preedit_string` / `delete_surrounding_text` を **フォーカス中の
text-input-v3 プロトコルリソースへ直接転送** する:

- `ZwpInputMethodV2::CommitString` 等は `TextInputHandle::with_active_text_input`
  で `ZwpTextInputV3` リソースへ `commit_string()` するだけ
  (`wayland/input_method/input_method_handle.rs`)。
- コンポジタが実装する `InputMethodHandler` は **popup のみ** のフックで、
  commit/preedit は観測できない。
- `TextInputHandle` は実クライアントの `ZwpTextInputV3` リソースと `WlSurface`
  に対してのみ動作し、コンポジタ内部の仮想 text-input を登録するAPIは無い。

したがって「IMEの変換結果」は、オーバーレイが本物の text-input-v3
クライアントでない限り取得できない (現状は破棄される)。

### 選択肢

1. **プロセス内 text-input-v3 クライアント (推奨)**
   compositor が socketpair で自分自身の Display に接続し、`wayland-client` で
   `zwp_text_input_manager_v3` を bind する。オーバーレイの入力欄フォーカス時に:
   - `seat.text_input().set_focus(Some(dummy_surface))` + `enter()` で
     text-input フォーカスをこのクライアントへ向ける (smithay は通常
     キーボードフォーカスと同期するため、上書きが必要)。
   - クライアントから `enable` / `set_cursor_rectangle` / `commit` を送る。
   - IME からの `commit_string` / `preedit_string` / `done` を受信し、
     `UiEngine::handle_ime(UiImeEvent::Commit/Preedit/...)` へ渡す。
   - 必要な作業: `wayland-client` 依存の追加、ソケットペアと専用
     `EventQueue` の生成、メインループへの非ブロッキング poll 統合、
     ダミー `wl_surface` のライフサイクルとフォーカス競合の調停。
2. smithay の input_method / text_input を vendoring して commit を横取り
   — private 依存が多く現実的でないため却下。
3. smithay 上流に「コンポジタ内部 text-input」フックを提案 — 長期。

### 実装 (選択肢1: プロセス内クライアント)

`src/ime_overlay.rs` に実装済み:

- 起動時に `NexusState::new` が socketpair を作り、片端を `DisplayHandle::insert_client`
  で自分自身へ接続、もう片端を `wayland_client::Connection::from_socket` で
  クライアント化する (`ImeOverlay`)。
- `wl_registry` → `wl_compositor` / `wl_seat` / `zwp_text_input_manager_v3` を
  bind し、ダミー `wl_surface` と `zwp_text_input_v3` を作る。
- メインループ (`backend.rs::run_loop`) が毎周 `ImeOverlay::pump()` を非ブロッキング
  (poll(0) + `dispatch_pending`) で呼び、`commit_string`/`preedit_string`/
  `delete_surrounding_text` を `UiImeEvent` にして `UiEngine::handle_ime` へ渡す。
- `CompositorHandler::new_surface` がこのクライアントの surface を捕捉し、
  `NexusState::set_overlay_ime_active(true)` がサーバ側 text-input フォーカス
  (`TextInputSeat::text_input().set_focus/enter`) をダミー surface へ向ける。
  クライアントは `enable` + `set_cursor_rectangle` + `commit` を送り、
  IME (fcitx5等) が変換結果を返す。無効化時はキーボードフォーカスの面へ戻す。
- キーボード配送: IME が `keyboard_grabbed()` の間はキーを IME に流し、
  そうでなければ Tier 1 が直接編集する。
- Blitz 側の受け口 (`UiEngine::handle_ime` → `BlitzImeEvent` → `UiEvent::Ime`) は
  Tier 1 実装時に用意済み。

### fcitx5 / 実IME の初期化 (`zwp_virtual_keyboard_manager_v1`)

fcitx5 は `zwp_input_method_manager_v2` だけでは input method を生成せず、
`zwp_virtual_keyboard_manager_v1` も広告されていないと初期化を中止する
(fcitx5 issue #260)。そのため `NexusState::new` では
`InputMethodManagerState` と `VirtualKeyboardManagerState` の両方を
`ime_global_filter` 付きで初期化する (`delegate_virtual_keyboard_manager!` も必要)。
この2つのglobalは、許可された実行fileのclientにだけ広告される。

許可されたfcitx5が `get_input_method` を呼び、フォーカス時に `activate` →
キーボード grab → 変換結果が `commit_string`/`preedit_string` で届く。
実機 (fcitx5 5.1.23 + mozc) で「にほんご」→ 変換 → `Commit("日本語")` を確認済み。

注意 (セキュリティ): これらのグローバルを任意クライアントへ広告すると、
input-method の keyboard grab による**キー入力の傍受**や virtual-keyboard に
よる**任意キー注入**を許してしまう。そのため実行fileの許可リストで制限する。

- 既定: `fcitx5,fcitx,ibus-daemon,ibus` をPATHから解決して許可。
- 変更: 環境変数 `NEXUS_IME_CLIENTS` (カンマ区切り)。項目はPATH検索名または
  絶対path。空文字で全拒否。
- 起動時に各項目をcanonical path + device/inode + size/mode/owner/ctimeの
  metadata stampへ固定する。各項目は独立して解決され、1項目の失敗で他を
  無効化しない。global bind時はSO_PEERCREDのPIDから `/proc/<pid>/exe` を取り、
  許可項目と全項目を照合する。basenameだけの比較や相対pathは拒否する。
- global bind前に別binaryへ`exec`すると新binaryのidentityで判定される。
  一方、bind後に`exec`しても、その接続が既に得た権限は維持される。
  接続済みWayland fdを他processへ委譲した場合も、同一connectionの権限が委譲先へ
  移るため、allowlistは委譲先を個別に再判定できない。
- `LD_PRELOAD` やcompositor起動前のsame-userによる実行file改変は、この
  pathname/device/inode方式では判別できない。allowlistは起動時snapshotであり、
  非改変性・コード完全性を証明する境界ではない。

確実に分離したいIMEは絶対pathで指定し、許可processがWayland接続を委譲しない
運用とする。より強い境界が必要なら、compositorが起動するhelperが
inherited fd/tokenを引き継ぐ方式を検討する。

### カーソル位置と候補ウィンドウ

- `UiEngine::caret_rect()` (Blitz実装) が、フォーカス中の入力欄の
  カーソル矩形を CSS px (=論理px) で返す。`document文字座標` +
  `content_box` + parley の `cursor_geometry`/`scale` - `scroll_offset`。
- `ImeOverlay` が `set_cursor_rectangle` として送信し、`refresh_overlay_ime_cursor`
  が入力・変換のたびに再送する。候補はダミー surface を原点 (0,0) とみなして
  カーソル位置に追従する。
- 同じ矩形の再送は抑止する (`last_cursor`)。fcitx5 は `set_cursor_rectangle` を
  受けると preedit を再送出するため、無条件に再送すると 30ms 周期の
  preedit↔cursor ループになる。

### 外部IME候補windowのparent origin

外部IMEが `zwp_input_method_v2` 経由で作る候補window (`src/ime.rs`) は、
popupの相対locationへparent surfaceのglobal originを加算して配置します。
parent originのresolverは次のsurface種別を扱います。

- xdg toplevel root、およびそのxdg popup
- layer-shell root、およびそのpopup
- X11 windowへ関連付いたwl surface
- subsurfaceの親鎖 (rootまでの相対offsetを合成)

X11関連surfaceはwindowのSpace locationを基準にし、関連surface tree内の相対
offsetだけを加算します。global logical座標を求めた後、候補windowを含む各出力の
originへ変換して描画するため、2画面境界をまたぐ候補windowやlayer-shell popupも
monitor左上へ飛ばされません。
候補windowは挿入順を保持し、repositionでは順序を動かさず、dismiss後の再作成は
新しい前面要素として扱います。各候補のsurface tree内もbottom-to-topへ正規化します。
parent種別を判別できない場合は、protocol callbackが保持した親locationをfallbackへ
使います。

### 複雑スクリプト (CJK) の分節

`Cargo.toml` で `parley` の `complex-scripts` を有効化している。これにより
`parley_engine` が `WordSegmenter/LineSegmenter::new_dictionary` を使い、
ICU4X の同梱辞書 (`compiled_data`) で日本語・中国語の単語分割/改行を行う。
未設定だと `new_for_non_complex_scripts` になり
「No segmentation model for complex script」警告が出ていた。

### テスト

- `examples/fake-ime.rs`: 検証用の最小 IME (`zwp_input_method_v2` クライアント)。
  `activate`→`done` で確定文字列 (`FAKE_IME_COMMIT`、既定 `テスト`) を commit する。
- `tests/e2e.sh` の "overlay IME" セクションが、オーバーレイの `<input>` を
  クリック → `fake-ime` が commit → compositor ログに
  `overlay IME apply: Commit(...)` が出ることを検証する (実IMEデーモン不要)。
- `/api/input` の合成キーに `"forward": true` を付けると、実キーボードと
  同じ `KeyboardHandle::input` 経路へ流れる (`src/input.rs::synthetic_key`)。
  `"code"` は xkb/X keycode (evdev + 8)。これで fcitx5 を実キー無しで駆動できる。
  例: `{"type":"key","code":57,"pressed":true,"forward":true}` (n)。
  実fcitx5検証手順: 入力欄をクリック → (必要なら Ctrl+Space で mozc へ切替) →
  ローマ字を送る → space で変換 → enter で確定。ログの
  `overlay IME apply: Preedit/Commit` で確認する。

### 既知の制限

- IME が grab 中に fcitx5 が未処理キーを `zwp_virtual_keyboard_v1` で返すが、
  オーバーレイは Wayland クライアントではないためそのキーはオーバーレイへ
  届かない (直接入力モードの ASCII が落ちる)。変換確定は
  `commit_string` 経路なので影響しない。必要なら virtual keyboard の
  キーを in-process クライアントの `wl_keyboard` で受けて UI へ流す。
- 対象グローバルはcanonical path + device/inode + metadataの許可リストで
  制限している (上記注意)。許可リストに無いIMEを使う場合は
  `NEXUS_IME_CLIENTS` で絶対pathを指定する。
- 周辺テキスト (`set_surrounding_text`) はフォーカス中の入力値と
  カーソル/アンカー (バイト) を送る。変換中 (`composing`) は送らない。
