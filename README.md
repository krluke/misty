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

## 7. 現在の状態（2026-12-17）

| 項目 | 状態 |
|---|---|
| コア（M1/M4/M5） | 稼働（2画面 DRM・実機確認済み） |
| M2 programmable layout | `__nexus_on_layout` + `Nexus.layout.*` 実装済。契約の文書化は未 |
| M3 tile / decoration | E-1a/b/c 実装済（実機確認済み） |
| バー | **既にテンプレート/config 側**（コアは `setLayer` 能力のみ） |
| 通知 | **削除済み（2026-12-16）**: `notification.rs`・通知 API・通知ゾーン・通知 scene slot をコアから削除。`/api/notify` 経路は現時点で無し。通知の表示は将来、外部 notifier + 汎用 overlay/layer で再構成 |
| テンプレート | **UX テンプレートは外出し済み（2026-12-17）**: `standard` / `atlas` / `_shared` は `../Nexus-Ecosystem/nexus-ui/templates`。コアは雛形 `templates/_template` と探索・検証機構のみ。既定名は `standard`（実行時探索）、`Nexus.ui` はコア非同梱。設定なしは Rust グリッド＋内蔵キーバインド、既定 overlay はエラーバナーのみ |
| 外部ブラウザ | **外出し済み（2026-12-16）**: `external_client.rs` を削除し、汎用 window rule（`output`/`fullscreen`/`consumeCloseKeys`）+ `POST /api/rules` に置換。監督は `../Nexus-Ecosystem/nexus-web`（dashboard / Python host / bridge クライアント）へ移行済み |
| ブリッジ API | **契約固定済み（2026-12-17）**: `GET /api/version` は `{api:"1", apiVersion:"1.0.0", compositor, deprecated:[]}`。互換ポリシーは [docs/bridge-api.md](docs/bridge-api.md) |
| 未着手 | 通知の外部 notifier 実装・layout/tile content contract 文書化・D-6 残入力検証・性能 (R-1..) |

### 未決事項

- 通知の eDP 表示をどの外部 notifier に担わせるか（`nexus-notifyd` / mako / dunst 等）。
  コアには通知 UI・キュー・API を戻さない方針。
- layout / tile content contract の文書化とリポジトリ分割の時期。
  bridge API は固定済み (`docs/bridge-api.md`)。

---

## 8. クイックスタート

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

## 9. ドキュメント

- [はじめに (Getting Started)](docs/getting-started.md)
- [変更履歴 (CHANGELOG)](CHANGELOG.md)
- [ロードマップ（統合版）](docs/roadmap.md)
- [JS API リファレンス](docs/js-api.md)
- [ブリッジ API 契約 (バージョン・互換ポリシー)](docs/bridge-api.md)
- [HTML/CSS の使い方（Blitz と外部ブラウザ）](docs/html-css.md)
- [テンプレート](docs/templates.md)
- [外部 notifier (mako / dunst 等) の利用](docs/external-notifier.md)
- [リリースチャネルと回帰 bisect 手順](docs/bisect.md)
- [Atlas タイルウィンドウ設計](docs/atlas-tile-window.md)
- [実機入力検証手順](docs/input-verification.md)
- [分割前の詳細リファレンス（アーカイブ）](docs/archive/README-pre-split.md)
