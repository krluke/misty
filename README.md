# Nexus Compositor

**プログラマブル・タイルキャンバス・コンポジタ**

タイルの**配置**とタイルの**中身**の両方を、ユーザーがプログラムできる
Wayland compositor。Niri や Hyprland がレイアウトアルゴリズムを固定して
パラメータで調整するのに対し、Nexus はレイアウトポリシー自体を JS で書き、
タイルの内容を HTML/CSS（内蔵 Blitz）で描けることを核とする。

> この文書は 2026-12-16 に決定した**方針（アーキテクチャ境界）**を記録したもの。
> 実装の詳細は末尾のドキュメント一覧を参照。

---

## 1. 設計原則

### 1.1 借用優先（borrow-first）

他のプロジェクトが提供しているものは、自前実装より借用を優先する。
バー・通知・ブラウザ・クリップボード・IME は、標準プロトコルや既存
プロジェクト（Waybar / mako / Firefox / fcitx5 等）で置き換え可能であるべき。

### 1.2 境界の基準

> **コアに残す = Wayland サーバの内側でしか実現できないもの**
> **外に出す = クライアント / デーモンとして実現できるもの**

Wayland では、あるクライアントが別クライアントの窓を移動・リサイズする
プロトコルが存在しない。したがって**レイアウト機構は必然的にコア**に入る。
一方、バー・通知・ブラウザは「クライアントとして実現できる」ため外に出せる。

### 1.3 設定は JS/HTTP（再ビルド不要）

UI・配置・挙動の変更に Rust の再ビルドを要求しない。設定 JS と
bridge HTTP API が公開契約であり、失敗時は Rust の内蔵フォールバックで
安全に動く（failure isolation）。

---

## 2. スコープ

### 2.1 コアに含むもの（Nexus Compositor の本体）

| 層 | 内容 | 実装 |
|---|---|---|
| **M1 レイアウト機構** | configure 送信、制約、ゾーン、出力マッピング、focus 順序 | Rust（`layout.rs`, `wm.rs`） |
| **M2 レイアウトポリシー（programmable）** | `__nexus_on_layout` / `Nexus.layout.*`。グリッド・マスタースタック・スクロール型等をユーザーがコードで定義 | 設定 JS + Rust の契約検証 |
| **M3 タイル内容の描画** | tile / decoration / overlay を HTML/CSS で描画（内蔵 Blitz、CPU raster） | Rust（`ui/`, `tile.rs` 他） |
| **M4 標準プロトコル** | core / layer-shell / foreign-toplevel / idle / IME / data-control / screencopy | Rust（`protocols.rs`） |
| **M5 bridge（公開契約）** | `/api/*`, `/events`(SSE), `/ui/*` | Rust（`bridge.rs`） |
| 安全網 | 設定が無い/壊れた時の Rust フォールバック（グリッド＋最小 UI） | Rust |

### 2.2 コアに含めないもの（外部プロジェクトへ）

| 機能 | 移行先 | 代替 |
|---|---|---|
| バー（bar/panel）の UI | テンプレート配布物 / Waybar | `wlr-layer-shell`（実装済み） |
| 通知の UI・キュー | `nexus-notifyd` または mako/dunst | D-Bus `org.freedesktop.Notifications` |
| 外部ブラウザの監督 | `nexus-web-host` | bridge API のクライアント + 汎用 window rule |
| Web dashboard / 体験コンテンツ | 別リポジトリ | 任意の静的配信 + bridge |
| セッション起動（バーと同時起動等） | session launcher / systemd user unit | — |

> **重要**: 外に出すのは「Nexus が同梱する UX」であって「能力」ではない。
> `setLayer` / `setTile` / `setOverlay` / layer-shell はコアの能力として残す。
> 能力まで削ると Niri と同じ「何も見せない土台」になり、差別化が消える。

