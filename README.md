# Misty Compositor

**プログラマブル・タイルキャンバス・コンポジタ**

タイルの**配置**とタイルの**中身**の両方を、ユーザーがプログラムできる
Wayland compositor。Niri や Hyprland がレイアウトアルゴリズムを固定して
パラメータで調整するのに対し、Misty はレイアウトポリシー自体を JS で書き、
タイルの内容を HTML/CSS（内蔵 Blitz）で描けることを核とする。

> この文書は 2026-12-16 に決定した**方針（アーキテクチャ境界）**を記録したもの。
> 実装の詳細は末尾のドキュメント一覧を参照。
> 2026-12-19 にプロジェクト名を **Misty** に統一し、CLI・環境変数 (`MISTY_*`)・
> 設定 JS (`Misty.*`)・NixOS module (`programs.misty`)・bridge socket/token などの
> 識別子もすべて `misty` 系へ変更した (破壊的変更。詳細は [CHANGELOG.md](CHANGELOG.md))。

---

## 1. 設計原則

### 1.1 借用優先（borrow-first）

他のプロジェクトが提供しているものは、自前実装より借用を優先する。
バー・通知・ブラウザ・クリップボード・IME は、標準プロトコルや既存
プロジェクト（Waybar / mako / Firefox / fcitx5 等）で置き換え可能であるべき。

ここでいう「借用」は、**ユーザーが個人のデマンドに合わせて他の Repository や
クライアントを選んで導入し、Misty 上で動かすこと**を意味する。Misty の
Repository がそれらのソース・バイナリ・submodule を直接取り込んだり同梱したり
する方針ではない。コアは標準プロトコル・bridge API・layer / overlay / scene 等の
受け口と利用手順だけを提供する。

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

### 2.1 コアに含むもの（Misty Compositor の本体）

| 層 | 内容 | 実装 |
|---|---|---|
| **M1 レイアウト機構** | configure 送信、制約、ゾーン、出力マッピング、focus 順序 | Rust（`layout.rs`, `wm.rs`） |
| **M2 レイアウトポリシー（programmable）** | `__misty_on_layout` / `Misty.layout.*`。グリッド・マスタースタック・スクロール型等をユーザーがコードで定義 | 設定 JS + Rust の契約検証 |
| **M3 タイル内容の描画** | tile / decoration / overlay を HTML/CSS で描画（内蔵 Blitz、CPU raster） | Rust（`ui/`, `tile.rs` 他） |
| **M4 標準プロトコル** | core / layer-shell / foreign-toplevel / idle / IME / data-control / screencopy | Rust（`protocols.rs`） |
| **M5 bridge（公開契約）** | `/api/*`, `/events`(SSE), `/ui/*` | Rust（`bridge.rs`） |
| 安全網 | 設定が無い/壊れた時の Rust フォールバック（グリッド＋最小 UI） | Rust |

### 2.2 コアに含めないもの（外部プロジェクトへ）

| 機能 | 移行先 | 代替 |
|---|---|---|
| バー（bar/panel）の UI | テンプレート配布物 / Waybar | `wlr-layer-shell`（実装済み） |
| 通知の UI・キュー | `misty-notifyd` または mako/dunst | D-Bus `org.freedesktop.Notifications` |
| 外部ブラウザの監督 | `misty-web-host` | bridge API のクライアント + 汎用 window rule |
| Web dashboard / 体験コンテンツ | 別リポジトリ | 任意の静的配信 + bridge |
| セッション起動（バーと同時起動等） | session launcher / systemd user unit | — |

> **重要**: 外に出すのは「Misty が同梱する UX」であって「能力」ではない。
> `setLayer` / `setTile` / `setOverlay` / layer-shell はコアの能力として残す。
> 能力まで削ると Niri と同じ「何も見せない土台」になり、差別化が消える。

