# Changelog

このプロジェクトの主な変更を記録する。形式は [Keep a Changelog](https://keepachangelog.com/ja/1.1.0/)
に概ね従い、バージョンは [SemVer](https://semver.org/lang/ja/) を基本とする
(ブリッジ API の互換境界は `api` メジャー。詳細は [docs/bridge-api.md](docs/bridge-api.md))。

## [Unreleased]

### Fixed

- wlr-layer-shell の初期 configure を client の initial commit 後に `arrange()` 後の
  pending state で送るよう修正 (設定済みの anchor/size が反映された configure になる)。
- headless バックエンドが client commit 契機で通常 window / layer の frame callback を
  返すよう修正 (外部 layer-shell 通知デーモン等の描画完了・クリック dismiss が進む)。

### Added

- キーボードだけで scene UI を操作する Enter/Space 活性化: フォーカス中の
  `data-nexus` コントロールで Enter/Space を押すと `__nexus_on_element` へ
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
  semantics tree を公開。`Nexus.configure({accessibility:{highContrast}})` /
  `NEXUS_HIGH_CONTRAST=1` / `/api/state.accessibility.highContrast` と高コントラスト用
  CSS 変数 (`--nexus-high-contrast` 等) を追加。Shift+Tab の focus 巡回を回帰テスト化。
- 性能 (R-1/R-6): overlay の前回 pixmap との差分 bbox で未変化時の texture 再 import を
  省略し DRM damage を差分矩形へ限定。不透明要素の opaque region が完全に覆う要素を
  スキップする occlusion 短絡と `/api/stats/frame.occluded_elements` を追加。
- config / scene の deterministic byte mutation fuzz を unit test に追加し、
  `tests/e2e.sh` に IME popup / client DnD / `/api/accessibility` / high-contrast の
  回帰 E2E を追加。
- DRM CI スパイク用 `.github/workflows/drm-spike.yml` を追加。

## [0.1.0] - 2026-12-17

最初の機能リリース。プログラマブル・タイルキャンバス・コンポジタとして、
コア (Wayland サーバ能力 + 設定 JS + ブリッジ API) を単体で成立させた。

### Added

- **レイアウト / タイル**: グリッド・マスタースタック等の JS レイアウトポリシー
  (`__nexus_on_layout` / `Nexus.layout.*`)、出力内任意矩形の HTML/CSS タイル
  (`Nexus.setTile` / `setTileFor`)、装飾描画、フローティング・ワークスペース・
  マルチ出力 (per-output overlay/layer/tile/layout/theme)。
- **内蔵 UI**: Blitz による HTML/CSS scene 描画 (`setOverlay` / `setLayer` /
  `setTile`)、scene-local DOM、`data-nexus` イベント、IME (text-input-v3 /
  input-method-v2)、focus/scroll/hover。
- **標準プロトコル**: core / wlr-layer-shell / foreign-toplevel / idle-inhibit /
  screencopy / pointer-gestures / pointer-constraints / keyboard-shortcuts-inhibit /
  data-control / session-lock / XWayland / XDG popup 等。
- **ブリッジ API**: HTTP (`/api/*`)・SSE (`/events`)・`/ui/<path>` 静的配信。
  `GET /api/version` は `{api: "1", apiVersion: "1.0.0", compositor, deprecated: []}`
  を返し、互換ポリシーを [docs/bridge-api.md](docs/bridge-api.md) に固定。
- **CLI**: `--template` / `--config` / `--backend` / `--new-template` /
  `--check-template` / `--version` / `--help`。
- **Nix**: flake package / devShell、NixOS module (`programs.nexus`、
  `templateDir` オプション)、DRM バックエンド (`--features drm`)。
- **検証**: unit テスト 509 (default) / 528 (`--features drm`)、コア E2E 395 項目、
  外部テンプレート E2E 73 項目 (`nexus-ui`)。
- **ドキュメント**: [docs/getting-started.md](docs/getting-started.md)、
  [docs/bridge-api.md](docs/bridge-api.md)、[docs/templates.md](docs/templates.md)、
  [docs/js-api.md](docs/js-api.md)、[docs/html-css.md](docs/html-css.md)、
  [docs/roadmap.md](docs/roadmap.md)。

### Changed

- **コアと UX の分離**: 通知 UI/キュー、外部ブラウザ監督 (browser host / dashboard)、
  UX テンプレート (`standard` / `atlas` / `_shared`) をコアから削除し、外部プロジェクト
  (`Nexus-Ecosystem`) へ移管。コアに残すのは Wayland サーバ内でしか実現できない能力
  (`setLayer` / `setTile` / `setOverlay` / layer-shell / レイアウト / bridge API) のみ。
- **外部ブラウザ監督**: 汎用 window rule (`POST /api/rules`) と外部 host プロセスへ置換。
- **テンプレート**: コアは雛形 `templates/_template` と探索・検証・配信機構のみを持ち、
  `standard` / `atlas` は `NEXUS_TEMPLATE_DIR` 等から実行時に探索する。
  既定名は `standard` のまま (未配置なら Rust フォールバックで起動)。
- **通知**: コアの通知 API (`/api/notify*` / `Nexus.notify` 等) を削除。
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