> **通知の現状 (2026-12-17)**: コアの通知モジュール (`notification.rs`) と通知 API
> (`/api/notify*` / `/api/notifications` / `/api/notification-zone`、`Nexus.notify` 等) は
> 削除済みで `/api/notify` 経路は存在しない。通知 UI・キュー・D-Bus デーモンはコアへ
> 戻さず、mako / dunst 等の標準 layer-shell client をそのまま動かせる。
> 手順は [docs/external-notifier.md](docs/external-notifier.md) を参照
> (mako 等のバイナリ・設定は Repository に同梱しない)。

> **テンプレート**: 既定名は `standard` だが、UX テンプレート (`standard` / `atlas` /
> `_shared`) はコアへ同梱しない (2026-12-17 に `../Nexus-Ecosystem/nexus-ui/templates`
> へ移管)。バイナリへの `include_str!` 同梱も行わない。探索は実行時で、
> `$NEXUS_TEMPLATE_DIR` > `./templates` > `~/.config/nexus/templates` >
> `/usr/share/nexus/templates` の順。コアが持つのは雛形 `templates/_template` と
> 探索・検証機構のみ。設定が無い場合は Rust のグリッド配置と内蔵キーバインドで
> 起動し、既定 overlay は設定エラーバナーのみを表示する。
> `Nexus.ui` はテンプレート配布物側のアセットで、コアには同梱しない。

---

## 3. アーキテクチャ

```
┌──────────────────────────────────────────────────────────────┐
│ nexus-compositor（コア）                                      │
│                                                              │
│  M1 レイアウト機構 ── M2 programmable layout（JS契約）       │
│  M3 scene 描画（tile / decoration / overlay、Blitz）         │
│  M4 標準プロトコル（借用の受け口）                            │
│  M5 bridge（/api, /events, /ui）  ← 公開契約                 │
│  Rust フォールバック                                          │
└───────────────┬──────────────────────────────────────────────┘
                │ HTTP + SSE（bridge 契約）
┌───────────────▼──────────────────────────────────────────────┐
│ 外部プロジェクト（クライアント / デーモン）                   │
│  nexus-web-host … browser 起動・監督・出力固定                │
│  nexus-notifyd … D-Bus 通知 → bridge イベント                 │
│  templates     … bar / OSD / dashboard 等の UI 設定           │
│  Waybar / mako / Firefox … 標準ツールをそのまま利用可         │
└──────────────────────────────────────────────────────────────┘
```

### 3.1 表示スタック（奥 → 手前）

`background → tile → decoration → window → layer → overlay → cursor`

- **tile** と **decoration** はコアの能力（M3）。バーは layer の一利用者に過ぎない。
- **window** は通常の Wayland/X11 クライアント（foot, Firefox, X11 アプリ等）。

---

## 4. 他プロジェクトとの関係

### 4.1 立ち位置

| プロジェクト | レイアウト | タイル内容 | UI の描画 |
|---|---|---|---|
| Niri / Hyprland / Sway | 固定アルゴリズム＋パラメータ | 不可 | 外部バー |
| **Nexus（本プロジェクト）** | **JS でアルゴリズム自体を記述** | **HTML/CSS（Blitz）** | コアは能力のみ、UI は外部 |
| Waybar / mako | — | — | 外部クライアント |

### 4.2 外部プロジェクトは Nexus 以外でも動くか

標準プロトコルに乗る部分は、Niri 等でも動く（実装状況は `wayland-info` で確認）。

| 機能 | 標準プロトコル | Niri 等での可否 |
|---|---|---|
| バー / パネル | `wlr-layer-shell-v1` | ✅（GNOME 系は不可） |
| ウィンドウ一覧・イベント | `ext-foreign-toplevel-list-v1` / `zwlr-foreign-toplevel-management-v1` | ✅ |
| ウィンドウ activate | `xdg-activation-v1` | ✅ |
| 通知 | D-Bus `org.freedesktop.Notifications` | ✅（compositor 非依存） |
| スクリーンショット | `wlr-screencopy` / `ext-image-copy-capture` | ✅ |
| アイドル抑制 | `ext-idle-notify` / `zwp_idle_inhibit` | ✅ |
| ワークスペース表示 | `ext-workspace-v1` / 各 compositor の IPC | △（実装状況次第） |
| タイル / 装飾 / marks | —（compositor 固有） | ❌（Nexus の差別化） |