> **通知の現状 (2026-12-17)**: コアの通知モジュール (`notification.rs`) と通知 API
> (`/api/notify*` / `/api/notifications` / `/api/notification-zone`、`Misty.notify` 等) は
> 削除済みで `/api/notify` 経路は存在しない。通知 UI・キュー・D-Bus デーモンはコアへ
> 戻さず、mako / dunst 等の標準 layer-shell client をそのまま動かせる。
> 手順は [docs/external-notifier.md](docs/external-notifier.md) を参照
> (mako 等のバイナリ・設定は Repository に同梱しない)。

> **テンプレート**: 既定名は `standard` だが、UX テンプレート (`standard` / `atlas` /
> `_shared`) はコアへ同梱しない (2026-12-17 に `../Misty-Ecosystem/misty-ui/templates`
> へ移管)。バイナリへの `include_str!` 同梱も行わない。探索は実行時で、
> `$MISTY_TEMPLATE_DIR` > `./templates` > `~/.config/misty/templates` >
> `/usr/share/misty/templates` の順。コアが持つのは雛形 `templates/_template` と
> 探索・検証機構のみ。設定が無い場合は Rust のグリッド配置と内蔵キーバインドで
> 起動し、既定 overlay は設定エラーバナーのみを表示する。
> `Misty.ui` はテンプレート配布物側のアセットで、コアには同梱しない。

---

## 3. アーキテクチャ

```
┌──────────────────────────────────────────────────────────────┐
│ misty-compositor（コア）                                      │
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
│  misty-web-host … browser 起動・監督・出力固定                │
│  misty-notifyd … D-Bus 通知 → bridge イベント                 │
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
| **Misty（本プロジェクト）** | **JS でアルゴリズム自体を記述** | **HTML/CSS（Blitz）** | コアは能力のみ、UI は外部 |
| Waybar / mako | — | — | 外部クライアント |

### 4.2 外部プロジェクトは Misty 以外でも動くか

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
| タイル / 装飾 / marks | —（compositor 固有） | ❌（Misty の差別化） |

---

## 5. 目標とするプロジェクト構成

```
crates/
  misty-compositor/   # コア（M1〜M5 + フォールバック）
  misty-notifyd/      # D-Bus 通知 → bridge（任意）
  misty-web-host/     # browser 起動・監督（E-9 の後継）
Misty-Ecosystem/
  misty-ui/           # standard / atlas / _shared テンプレート（UI 設定・例）
