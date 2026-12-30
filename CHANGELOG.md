# Changelog

このプロジェクトの主な変更を記録する。形式は [Keep a Changelog](https://keepachangelog.com/ja/1.1.0/)
に概ね従い、バージョンは [SemVer](https://semver.org/lang/ja/) を基本とする
(ブリッジ API の互換境界は `api` メジャー。詳細は [docs/bridge-api.md](docs/bridge-api.md))。

## [Unreleased]

### Changed (Breaking — rename to Misty)

- プロジェクト名を **Misty Compositor** に統一した。CLI バイナリ
  (`misty-compositor`)、環境変数 (`MISTY_*`)、設定 JS のグローバル (`Misty.*`)、
  `data-misty` / `__misty_on_*` フック、NixOS module (`programs.misty`)、
  Wayland socket / bridge socket / token / state path、script 名、ドキュメントと
  テストの識別子をすべて `misty` 系へ変更した。旧識別子の別名は提供しない。
- [docs/roadmap.md](docs/roadmap.md) §0 を再評価に基づき改訂した。単一の
  `Misty-Ecosystem` をコアの成果物・卒業条件にせず、ユーザーが他の Repository から
  Waybar / mako / wofi / fuzzel / foot / kitty / Firefox / fcitx5 / swaybg / swaylock /
  swayidle / grim / slurp / wl-clipboard 等を借用して Misty 上で動かせることを重視する。
  Stage 1〜3 (公開契約確定 → Core 1.0 → Core 1.0 後の保守・相互運用)、Core 1.0 完了条件、
  現状評価 (§0.6)、P0/P1/P2 ロードマップ (§0.7) を記載した。

### Added

- WebDesk Phase 1 向けの汎用 Core primitive を追加 (API `1.1.0`):
  `POST /api/template/event` / `Misty.on("template-event")` による Template 制御、
  `Misty.publishTemplateState(state)` / `GET /api/template/state` / SSE `template-state` /
  `template-reloaded` による状態公開、`state-changed` (windows/outputs/workspace の
  coalesce 通知) を追加した。Template 状態は 512 KiB 上限・reload 時リセット。
  `/ui/*` は `.mjs` / `.wasm` / フォント / 画像等の Web MIME と
  `Cache-Control: no-cache` / `X-Content-Type-Options: nosniff` を返す。
  layer-shell の `keyboard_interactivity` が `none` へ変わった既存サーフェスから
  アクティブウィンドウ (または次の exclusive layer) へフォーカスを戻す。unit test と
  NixOS 上のネストした Misty + WebKitGTK host で動作を確認した。
- `ext-workspace-v1` (staging) を追加し、Waybar の `ext/workspaces` モジュール向けに
  workspace group / workspace handle を公開するようにした。固定 index 0..9 と使用中・
  active index を通知し、group へクライアントの `wl_output` を紐付け、workspace handle の
  `activate` 要求で `Misty.setWorkspace()` 相当の切り替えを行う。`examples/fake-ext-workspace.rs`
  と headless E2E (manager/group/workspaces 広告、activate、HTTP 切替の通知、stop の
  `finished`) を追加した。実 Waybar 0.15.0 の `ext/workspaces` でも隔離 headless
  session にて manager bind、workspace 0..9/active state の受信、ボタンクリックの
  `activate` による `/api/state.workspace` 切替と bar 再描画を確認した。
- `scripts/device-verify/performance-check.sh` と
  [docs/performance.md](docs/performance.md): Core 1.0 の性能判定基準を追加。bridge のみで
  一時 per-output CSS animation overlay を設定して `last_frame_ms` / `overlay_ms` /
  frames を計測し、idle skip、daily interactive workload (bar + terminal + browser +
  pointer motion) の `last_frame_ms` p95 <= 8ms、full-screen animation stress の
  `last_frame_ms` p95 <= 20ms / max <= 30ms、`overlay_ms` p95 <= 4ms (gate) / <= 5ms
  (stress) を判定する。実機 1080p の実測は daily p95 0.62〜1.58ms、overlay p95
  3.5〜4.0ms。連続フルスクリーンアニメーションの実効 fps は 35〜58fps (2画面 soak 約
  38fps) で 60fps を安定維持できない既知の制限として記録し、R-2 GPU migration は
  v1.0.0 blocker にせず P1 で継続監視する。
- `scripts/device-verify/client-compat-check.sh`: 外部インストール済みクライアントの
  非破壊互換性チェックを追加・拡充 (Waybar / mako / foot / kitty / wofi / fuzzel /
  swaybg / swayidle / grim / wl-clipboard / Xwayland)。未導入バイナリと対話操作は SKIP。
  Waybar の tooltip/context menu xdg_popup と menu action click、出力別設定/margin、
  `MISTY_BIN` による隔離 fractional scale 確認 (`1.5` で logical `1280x720`・2x
  `2560x64` buffer)、wofi/fuzzel の候補選択キーボード/クリック起動、任意の実アプリ IME
  (`MISTY_COMPAT_IME=1` で fcitx5 を kitty / GTK zenity / Firefox の通常 text-input-v3
  で確認、`MISTY_ZENITY` で GTK entry binary 指定)、DRM session 用の手動 swaylock
  チェック (`MISTY_COMPAT_SWAYLOCK_MANUAL=1`、`MISTY_SESSION_LOCK_CLIENTS` と実パスワード
  入力が必要) を追加した。隔離 headless 2 出力の final 実行で
  **PASS=36 / FAIL=0 / SKIP=4** (SKIP は grim/swaybg の headless 描画なし、swaylock の
  DRM 手動確認待ち、slurp 対話操作)。
- [docs/client-compatibility.md](docs/client-compatibility.md): 外部クライアント互換性
  マトリクスを追加。mako (**PASS=3/0**)、foot、wofi/fuzzel (候補のキーボード・クリック
  起動含む)、Firefox + host (**PASS=10/0**) と通常 text-input-v3 IME、fcitx5 (overlay
  **PASS=6/0** + kitty/GTK/Firefox **3/0**)、Waybar v0.15.0 (両画面 `top`/`1920x32`
  layer surface、click、tooltip/context menu popup、出力別設定/margin、fractional scale、
  `keyboard_interactivity=none`)、swaylock-effects の隔離調査結果 (winit の present
  evidence 制約・headless の screencopy 制約・実 DRM 手動確認待ち) を実機記録した。
  Waybar の exclusive zone 反映漏れ・`Misty.outputs()[].usableX` の global 座標・layout
  hook の usable 未伝達を P0 互換性バグとして記録した。
- Stage 1 公開契約: [docs/layout-contract.md](docs/layout-contract.md) /
  [docs/tile-contract.md](docs/tile-contract.md) / [docs/bridge-api.md](docs/bridge-api.md)
  のイベント・`/api/state` 監視フィールド契約 / [docs/templates.md](docs/templates.md) の
  テンプレート構成・`requires` 契約。`--check-template` は `requires` の object 性、
  `api` 値、`minVersion` semver 形式を検証するようになり、unit + E2E 回帰テストを追加。
- セキュリティ・権限モデル [docs/security.md](docs/security.md)、配布向け
  [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) (526 crates)、対応環境・制限・
  移行手順を [docs/getting-started.md](docs/getting-started.md) に追加。
- theme CSS・viewport・config reload の document 再構築で、同一 `id` / `data-misty` /
  `name` 要素の focus・text 入力値・selection・IME target を復元する連続性処理と
  unit / E2E 回帰テストを追加 (明示的な source 差し替えで identity が消えた場合は解除)。
- Stage 1 契約の `/api/state` 監視フィールド検証と config reload 連続性 E2E を追加。
- キーボードだけで scene UI を操作する Enter/Space 活性化: フォーカス中の
  `data-misty` コントロールで Enter/Space を押すと `__misty_on_element` へ
  `click` イベントが届く (Tab でフォーカス巡回、disabled・修飾キー付きは非活性)。
- focus 要素の AccessKit semantics (`/api/state` の `uiScenes[].focusedSemantics`:
  `{role, label, description, disabled}`)。
- `POST /api/input` の `forward:true` が `pointer-button` も client へ配送する。
- 外部 notifier (mako / dunst 等) の利用手順 [docs/external-notifier.md](docs/external-notifier.md)
  と、最小 layer-shell client による headless 回帰 E2E (`examples/fake-layer-shell.rs`)。
- 親子 XDG popup (menu + submenu) の回帰 E2E (`examples/fake-xdg-popup.rs`):
  headless で configure / 子が親より前面で入力を受けること / 親領域の入力 /
  close 時の連鎖破棄、winit 実ピクセルで root<parent<child の描画順を検証。
- `examples/fake-layer-shell.rs` の出力選択 (`FAKE_LAYER_OUTPUT_INDEX`) と
  2出力 headless での layer-shell 配置 / 90・270度 transform 追随 / pointer 座標 E2E。
- 回帰 fuzz corpus (`tests/fuzz-corpus/`: config JSON / synthetic input JSON /
  scene HTML・CSS) と unit + bridge E2E 検証 (Q-3 の一次対応)。
- Sprint 1 残入力検証: IME 候補窓の caret 追従・破棄・disable を検証する
  `examples/fake-ime-popup.rs` + E2E (`/api/ime.popup_list` 観測含む)、client DnD の
  `examples/fake-dnd.rs` + E2E (click grab serial / offer accept / Copy 交渉 / drop / finish)、
  uinput absolute device 検証スクリプト `scripts/device-verify/uinput-absolute-check.sh` /
  `uinput_emit.py` (実機権限制約時は SKIP 理由を表示)。実機テスト手順
  [docs/device-testing.md](docs/device-testing.md) を追加。
- アクセシビリティ (E-8): read-only `GET /api/accessibility` で全 scene の AccessKit
  semantics tree を公開。`Misty.configure({accessibility:{highContrast}})` /
  `MISTY_HIGH_CONTRAST=1` / `/api/state.accessibility.highContrast` と高コントラスト用
  CSS 変数 (`--misty-high-contrast` 等) を追加。Shift+Tab の focus 巡回を回帰テスト化。
- 性能 (R-1/R-6): overlay の前回 pixmap との差分 bbox で未変化時の texture 再 import を
  省略し DRM damage を差分矩形へ限定。不透明要素の opaque region が完全に覆う要素を
  スキップする occlusion 短絡と `/api/stats/frame.occluded_elements` を追加。
- config / scene の deterministic byte mutation fuzz を unit test に追加し、
  `tests/e2e.sh` に IME popup / client DnD / `/api/accessibility` / high-contrast の
  回帰 E2E を追加。
- DRM CI スパイク用 `.github/workflows/drm-spike.yml` を追加。
- IV-3 実機自動検証 `scripts/device-verify/uinput-constraint-check.sh` を追加。absolute
  pointer × pointer-constraints の locked / confined で motion 抑止・relative 維持・
  release 復帰を確認し、`uinput-absolute-check.sh` に absolute pointer の座標マッピング
  検証を追加。`examples/fake-pointer-constraints.rs` は
  `FAKE_POINTER_CONSTRAINTS_REGION=x,y,w,h` で任意の制約領域を指定できる。
  2026-12-20 の実機結果は `uinput-absolute-check.sh` **PASS=2/0**、
  `uinput-constraint-check.sh` **PASS=4/0**。
- NixOS module (`programs.misty`) の実ログイン起動・systemd 自動再起動、実機 physical
  HDMI hotplug、2画面 30 分 soak (**1801.54s / PASS**, failures 0) を確認し、
  [docs/device-testing.md](docs/device-testing.md) / [docs/roadmap.md](docs/roadmap.md)
  に記録した。
- `Misty-Ecosystem` flagship シナリオ実機検証: Atlas での `foot` terminal tile /
  `wofi` launcher / fcitx5 IME (**PASS=6/0**)、`misty-web` host + Firefox dashboard
  (**PASS=10/0**)、`mako` 通知 (**PASS=3/0**)。外部側の dashboard port 3939/`?base=`、
  旧 `/api/notify` 依存除去、テンプレートの端末/ランチャー環境変数対応も実施。

### Changed

- DRMバックエンドで、クライアントの新規commitがフレームdeadlineより前に
  到着した場合も、前フレームのvblank acknowledgement完了後は次deadlineまで
  待たずに即描画するようにした。さらに共通メインループで、Wayland displayの
  event-loop fdをcalloopの監視対象に追加し、クライアントcommitで即時起床する
  ようにした。またDPMS/描画後の`flush_clients`を毎周回の末尾で行い、DRM vblank
  acknowledgementで完了したframe callbackを次のdispatch timeoutまで抱え込まない
  ようにした。これによりframe callback駆動のクライアント (WebKitGTKのCSS
  アニメーション等) がcommit/flush待ちで20fps程度に落ちる問題を改善する。
  pending frame中は従来どおり次vblankを待つ。
- Nix パッケージのビルドを `crane` に移行し、依存クレートを
  `misty-compositor-deps` として別 derivation にキャッシュするようにした。
  `src/` だけを変更した場合は依存クレートを再ビルドせず、Misty 本体とローカル
  patch の `smithay` だけを再コンパイルする。toolchain (rustc/cargo 1.98.1)、
  `--locked --features drm`、テスト実行、V8 プリビルド静的ライブラリ、runtime
  wrapper、テンプレート同梱は従来どおり維持する。ローカルで
  `misty-compositor` のビルド成功と、`src/main.rs` 変更時に
  `misty-compositor-deps` の derivation が不変であることを確認した。
- [docs/getting-started.md](docs/getting-started.md) の NixOS flake 導入手順を、
  公開 Repository の `github:krluke/misty` と private fork 向けの
  `git+ssh://git@github.com/krluke/misty?ref=main` の両方、および
  `nix flake update` / `nixos-rebuild switch|boot` の手順が分かる形に更新した。
  Repository の公開名変更 (`krluke/Compositor` → `krluke/misty`) をドキュメントの
  GitHub URL 参照へ反映した。
- 部分再描画の現状文書 ([docs/partial-redraw.md](docs/partial-redraw.md)) と
  [docs/html-css.md](docs/html-css.md) / [docs/js-api.md](docs/js-api.md) の記述を
  R-1 実装・フォーカス復元・見出し構成に合わせて更新した。
- DRM の screencopy (`grim -o`) を再検証し、PNG/PPM とも 1920x1080 で成功することを
  [docs/device-testing.md](docs/device-testing.md) / [docs/roadmap.md](docs/roadmap.md)
  に記録した (旧手順書の失敗記録を修正)。

### Fixed

- Wayland 窓の描画が CSD の影マージンを含むルート surface 全体のサイズを基準に
  表示矩形へ非一様スケールされ、Firefox 等で内容が縦横別に縮小されて右・下に
  余白が出る問題を修正した。XDG window geometry の内容サイズを基準にし、通常窓は
  1:1 等倍、光学ズーム (`bufW`/`bufH`) とズームアニメーション時だけ表示サイズへ
  スケールする。クライアントが端末セル境界等で configure とわずかに異なるサイズを
  commit した場合も引き伸ばさない。
- NixOS module が生成する display-manager 用 `.desktop` の `Exec=` で、
  `settings` の値に空白を含む場合 (例: `MISTY_LAUNCHER="wofi --show drun"`) に
  Ly 等のセッション起動が即失敗する問題を修正した。Ly は Exec 内の二重引用符付き
  値でも空白で分割してしまうため、環境変数・`configFile`・追加引数を空白を含まない
  store-path のセッションランチャースクリプトへまとめ、`.desktop` の Exec はその
  パスだけを指すようにした。
- wlr-layer-shell の `keyboard_interactivity=exclusive` 面 (wofi/fuzzel 等の
  ランチャー) が map 時にポインタクリックなしでキーボードフォーカスを取得しない
  問題を修正した。exclusive 面が最初のバッファを commit した時点でフォーカスを
  付与し、破棄時はアクティブ窓または次の exclusive 面へフォーカスを戻す。
  `fake-layer-shell` の keyboard exclusive モードと headless E2E 回帰を追加し、
  ローカル E2E は **458 passed / 0 failed**。実機では wofi/fuzzel の Esc 終了を確認。
- wlr-layer-shell の exclusive zone が Waybar 等の起動・停止・ack_configure で
  `/api/outputs` / `Misty.output().usable` / レイアウトに反映されない問題を修正した。
  layer surface の commit / ack_configure / destroy で usable area の前後を比較し、
  変化時に `layout_dirty` と snapshot を即時更新する。`Misty.outputs()[].usableX/Y` を
  契約どおり出力 local 座標へ統一し、`__misty_on_layout` の第2引数 `output` に
  `OutputInfo` 全体 (`usableX/Y/W/H` 含む) を渡す。`Misty.layout.*` ヘルパは
  `output` の usable 領域が存在すればそれを既定の配置基準にする。
  fake-layer-shell の exclusive zone 対応 headless E2E (commit/destroy/再レイアウト/
  multi-output local usable) を追加し、ローカル E2E は **457 passed / 0 failed**。
  実機 Waybar v0.15.0 (2 出力) で **PASS=9 / FAIL=0** を確認した。
- NixOS module (`programs.misty`) の `settings` / `configFile` / `extraArgs` を
  `autoStart` の systemd サービスだけでなく、`templates` から生成するログイン
  セッション `.desktop` の `Exec` にも渡すよう修正した。
  [docs/getting-started.md](docs/getting-started.md) に外部クライアントを
  systemd user service / 起動スクリプトから組み合わせる手順を追記した。
- `scripts/device-verify/uinput_emit.py` が `fcntl.ioctl` に `ctypes.byref` を渡して
  失敗する問題を修正し、pointer mode / `--points` / compositor 登録待ち
  (`--wait-api-url`) を追加。
- Nix package の check phase で sandbox に Wayland/EGL 実行時ライブラリパスが無く
  unit test が `NoWaylandLib` で失敗する問題を修正 (`nix/package.nix`)。
- `--check-template` が不正な `requires` (非 object / 不正な `minVersion` 形式) を
  見逃す問題を修正。
- wlr-layer-shell の初期 configure を client の initial commit 後に `arrange()` 後の
  pending state で送るよう修正 (設定済みの anchor/size が反映された configure になる)。
- headless バックエンドが client commit 契機で通常 window / layer の frame callback を
  返すよう修正 (外部 layer-shell 通知デーモン等の描画完了・クリック dismiss が進む)。

## [0.1.0] - 2026-12-17

最初の機能リリース。プログラマブル・タイルキャンバス・コンポジタとして、
コア (Wayland サーバ能力 + 設定 JS + ブリッジ API) を単体で成立させた。

### Added

- **レイアウト / タイル**: グリッド・マスタースタック等の JS レイアウトポリシー
  (`__misty_on_layout` / `Misty.layout.*`)、出力内任意矩形の HTML/CSS タイル
  (`Misty.setTile` / `setTileFor`)、装飾描画、フローティング・ワークスペース・
  マルチ出力 (per-output overlay/layer/tile/layout/theme)。
- **内蔵 UI**: Blitz による HTML/CSS scene 描画 (`setOverlay` / `setLayer` /
  `setTile`)、scene-local DOM、`data-misty` イベント、IME (text-input-v3 /
  input-method-v2)、focus/scroll/hover。
- **標準プロトコル**: core / wlr-layer-shell / foreign-toplevel / idle-inhibit /
  screencopy / pointer-gestures / pointer-constraints / keyboard-shortcuts-inhibit /
  data-control / session-lock / XWayland / XDG popup 等。
- **ブリッジ API**: HTTP (`/api/*`)・SSE (`/events`)・`/ui/<path>` 静的配信。
  `GET /api/version` は `{api: "1", apiVersion: "1.0.0", compositor, deprecated: []}`
  を返し、互換ポリシーを [docs/bridge-api.md](docs/bridge-api.md) に固定。
- **CLI**: `--template` / `--config` / `--backend` / `--new-template` /
  `--check-template` / `--version` / `--help`。
- **Nix**: flake package / devShell、NixOS module (`programs.misty`、
  `templateDir` オプション)、DRM バックエンド (`--features drm`)。
- **検証**: unit テスト 509 (default) / 528 (`--features drm`)、コア E2E 395 項目、
  外部テンプレート E2E 73 項目 (`misty-ui`)。
- **ドキュメント**: [docs/getting-started.md](docs/getting-started.md)、
  [docs/bridge-api.md](docs/bridge-api.md)、[docs/templates.md](docs/templates.md)、
  [docs/js-api.md](docs/js-api.md)、[docs/html-css.md](docs/html-css.md)、
  [docs/roadmap.md](docs/roadmap.md)。

### Changed

- **コアと UX の分離**: 通知 UI/キュー、外部ブラウザ監督 (browser host / dashboard)、
  UX テンプレート (`standard` / `atlas` / `_shared`) をコアから削除し、外部プロジェクト
  (`Misty-Ecosystem`) へ移管。コアに残すのは Wayland サーバ内でしか実現できない能力
  (`setLayer` / `setTile` / `setOverlay` / layer-shell / レイアウト / bridge API) のみ。
- **外部ブラウザ監督**: 汎用 window rule (`POST /api/rules`) と外部 host プロセスへ置換。
- **テンプレート**: コアは雛形 `templates/_template` と探索・検証・配信機構のみを持ち、
  `standard` / `atlas` は `MISTY_TEMPLATE_DIR` 等から実行時に探索する。
  既定名は `standard` のまま (未配置なら Rust フォールバックで起動)。
- **通知**: コアの通知 API (`/api/notify*` / `Misty.notify` 等) を削除。
  通知は外部 notifier と汎用 layer/overlay 能力で再構成する方針。

### Deprecated

- なし (`/api/version` の `deprecated` は空配列)。

### Removed

- `notification.rs` と通知関連 API / scene slot / 通知ゾーン。
- `external_client.rs` (内蔵 browser 監督) と内蔵 dashboard。
- コア同梱の UX テンプレート (`templates/standard`, `templates/atlas`,
  `templates/_shared`)。

### Known limitations

- 通知の eDP 表示経路は未復旧 (外部 notifier の実装待ち)。
- 実機入力の一部 (絶対入力デバイス・click grab + DnD・XDG popup 親子・layer-shell・
  IME popup) は手順書止まりで、uinput 等による自動検証は未完了。
- 性能 (R-1〜R-6)、アクセシビリティ (E-8) は未着手。
