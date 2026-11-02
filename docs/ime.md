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
| 状態 | **実装済み** | **コア実装済み** (候補位置/実機検証は残) |
| 依存 | なし | `wayland-client` (in-process text-input client) |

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

### カーソル位置と候補ウィンドウ

- `UiEngine::caret_rect()` (Blitz実装) が、フォーカス中の入力欄の
  カーソル矩形を CSS px (=論理px) で返す。`document文字座標` +
  `content_box` + parley の `cursor_geometry`/`scale` - `scroll_offset`。
- `ImeOverlay` が `set_cursor_rectangle` として送信し、`refresh_overlay_ime_cursor`
  が入力・変換のたびに再送する。候補はダミー surface を原点 (0,0) とみなして
  カーソル位置に追従する。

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

### 残作業

- fcitx5 等の実IMEでの変換入力は手動確認 (実機で `fcitx5` を
  コンポジタの socket に接続し、入力欄をクリックして変換)。
