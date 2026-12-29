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

### 2.2 コアに含めないもの（ユーザーが他の Repository から借用）

| 機能 | ユーザーが借用する例 | コアが提供する受け口 |
|---|---|---|
| バー（bar/panel）の UI | Waybar 等 | `wlr-layer-shell` + 排他ゾーン / `exclusive_zone`（実装済み、Waybar 互換修正は roadmap P0） |
| 通知の UI・キュー | mako / dunst 等 | D-Bus `org.freedesktop.Notifications` + `wlr-layer-shell` |
| ランチャー | wofi / fuzzel 等 | `wlr-layer-shell` + `keyboard_interactivity` |
| 端末 / 日常 CLI | foot / kitty 等 | `xdg-shell`（端末内で make 等の CLI をそのまま実行可能） |
| ブラウザ / Web dashboard | Firefox / Chromium 等 | `xdg-shell` + 汎用 window rule（`POST/DELETE /api/rules`）+ bridge API |
| IME エンジン | fcitx5 + mozc 等 | `text-input-v3` / `input-method-v2` + allowlist |
| 壁紙 / ロック / アイドル / スクリーンショット / クリップボード | swaybg / swaylock / swayidle / grim / slurp / wl-clipboard 等 | 標準プロトコル + 観測 API |
| UX テンプレート / デスクトップ設定 | ユーザーが任意の外部 Repository から用意 | `$MISTY_TEMPLATE_DIR` / `--template` / `--check-template` の探索・検証機構 |

> **重要**: 外に出すのは「Misty が同梱する UX」であって「能力」ではない。
> `setLayer` / `setTile` / `setOverlay` / layer-shell はコアの能力として残す。
> 能力まで削ると Niri と同じ「何も見せない土台」になり、差別化が消える。
> コア Repository は、単一の `Misty-Ecosystem` や外部ソフトウェアのソース・バイナリを
> 同梱・公開・維持しない。ユーザーが個人のデマンドに合わせて各 Repository から借用する。

> **通知の現状 (2026-12-17)**: コアの通知モジュール (`notification.rs`) と通知 API
> (`/api/notify*` / `/api/notifications` / `/api/notification-zone`、`Misty.notify` 等) は
> 削除済みで `/api/notify` 経路は存在しない。通知 UI・キュー・D-Bus デーモンはコアへ
> 戻さず、mako / dunst 等の標準 layer-shell client をそのまま動かせる。
> 手順は [docs/external-notifier.md](docs/external-notifier.md) を参照
> (mako 等のバイナリ・設定は Repository に同梱しない)。

> **テンプレート**: 既定名は `standard` だが、UX テンプレートはコアへ同梱しない。
> テンプレートはユーザーが任意の外部 Repository から `$MISTY_TEMPLATE_DIR` 等で
> 読み込む設定 JS/HTML のディレクトリであり、特定の ecosystem repo を前提にしない。
> バイナリへの `include_str!` 同梱も行わない。探索は実行時で、
> `$MISTY_TEMPLATE_DIR` > `./templates` > `~/.config/misty/templates` >
> `/usr/share/misty/templates` の順。コアが持つのは雛形 `templates/_template` と
> 探索・検証機構のみ。設定が無い場合は Rust のグリッド配置と内蔵キーバインドで
> 起動し、既定 overlay は設定エラーバナーのみを表示する。
> `Misty.ui` はテンプレート側のアセットで、コアには同梱しない。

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
│ ユーザーが借用する外部クライアント / デーモン                 │
│  Waybar / mako / wofi / fuzzel / foot / kitty / Firefox …     │
│  fcitx5 / swaybg / swaylock / swayidle / grim / slurp …       │
│  任意の外部テンプレート (MISTY_TEMPLATE_DIR)                   │
│  ユーザー作の bridge クライアント / browser 監督スクリプト     │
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

この Repository は **Misty Compositor のコア 1 プロジェクト**として完結させる。
コアが他のソフトウェアを同梱したり、単一の `Misty-Ecosystem` / companion repository を
公開したりはしない。ユーザーが個人のデマンドに応じて Waybar / mako / foot / wofi /
fcitx5 / Firefox 等を別 Repository から借用し、`MISTY_TEMPLATE_DIR`・window rule・
bridge API で組み合わせる。

```
この Repository:
  Cargo crate misty-compositor  # コア (M1〜M5 + Rust フォールバック)
  templates/_template/          # --new-template の雛形のみ
  examples/                     # 機能単位のサンプル (配布 UX ではない)
  nix/                          # flake / package / NixOS module

ユーザー環境 (任意・外部 Repository から借用):
  Waybar / mako / wofi / fuzzel / foot / kitty / Firefox / fcitx5 / ...
  ユーザー作/外部配布の templates ディレクトリ
  必要ならユーザー作の bridge クライアント / 起動スクリプト
```

bridge API はバージョンを固定済み (`api: "1"` / `apiVersion: "1.0.0"`、
互換ポリシーは [docs/bridge-api.md](docs/bridge-api.md))。設定が無ければ
Rust フォールバック (グリッド配置 + 内蔵キーバインド、既定 overlay は設定エラー
バナーのみ) で起動する。