---

## 5. 目標とするプロジェクト構成

```
crates/
  nexus-compositor/   # コア（M1〜M5 + フォールバック）
  nexus-notifyd/      # D-Bus 通知 → bridge（任意）
  nexus-web-host/     # browser 起動・監督（E-9 の後継）
Nexus-Ecosystem/
  nexus-ui/           # standard / atlas / _shared テンプレート（UI 設定・例）
```

まず Cargo workspace で論理分割し、API が安定してからリポジトリ分割する。
bridge API はバージョンを固定済み (`api: "1"` / `apiVersion: "1.0.0"`、
互換ポリシーは [docs/bridge-api.md](docs/bridge-api.md))。

現在のリポジトリは単一の Cargo クレートのまま。UX テンプレートは実行時に
`NEXUS_TEMPLATE_DIR` / `./templates` 等から読み込み、`Nexus.ui` もコア非同梱。
コアが持つのは雛形 `templates/_template` と探索・検証機構のみ。設定が無ければ
Rust フォールバック (グリッド配置 + 内蔵キーバインド、既定 overlay は設定エラー
バナーのみ) で起動する。

---

## 6. 移行計画

1. **分離の地ならし (済 2026-12-16)**: `external_client.rs` を `nexus-web-host`
   相当へ移し、コアには汎用の window rule（`output` / `fullscreen` /
   `consumeCloseKeys`）と `POST /api/rules` / `DELETE /api/rules` を残した。
2. **通知の分離 (済 2026-12-16 / 外部 notifier 受け入れ 2026-12-17)**: コアから
   `notification.rs` と通知 API・通知ゾーン・通知 scene slot を削除した。
   `/api/notify` 経路はない。通知表示は mako / dunst 等の外部 notifier
   (D-Bus `org.freedesktop.Notifications`) を標準 layer-shell client として動かす
   ([docs/external-notifier.md](docs/external-notifier.md))。描画・キューは
   クライアント側の責務。
3. **テンプレートの外出し (完了 2026-12-17)**: `standard` / `atlas` / `_shared` を
   `../Nexus-Ecosystem/nexus-ui/templates` へ移管し、コア repo からは同梱 UX を
   削除した。コアに残るのは雛形 `templates/_template` と探索・検証機構、
   `/api/templates` / `/ui/` 配信のみ。標準/Atlas の E2E は nexus-ui 側
   (`nexus-ui/tests/e2e.sh`) へ移設した。コアは設定なしでも Rust フォールバック
   (グリッド + 最小 overlay) で起動する。
4. **契約の文書化**: bridge API は固定済み ([docs/bridge-api.md](docs/bridge-api.md))。
   layout contract / tile content contract の文書化は残。
5. **リポジトリ分割**: 安定後に分割。

各フェーズで自動回帰テストを移設し、カバレッジを落とさない。

---

## 7. 現在の状態（2026-12-18）