```

まず Cargo workspace で論理分割し、API が安定してからリポジトリ分割する。
bridge API はバージョンを固定済み (`api: "1"` / `apiVersion: "1.0.0"`、
互換ポリシーは [docs/bridge-api.md](docs/bridge-api.md))。

現在のリポジトリは単一の Cargo クレートのまま。UX テンプレートは実行時に
`MISTY_TEMPLATE_DIR` / `./templates` 等から読み込み、`Misty.ui` もコア非同梱。
コアが持つのは雛形 `templates/_template` と探索・検証機構のみ。設定が無ければ
Rust フォールバック (グリッド配置 + 内蔵キーバインド、既定 overlay は設定エラー
バナーのみ) で起動する。

---

## 6. 移行計画

1. **分離の地ならし (済 2026-12-16)**: `external_client.rs` を `misty-web-host`
   相当へ移し、コアには汎用の window rule（`output` / `fullscreen` /
   `consumeCloseKeys`）と `POST /api/rules` / `DELETE /api/rules` を残した。
2. **通知の分離 (済 2026-12-16 / 外部 notifier 受け入れ 2026-12-17)**: コアから
   `notification.rs` と通知 API・通知ゾーン・通知 scene slot を削除した。
   `/api/notify` 経路はない。通知表示は mako / dunst 等の外部 notifier
   (D-Bus `org.freedesktop.Notifications`) を標準 layer-shell client として動かす
   ([docs/external-notifier.md](docs/external-notifier.md))。描画・キューは
   クライアント側の責務。
3. **テンプレートの外出し (完了 2026-12-17)**: `standard` / `atlas` / `_shared` を
   `../Misty-Ecosystem/misty-ui/templates` へ移管し、コア repo からは同梱 UX を
   削除した。コアに残るのは雛形 `templates/_template` と探索・検証機構、
   `/api/templates` / `/ui/` 配信のみ。標準/Atlas の E2E は misty-ui 側
   (`misty-ui/tests/e2e.sh`) へ移設した。コアは設定なしでも Rust フォールバック
   (グリッド + 最小 overlay) で起動する。
4. **契約の文書化**: bridge API は固定済み ([docs/bridge-api.md](docs/bridge-api.md))。
   layout contract / tile content contract / template 契約は Stage 1
   ([docs/roadmap.md](docs/roadmap.md#0-misty-の重心と今後のロードマップ-2026-12-19-決定))
   で確定し、Core 1.0 の公開契約とする。
5. **分離プロジェクトへの卒業**: Core 1.0 の卒業条件を満たしたら新機能開発の主戦場を
   `misty-ui` / `misty-web` 等へ移す。Cargo workspace 分割は必要になった時点で行う。

各フェーズで自動回帰テストを移設し、カバレッジを落とさない。

---

## 7. 現在の状態（2026-12-20）

| 項目 | 状態 |
|---|---|
| コア（M1/M4/M5） | 稼働（2画面 DRM・実機確認済み） |
| M2 programmable layout | `__misty_on_layout` + `Misty.layout.*` 実装済。契約の文書化は残 |
| M3 tile / decoration | E-1a/b/c 実装済（実機確認済み） |
| バー | **テンプレート/config 側**（コアは `setLayer` 能力のみ） |
| 通知 | **コアから削除済み**: 通知 API・通知 scene は無い。mako / dunst 等の標準 layer-shell client を動かすコア能力と [利用手順](docs/external-notifier.md) を整備。headless と実機 eDP の両方で表示・クリック dismiss を確認済み |
| テンプレート | **UX テンプレートは外出し済み**: `standard` / `atlas` / `_shared` は `../Misty-Ecosystem/misty-ui/templates`。コアは雛形 `templates/_template` と探索・検証機構のみ。`Misty.ui` はコア非同梱 |
| 外部ブラウザ | **外出し済み**: 汎用 window rule（`output`/`fullscreen`/`consumeCloseKeys`）+ `POST /api/rules`。監督は `../Misty-Ecosystem/misty-web` |
| ブリッジ API | **契約固定済み**: `GET /api/version` は `{api:"1", apiVersion:"1.0.0", compositor, deprecated:[]}`。互換ポリシーは [docs/bridge-api.md](docs/bridge-api.md) |
| リリース / 検証 | `v0.1.0` タグ、CHANGELOG、導入手順、Nightly release build workflow、bisect 補助 (`scripts/bisect.sh`)、回帰 fuzz corpus (`tests/fuzz-corpus/`) と mutation fuzz、CI (fmt / clippy default+drm / build drm / headless smoke / unit default+drm / E2E) が green。実機は unit 521/540・E2E 449 passed・DRM smoke 6/6・headless smoke 5/5 |
| アクセシビリティ | reducedMotion、Tab/Shift+Tab focus 巡回、Enter/Space によるコントロール活性化、AccessKit semantics の focus 要素公開、`GET /api/accessibility` の semantics tree 公開、高コントラスト (`configure.accessibility.highContrast` / `MISTY_HIGH_CONTRAST` / CSS 変数) を実装済み |
| 実機入力検証 | IV-1〜IV-7 すべて検証済み。IV-4 (click grab + DnD)、IV-5 (XDG popup 親子)、IV-6 (layer-shell multi-output/transform)、IV-7 (IME popup) は自動 E2E 済み。IV-1/2 は `uinput-absolute-check.sh` **PASS=2/0**、IV-3 は `uinput-constraint-check.sh` **PASS=4/0** (2026-12-20 実機 DRM + `/dev/uinput`) |
| 性能 | CPU renderer は release 1080p 約 1.8ms/frame。overlay のピクセル差分 dirty 矩形更新 (R-1) と完全被覆要素の occlusion 短絡 (R-6) を実装済み。R-2 (GPU renderer) は CPU の frame 時間が十分小さいため保留 |

### テストとコミットの運用

- **テストは実機で行う**: 変更を `git bundle` にまとめて実機 (`luke@192.168.3.3:~/Compositor`) へ送り、
  `deployed` ブランチへ同期して release DRM build を作成する。実機で
  `scripts/drm-smoke.sh` / `scripts/headless-smoke.sh` / `tests/e2e.sh` と該当する
  `scripts/device-verify/` を実行して確認する。CI は merge gate として併用する。
- **commit / code は English**: commit message と新規コード・コメントは English で書く
  (既存の日本語ドキュメントはそのまま)。

---

## 8. Misty の重心と今後のロードマップ

詳細な canonical roadmap は [docs/roadmap.md](docs/roadmap.md)。Misty は Niri / Hyprland
級の汎用機能を目指さず、**「日常のデスクトップの見せ方・配置・情報の置き方を変える
daily driver」** に集中する。コアは Wayland サーバの内側でしか実現できない能力と Misty
の差別化に絞り、それ以外は標準プロトコルクライアントや外部プロジェクトから借りる。

**進捗 (2026-12-20)**: Stage 1 の公開契約 ([レイアウト](docs/layout-contract.md) /
[シーン・タイル](docs/tile-contract.md) / [bridge](docs/bridge-api.md) / template /
[security](docs/security.md)) と契約回帰テストは完了。Stage 2 は screencopy (`grim -o`)
再検証、theme / config reload 時の focus・入力値・IME target 連続性、配布/安全文書、
[Third-Party Notices](THIRD_PARTY_NOTICES.md)、実機 uinput による IV-1/IV-2/IV-3 検証
(`uinput-absolute-check` 2/0、`uinput-constraint-check` 4/0)、NixOS module の実ログイン
起動・自動再起動、physical HDMI hotplug、2画面 30 分 soak (**PASS**) まで実施済み。
分離プロジェクトはローカルで `Misty-Ecosystem` へ改名し、Atlas セッションでの
`foot` タイル・`wofi` launcher・fcitx5 IME、`misty-web` host + Firefox dashboard
(**PASS=10/0**)、`mako` (**PASS=3/0**) の flagship シナリオまで実機確認済み。
残る外部条件は `Misty-Ecosystem` の Git リポジトリ化/公開と `v0.2.0` / `v1.0.0` の
リリースタグ付け。

### 8.1 コアが提供するもの / 借りるもの

| コアが提供する | コアに持たせない (外部から借りる) |
|---|---|
| JS レイアウト契約 (`__misty_on_layout` / `Misty.layout.*` / live reload / fallback) | 通知 UI・キュー (mako / dunst 等) |
| 統合 Blitz scene (overlay / layer / tile / decoration、DOM・入力・IME・a11y・テーマ・アセット) | バー / ランチャー / dashboard (misty-ui テンプレートまたは Waybar 等) |
| daily driver に必要なプロトコル・入力・IME・DRM・XWayland・session-lock・bridge の正しさ | ブラウザ監督・Web dashboard (`misty-web`) |
| bridge API (`/api/*`, `/events`, `/ui/*`)、window rule、テンプレート探索・検証、Rust フォールバック | IME エンジン (fcitx5 等)、壁紙 (swaybg)、クリップボードマネージャ、portal |
| 公開契約の互換テスト、観測 API、既定で安全な認証、NixOS module、実機検証手順 | 汎用 compositor 機能の網羅 (plugin ABI、blur/3D、multi-seat、explicit-sync 等は必要が実証されるまで保留) |

判断ルール: 標準プロトコルや既存クライアントで実現できるものはコアに実装しない。
コアに追加するのは「Wayland サーバ内の状態なしには実現できず、複数の外部プロジェクト
で必要になる汎用 primitive」のみとし、UX 専用 API はコアへ戻さない。

### 8.2 これからのステージ

1. **Stage 1 — Misty Core v0.2「名前と公開契約の確定」**: 改名の完了と移行メモ、
   layout contract / tile content contract / bridge 安定性 / template `requires` の文書化、
   「コアが提供するもの・借りるもの・提供しないもの」の固定、契約回帰テスト。
   第三者がドキュメントだけで設定・レイアウト・タイル・外部クライアントを書ける状態にする。
2. **Stage 2 — Misty Core 1.0「日常の見せ方を変える最小十分」**: 参照 2 画面実機での
   daily operator の blocker 解消 (uinput absolute/pointer constraints、physical hotplug、
   DM/NixOS セッション起動、theme/config reload の focus 連続性、実機検証の残り)、
   性能維持 (1080p 60fps、4K は計測して閾値超過時だけ R-2 再評価)、配布・セキュリティ・
   移行手順の確定、`v1.0.0` リリース。
3. **Stage 3 — Misty-Ecosystem へ卒業**: Core 1.0 の卒業条件を満たしたら新機能開発の
   主戦場を分離プロジェクトへ移す。優先は `misty-ui` (daily flagship テンプレート) →
   `misty-web` (browser host / dashboard) → 必要が実証された場合のみ `misty-notifyd`
   等。コアは bugfix・security・標準プロトコル追従・実機検証維持の保守モードに入る。

Core 1.0 の卒業条件は、①参照実機で P0 daily blocker がなく、DRM/headless smoke・
E2E・unit・CI が緑、②公開契約が文書化・バージョン管理され互換テストがある、
③ daily flagship シナリオが外部プロジェクトと標準クライアントだけで動作し、コア修正を
要求しない、④性能・再現可能なリリース・導入・移行手順が満たされている、の 4 点。
Sprint 1〜3 の完了内容と詳細な根拠は [docs/roadmap.md](docs/roadmap.md) を参照。

---

## 9. クイックスタート

最短手順は「Nix でビルド → 親 Wayland 上で起動」です。詳細な導入手順
(実機 DRM / NixOS module / テンプレートの追加) は [docs/getting-started.md](docs/getting-started.md)。

```bash
# 開発環境（Rust / Wayland / Mesa / foot 等）。リポジトリ直下で:
nix develop

# 起動（親 Wayland 上に実画面大で開く。ソケット: wayland-misty-0）
cargo run
# → テンプレート未配置なら Rust フォールバック (グリッド + 内蔵キーバインド) で起動する

# UX テンプレート (standard / atlas) を使う場合:
#   ../Misty-Ecosystem/misty-ui/templates を MISTY_TEMPLATE_DIR で指定する
MISTY_TEMPLATE_DIR=../Misty-Ecosystem/misty-ui/templates \
  cargo run -- --template standard

# 任意の設定 JS を直接指定
MISTY_CONFIG=examples/grid.js cargo run

# 別ターミナルでクライアント
WAYLAND_DISPLAY=wayland-misty-0 foot
```

バージョンは `misty-compositor --version` (または `cargo run -- --version`) で確認できます。
変更履歴は [CHANGELOG.md](CHANGELOG.md) を参照。

環境変数・ビルド・全機能の詳細は
[分割前の詳細リファレンス](docs/archive/README-pre-split.md) を参照。

---

## 10. ドキュメント

- [はじめに (Getting Started)](docs/getting-started.md)
- [変更履歴 (CHANGELOG)](CHANGELOG.md)
- [ロードマップ（統合版）](docs/roadmap.md)
- [JS API リファレンス](docs/js-api.md)
- [レイアウト契約](docs/layout-contract.md)
- [シーン / タイル内容契約](docs/tile-contract.md)
- [ブリッジ API 契約 (バージョン・互換ポリシー)](docs/bridge-api.md)
- [HTML/CSS の使い方（Blitz と外部ブラウザ）](docs/html-css.md)
- [テンプレート](docs/templates.md)
- [外部 notifier (mako / dunst 等) の利用](docs/external-notifier.md)
- [実機テスト手順 (git bundle)](docs/device-testing.md)
- [セキュリティと権限モデル](docs/security.md)
- [Third-Party Notices](THIRD_PARTY_NOTICES.md)
- [リリースチャネルと回帰 bisect 手順](docs/bisect.md)
- [Atlas タイルウィンドウ設計](docs/atlas-tile-window.md)
- [実機入力検証手順](docs/input-verification.md)
- [分割前の詳細リファレンス（アーカイブ）](docs/archive/README-pre-split.md)