---

## 6. 移行計画

1. **分離の地ならし (済 2026-12-16)**: 旧内蔵 browser client を削除し、汎用の
   window rule (`output` / `fullscreen` / `consumeCloseKeys`) と
   `POST /api/rules` / `DELETE /api/rules` を公開契約にした。browser の監督が
   必要ならユーザー側の bridge クライアントが担当する。
2. **通知の分離 (済 2026-12-16 / 外部 notifier 受け入れ 2026-12-17)**: コアから
   `notification.rs` と通知 API・通知ゾーン・通知 scene slot を削除した。
   `/api/notify` 経路はない。通知表示は mako / dunst 等の外部 notifier
   (D-Bus `org.freedesktop.Notifications`) を標準 layer-shell client として動かす
   ([docs/external-notifier.md](docs/external-notifier.md))。描画・キューは
   クライアント側の責務。
3. **テンプレートの外界化 (完了 2026-12-17)**: UX テンプレート (`standard` / `atlas` /
   `_shared`) をコア repo から削除し、ユーザーが任意の外部 Repository / ローカル
   ディレクトリから `MISTY_TEMPLATE_DIR` 等で読み込む方式にした。コアに残るのは雛形
   `templates/_template` と探索・検証機構、`/api/templates` / `/ui/` 配信のみ。
   コアは設定なしでも Rust フォールバック (グリッド + 最小 overlay) で起動する。
4. **契約の文書化 (完了 2026-12-19/20)**: bridge API は固定済み
   ([docs/bridge-api.md](docs/bridge-api.md))。layout / tile / template / security の
   公開契約は Stage 1 で確定し、Core 1.0 の公開契約とする。
5. **Core 1.0 と外部互換性の維持**: P0 の外部クライアント互換修正 (Waybar の
   exclusive zone 等) と互換性マトリクスを緑にした後、`v1.0.0` を公開し、コアは
   バグ修正・セキュリティ・標準プロトコル追従・外部クライアント互換性の維持へ移る。
   単一の外部 Ecosystem や companion repository の公開は行わない。

各フェーズで自動回帰テストを維持し、カバレッジを落とさない。

---

## 7. 現在の状態（2026-12-20）

| 項目 | 状態 |
|---|---|
| コア（M1/M4/M5） | 稼働（2画面 DRM・実機確認済み） |
| M2 programmable layout | `__misty_on_layout` + `Misty.layout.*` 実装済。契約の文書化は残 |
| M3 tile / decoration | E-1a/b/c 実装済（実機確認済み） |
| バー / パネル | **ユーザーが外部から借用** (Waybar 等)。コアは `wlr-layer-shell` / `exclusive_zone` / `setLayer` を提供。Waybar v0.15.0 の基本描画・クリックは実機確認済みだが、exclusive zone 反映の P0 修正が残る ([client-compatibility.md](docs/client-compatibility.md)) |
| 通知 | **コアから削除済み**: 通知 API・通知 scene は無い。mako / dunst 等の標準 layer-shell client をそのまま動かせる。mako 実機 PASS=3/0。手順は [docs/external-notifier.md](docs/external-notifier.md) |
| テンプレート | **ユーザーが任意の外部ディレクトリから読み込み**: コアは雛形 `templates/_template` と探索・検証機構のみ。特定の ecosystem repo を同梱・公開・前提にしない。`Misty.ui` はテンプレート側の任意アセット |
| 外部ブラウザ / Web dashboard | **ユーザーが借用**: Firefox / Chromium 等 + 汎用 window rule (`POST/DELETE /api/rules`) + bridge API。host 検証は実機 PASS=10/0 |
| 外部クライアント互換 | mako / foot / wofi / Firefox / fcitx5 (overlay) / Waybar 基本描画を実機確認済み。Waybar exclusive zone、popup/tooltip、実アプリ IME、kitty/fuzzel/swaylock/swayidle 等の追加検証は [ロードマップ P0/P1](docs/roadmap.md) |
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
[Third-Party Notices](THIRD_PARTY_NOTICES.md)、実機 uinput による IV-1/IV-2/IV-3 検証、
NixOS module の実ログイン起動・自動再起動、physical HDMI hotplug、2画面 30 分 soak
(**PASS**) まで実施済み。外部クライアントは mako / foot / kitty / wofi / fuzzel /
Firefox / fcitx5 (overlay + 実アプリ text-input) / Waybar (exclusive zone・popup・
出力別設定・fractional scale・`ext-workspace-v1` workspaces) を実機確認し、互換性検証は
[docs/client-compatibility.md](docs/client-compatibility.md)、性能基準と実測は
[docs/performance.md](docs/performance.md) に記録している。