| 項目 | 状態 |
|---|---|
| コア（M1/M4/M5） | 稼働（2画面 DRM・実機確認済み） |
| M2 programmable layout | `__nexus_on_layout` + `Nexus.layout.*` 実装済。契約の文書化は残 |
| M3 tile / decoration | E-1a/b/c 実装済（実機確認済み） |
| バー | **テンプレート/config 側**（コアは `setLayer` 能力のみ） |
| 通知 | **コアから削除済み**: 通知 API・通知 scene は無い。mako / dunst 等の標準 layer-shell client を動かすコア能力と [利用手順](docs/external-notifier.md) を整備。headless と実機 eDP の両方で表示・クリック dismiss を確認済み |
| テンプレート | **UX テンプレートは外出し済み**: `standard` / `atlas` / `_shared` は `../Nexus-Ecosystem/nexus-ui/templates`。コアは雛形 `templates/_template` と探索・検証機構のみ。`Nexus.ui` はコア非同梱 |
| 外部ブラウザ | **外出し済み**: 汎用 window rule（`output`/`fullscreen`/`consumeCloseKeys`）+ `POST /api/rules`。監督は `../Nexus-Ecosystem/nexus-web` |
| ブリッジ API | **契約固定済み**: `GET /api/version` は `{api:"1", apiVersion:"1.0.0", compositor, deprecated:[]}`。互換ポリシーは [docs/bridge-api.md](docs/bridge-api.md) |
| リリース / 検証 | `v0.1.0` タグ、CHANGELOG、導入手順、Nightly release build workflow、bisect 補助 (`scripts/bisect.sh`)、回帰 fuzz corpus (`tests/fuzz-corpus/`) と mutation fuzz、CI (fmt / clippy default+drm / build drm / headless smoke / unit default+drm / E2E) が green。実機は unit 517/536・E2E 446 passed・DRM smoke 6/6・headless smoke 5/5 |
| アクセシビリティ | reducedMotion、Tab/Shift+Tab focus 巡回、Enter/Space によるコントロール活性化、AccessKit semantics の focus 要素公開、`GET /api/accessibility` の semantics tree 公開、高コントラスト (`configure.accessibility.highContrast` / `NEXUS_HIGH_CONTRAST` / CSS 変数) を実装済み |
| 実機入力検証 | IV-4 (click grab + DnD)、IV-5 (XDG popup 親子)、IV-6 (layer-shell multi-output/transform)、IV-7 (IME popup) は自動 E2E 済み。IV-1/2 は uinput 検証スクリプト追加済みだが実機 `/dev/uinput` の権限制約で SKIP、IV-3 は absolute device 権限待ち |
| 性能 | CPU renderer は release 1080p 約 1.8ms/frame。overlay のピクセル差分 dirty 矩形更新 (R-1) と完全被覆要素の occlusion 短絡 (R-6) を実装済み。R-2 (GPU renderer) は CPU の frame 時間が十分小さいため保留 |

### テストとコミットの運用

- **テストは実機で行う**: 変更を `git bundle` にまとめて実機 (`luke@192.168.3.3:~/Compositor`) へ送り、
  `deployed` ブランチへ同期して release DRM build を作成する。実機で
  `scripts/drm-smoke.sh` / `scripts/headless-smoke.sh` / `tests/e2e.sh` と該当する
  `scripts/device-verify/` を実行して確認する。CI は merge gate として併用する。
- **commit / code は English**: commit message と新規コード・コメントは English で書く
  (既存の日本語ドキュメントはそのまま)。

---

## 8. ロードマップ（Sprint 1〜3）

詳細な canonical roadmap と実施結果は [docs/roadmap.md](docs/roadmap.md)。優先順位は
「外部 UX をコアに戻さない」「標準プロトコル / 既存プロジェクトを優先」を維持する。
Sprint 1〜3 は 2026-12-18 に実装・実機検証まで完了した（残る環境制約は IV-1/2/3 の
`/dev/uinput` 権限と Q-3 cargo-fuzz の nightly 依存）。

### Sprint 1 — v0.1 残課題を閉じる

1. **実機 mako eDP 確認 (A-2 / X-1)**: 実機 DRM 上で mako + `notify-send` を動かし、
   通知表示とクリック dismiss を確認して手順・結果を記録する。
2. **A-4 残入力検証**:
   - IV-4: click grab と `wl_data_device` DnD の protocol E2E（別 surface 開始の grab 維持 / 対象 surface の解除）。
   - IV-7: IME 候補窓 (input popup) のキャレット位置追従・確定後消滅を headless E2E と実機 fcitx5 で確認。
   - IV-1/2/3: 実機 `/dev/uinput` で virtual absolute device を作り、絶対入力・複数デバイス・
     pointer constraints 併用を自動検証する（作れない場合は理由と代替手順を明記）。