**再評価 (2026-12-20)**: Waybar の実機検証で exclusive zone の動的反映と usable 座標の
不整合が見つかり、外部ソフトウェア互換の P0 項目として [ロードマップ §0.6/§0.7](docs/roadmap.md)
に記録した。`Misty-Ecosystem` のような単一外部リポジトリはコアの成果物・卒業条件にせず、
ユーザーが各 Repository からクライアントを借用して組めることを重視する。Core 1.0 は
P0 修正と互換性マトリクス ([client-compatibility.md](docs/client-compatibility.md)) の
検証後に `v1.0.0` をタグ付けする。現在の残 P0 は swaylock の実 DRM 手動ロック・解除確認。

### 8.1 コアが提供するもの / 借りるもの

| コアが提供する | コアに持たせない (外部から借りる) |
|---|---|
| JS レイアウト契約 (`__misty_on_layout` / `Misty.layout.*` / live reload / fallback) | 通知 UI・キュー (mako / dunst 等) |
| 統合 Blitz scene (overlay / layer / tile / decoration、DOM・入力・IME・a11y・テーマ・アセット) | バー / ランチャー / dashboard (Waybar / wofi / fuzzel 等、またはユーザー側テンプレート) |
| daily driver に必要なプロトコル・入力・IME・DRM・XWayland・session-lock・bridge の正しさ | ブラウザ / Web dashboard (Firefox / Chromium 等 + ユーザー側の監督スクリプト) |
| bridge API (`/api/*`, `/events`, `/ui/*`)、window rule、テンプレート探索・検証、Rust フォールバック | IME エンジン (fcitx5 等)、壁紙 (swaybg)、ロック/アイドル (swaylock/swayidle)、スクリーンショット (grim/slurp)、クリップボード (wl-clipboard)、portal |
| 公開契約の互換テスト、観測 API、既定で安全な認証、NixOS module、実機検証手順 | 汎用 compositor 機能の網羅 (plugin ABI、blur/3D、multi-seat、explicit-sync 等は必要が実証されるまで保留) |

判断ルール: 標準プロトコルや既存クライアントで実現できるものはコアに実装しない。
コアに追加するのは「Wayland サーバ内の状態なしには実現できず、複数の外部プロジェクト
で必要になる汎用 primitive」のみとし、UX 専用 API はコアへ戻さない。

### 8.2 これからのステージ

1. **Stage 1 — Misty Core v0.2「名前と公開契約の確定」 (完了)**: 改名・公開契約
   (layout / tile / bridge / template / security)・文書整合・契約回帰テストを確定。
2. **Stage 2 — Misty Core 1.0「日常の見せ方を変える最小十分」**: 実機 uinput / hotplug /
   NixOS module 起動 / 2画面 soak / focus 連続性は完了。外部ソフトウェア互換の P0
   (Waybar exclusive zone 修正、クライアント互換性マトリクス、Waybar popup・実アプリ IME・
   Ly session 設定等) を閉じた後に `v1.0.0` をリリースする。
3. **Stage 3 — Core 1.0 公開後の保守・相互運用**: `v1.0.0` 後はコアを保守モードにし、
   bugfix・security・標準プロトコル追従・外部クライアント互換性マトリクスの維持を行う。
   コアは単一の `Misty-Ecosystem` を公開・維持せず、ユーザーが個人のデマンドに応じて
   Waybar / mako / wofi / fuzzel / foot / kitty / Firefox / fcitx5 / swaybg / swaylock /
   swayidle / grim / slurp / wl-clipboard 等を別 Repository から借用して自分のデスクトップを
   組めるようにする。

Core 1.0 の完了条件は、①参照実機で P0 daily blocker がなく、DRM/headless smoke・
E2E・unit・CI が緑、②公開契約が文書化・バージョン管理され互換テストがある、
③外部 Repository から借用した標準クライアントがコア固有の改造なしに動作し、
[client-compatibility.md](docs/client-compatibility.md) の実機マトリクス (Waybar の
exclusive zone を含む) が緑、④性能・再現可能なリリース・導入・移行手順が満たされている、
の 4 点。単一外部 Ecosystem リポジトリの公開は条件に含めない。詳細な評価と P0/P1/P2 は
[docs/roadmap.md](docs/roadmap.md) §0.6〜§0.7 を参照。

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

# 外部で用意した UX テンプレートを使う場合 (例: ~/my-templates/<name>/config.js):
MISTY_TEMPLATE_DIR=~/my-templates \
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
- [デザインガイド（Blitz / テーマ / 装飾 / モーション）](docs/design-guide.md)
- [テンプレート](docs/templates.md)
- [外部 notifier (mako / dunst 等) の利用](docs/external-notifier.md)
- [実機テスト手順 (git bundle)](docs/device-testing.md)
- [性能基準と実機計測](docs/performance.md)
- [セキュリティと権限モデル](docs/security.md)
- [Third-Party Notices](THIRD_PARTY_NOTICES.md)
- [リリースチャネルと回帰 bisect 手順](docs/bisect.md)
- [Atlas タイルウィンドウ設計](docs/atlas-tile-window.md)
- [実機入力検証手順](docs/input-verification.md)
- [外部クライアント互換性マトリクス](docs/client-compatibility.md)
- [分割前の詳細リファレンス（アーカイブ）](docs/archive/README-pre-split.md)