3. **実機テストフロー標準化**: bundle 同期から実機検証までの手順を docs/スクリプトに固定。

### Sprint 2 — アクセシビリティと品質基盤

1. **E-8 の完成**:
   - AccessKit semantics tree 全体を read-only bridge API（`/api/accessibility`）で公開し、
     AT-SPI bridge 等の外部プロセスから利用可能にする。
   - 高コントラスト設定（設定 + `NEXUS_HIGH_CONTRAST` + CSS 変数）と Shift+Tab を含む focus order の回帰テスト。
2. **Q-3 の仕上げ**: cargo-fuzz harness（config / synthetic input / scene HTML・CSS）と CI job、corpus 拡充。
3. **Q-2 スパイク**: GitHub hosted runner で vkms / NixOS VM の DRM CI が成立するか検証し、
   不可なら self-hosted / nightly 実機テストの代替案を文書化。

### Sprint 3 — 性能計測と最適化

1. **R-1 overlay dirty 領域再描画**: `/api/stats/frame` の `damage_area` / `overlay_renders` を指標に、
   静的 UI の idle 再描画 0 回/秒と dirty 矩形のみの更新を実現（pixel golden gate 維持）。
2. **R-6 occlusion 短絡**: 完全に隠れた window / scene の描画を省略し、実機でフレーム時間・CPU 負荷を計測。
3. **R-2 判断**: R-1 / R-6 の実機計測結果から GPU renderer migration の着手可否を判断する。

---

## 9. クイックスタート

最短手順は「Nix でビルド → 親 Wayland 上で起動」です。詳細な導入手順
(実機 DRM / NixOS module / テンプレートの追加) は [docs/getting-started.md](docs/getting-started.md)。

```bash
# 開発環境（Rust / Wayland / Mesa / foot 等）。リポジトリ直下で:
nix develop

# 起動（親 Wayland 上に実画面大で開く。ソケット: wayland-nexus-0）
cargo run
# → テンプレート未配置なら Rust フォールバック (グリッド + 内蔵キーバインド) で起動する

# UX テンプレート (standard / atlas) を使う場合:
#   ../Nexus-Ecosystem/nexus-ui/templates を NEXUS_TEMPLATE_DIR で指定する
NEXUS_TEMPLATE_DIR=../Nexus-Ecosystem/nexus-ui/templates \
  cargo run -- --template standard

# 任意の設定 JS を直接指定
NEXUS_CONFIG=examples/grid.js cargo run

# 別ターミナルでクライアント
WAYLAND_DISPLAY=wayland-nexus-0 foot
```

バージョンは `nexus-compositor --version` (または `cargo run -- --version`) で確認できます。
変更履歴は [CHANGELOG.md](CHANGELOG.md) を参照。

環境変数・ビルド・全機能の詳細は
[分割前の詳細リファレンス](docs/archive/README-pre-split.md) を参照。

---

## 10. ドキュメント

- [はじめに (Getting Started)](docs/getting-started.md)
- [変更履歴 (CHANGELOG)](CHANGELOG.md)
- [ロードマップ（統合版）](docs/roadmap.md)
- [JS API リファレンス](docs/js-api.md)
- [ブリッジ API 契約 (バージョン・互換ポリシー)](docs/bridge-api.md)
- [HTML/CSS の使い方（Blitz と外部ブラウザ）](docs/html-css.md)
- [テンプレート](docs/templates.md)
- [外部 notifier (mako / dunst 等) の利用](docs/external-notifier.md)
- [実機テスト手順 (git bundle)](docs/device-testing.md)
- [リリースチャネルと回帰 bisect 手順](docs/bisect.md)
- [Atlas タイルウィンドウ設計](docs/atlas-tile-window.md)
- [実機入力検証手順](docs/input-verification.md)
- [分割前の詳細リファレンス（アーカイブ）](docs/archive/README-pre-split.md)
