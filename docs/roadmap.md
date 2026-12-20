# Misty Compositor ロードマップ (2026-11-28 統合版 / 2026-12-20 改定)

> **この文書が Misty Compositor の canonical roadmap です。**
> README の「表現力の拡張計画」「開発ロードマップ」「現状評価」「総合レビューと改善計画」を
> 統合し、**優先順位・依存関係・各項目の検証手段**を明示したものです。
> 旧章は詳細仕様として残しますが、優先順位の判断は本文書を優先してください。
> 状態 (§9) は本ドキュメントで管理し、レビューごとに更新します。

関連ドキュメント:

- [HTML/CSS の使い方](html-css.md) — 内蔵(Blitz) UI と外部ブラウザの書き分け
- [JS API リファレンス](js-api.md) — 公開APIの契約
- [レイアウト契約](layout-contract.md) — `__misty_on_layout` / `Misty.layout.*` の公開契約
- [シーン / タイル内容契約](tile-contract.md) — overlay / layer / tile / decoration の公開契約
- [ブリッジ API 契約](bridge-api.md) — HTTP / SSE / 認証 / 互換ポリシー
- [セキュリティと権限モデル](security.md) — bridge 認証 / opt-in / allowlist / 信頼境界
- [部分再描画の設計](partial-redraw.md) — WS-3 の前提
- [IME 統合スコープ](ime.md) — 入力表現の契約
- [外部 notifier の利用](external-notifier.md) — mako / dunst 等を layer-shell client として動かす手順
- [実機テスト手順 (git bundle)](device-testing.md) — bundle 同期・実機ビルド・smoke/E2E/uinput の手順
- [性能基準と実機計測](performance.md) — Core 1.0 の性能判定基準・`performance-check.sh`・実測結果
- [2画面 実機検証チェックリスト](two-screen-check.md) — 実機確認手順
- [Atlas タイルウィンドウ設計](atlas-tile-window.md) — 表現力の実例
- [外部クライアント互換性マトリクス](client-compatibility.md) — Waybar / mako / foot / wofi / Firefox / fcitx5 等の実機検証と未検証項目

---

## 0. Misty の重心と今後のロードマップ (2026-12-20 改定)

> この節は旧 Wave / Sprint 計画より優先する。旧計画は 2026-12-18 までの実施履歴として
> 残す。新規項目の採否・優先順位はまずこの節の境界と Core 1.0 完了条件で判断する。

### 0.1 目指すもの

Misty は Niri / Hyprland の汎用代替を目指さない。目指すのは、**「日常のデスクトップの
見せ方・配置・情報の置き方を、Misty ならではの形で変えられる daily driver」** であり、
同時に **「ユーザーが他の Repository から借用したソフトウェアをそのまま動かせる Wayland
compositor」** である。日常利用で必要な正しさと操作感は妥協しないが、機能数を汎用
コンポジタと競わない。

開発の重心は次の 3 点に置く。

1. **コアが提供すべきものを確実に提供する**: programmable layout、統合 Blitz scene、
   daily driver に必要な Wayland / 入力 / IME / DRM / bridge の正しさ、公開契約と検証。
2. **ユーザーが外部ソフトウェアを借用して組めるようにする**: バー (Waybar)、通知
   (mako / dunst)、ランチャー (wofi / fuzzel)、端末 (foot / kitty)、ブラウザ (Firefox 等)、
   IME (fcitx5)、壁紙 (swaybg)、スクリーンショット (grim / slurp) 等は、標準プロトコルと
   文書化された受け口で動くことを検証する。Misty の Repository がそれらを同梱・転載・
   submodule 化することはない。
3. **Core 1.0 を安定した土台として保守する**: コアは「ユーザーが自分のデスクトップを
   組むための土台」であり、単一の `Misty-Ecosystem` リポジトリや同梱 UX を公開・維持する
   ことは目的にしない。ユーザーは個人のデマンドに合わせて複数の Repository から必要な
   クライアント・テンプレートを選ぶ。Core 1.0 後はバグ修正・セキュリティ・標準プロトコル
   追従・外部クライアント互換性の維持を中心にする。

> **借用の意味**: ここでいう借用は、ユーザーが個人のデマンドに合わせて他の Repository /
> クライアントを選んで導入し、Misty 上で動かすこと。Misty リポジトリがそれらの
> ソース・バイナリ・submodule を直接取り込むことではない。コアは標準プロトコル・
> bridge API・layer / overlay / scene 等の受け口と手順だけを提供し、外部ソフトウェアの
> 選択・導入・組み合わせはユーザーに委ねる。外部 UX テンプレートも同じく、ユーザーが
> 任意のリポジトリから `MISTY_TEMPLATE_DIR` 等で読み込むものとして扱う。

### 0.2 コアが提供するもの / 借りるもの

| 種別 | 内容 | 担当 |
|---|---|---|
| 提供する | JS レイアウト契約 (`__misty_on_layout` / `Misty.layout.*` / live reload / Rust fallback) | Misty core |
| 提供する | 統合 Blitz scene (overlay / layer / tile / decoration) の座標・DOM・入力・IME・アクセシビリティ・テーマ・アセット・source policy | Misty core |
| 提供する | 日常利用の正しさ: DRM 2画面、xdg-shell、wlr-layer-shell、XWayland、IME、入力、DnD、session-lock、output-management、screencopy、idle、data-control、bridge の認証 | Misty core |
| 提供する | 外部契約: `/api/*`、`/events`、`/ui/*`、window rule、template 探索・検証、`Misty.*` JS 契約、観測 API | Misty core |
| 提供する | 配布・安全網: Rust フォールバック、失敗隔離、Nix flake / NixOS module、実機検証手順と回帰テスト | Misty core |
| 借りる | 通知 UI・キュー・D-Bus 通知デーモン | mako / dunst 等の標準通知デーモン (D-Bus `org.freedesktop.Notifications`) |
| 借りる | バー / パネル / ランチャー | Waybar / wofi / fuzzel 等の標準 layer-shell クライアント。UX テンプレートが必要ならユーザーが任意の外部 Repository から用意する |
| 借りる | ブラウザ・Web dashboard・リッチ Web コンテンツ | Firefox / Chromium 等の Wayland クライアント + 任意の静的配信。監督が必要ならユーザー側の外部スクリプト (bridge API クライアント) |
| 借りる | 端末 / 日常 CLI (make 等) | foot / kitty 等の Wayland 端末クライアント |
| 借りる | IME エンジン / 壁紙 / ロック / アイドル / スクリーンショット / クリップボード | fcitx5 + mozc、swaybg、swaylock、swayidle、grim / slurp、wl-clipboard 等 |
| 借りる | screen sharing / portal / AT-SPI bridge | 外部 daemon / portal / bridge。コアは必要なプロトコル・API・accessibility 公開だけを持つ |
| 借りない | ユーザー配置のための単一 Ecosystem リポジトリ、同梱 UX、コア固有のバー IPC、通知 API の復活 | コアは受け口と契約だけを提供する |
| 借りない | 汎用 compositor 機能の網羅 | plugin ABI、blur/3D、multi-seat、tablet、explicit-sync、direct scanout、GPU migration 等は目標の daily experience に必要と実証されるまで着手しない |

### 0.3 採否の判断ルール

- 標準プロトコルまたは既存クライアント（Waybar / mako / wofi / foot / fcitx5 / swaybg /
  Firefox 等）で実現できるものをコアに実装しない。
- コアへ追加するのは、**Wayland サーバ内の状態なしには実現できず、複数の外部クライアントで
  必要になる汎用 primitive** だけにする。単一テンプレート専用の API・scene slot・
  notification 経路・特定クライアント向け IPC は追加しない。
- 汎用性のための追加は「その機能がないと、ユーザーが外部ソフトウェアを組み合わせた
  daily 体験を成立させられない」ことを実機またはプロトタイプで示せた場合のみ許可する。
  性能系は計測結果を条件にする。
- 外部クライアント・利用者からコアへの変更要求は、汎用 primitive・複数利用者・回帰テスト
  （unit / headless E2E / 必要なら実機）の 3 点を満たすものだけを受理する。
- **`Misty-Ecosystem` のような単一の外部リポジトリをコアの成果物・卒業条件にしない**。
  外部クライアントはユーザーが別 Repository から借りる前提で、コアはそれらが動くことを
  実機で検証し、必要な汎用 primitive と文書を提供する。

### 0.4 これからのステージ

#### Stage 1 — Misty Core v0.2「名前と公開契約の確定」(完了)

目的は、外部プロジェクトとユーザーがコアに安心して依存できる形を先に固めること。
改名 (`misty-compositor` / `MISTY_*` / `Misty.*` / `programs.misty` 等)、公開契約
([layout-contract.md](layout-contract.md) / [tile-contract.md](tile-contract.md) /
[bridge-api.md](bridge-api.md) / [templates.md](templates.md) / [security.md](security.md))、
文書 drift 修正、契約回帰テストを実装済み。旧 `v0.2.0` タグは独立リリースせず、Core 1.0
の安定版タグへ統合する (必要なら履歴上のタグ付けは別途判断)。

#### Stage 2 — Misty Core 1.0「日常の見せ方を変える最小十分」

Stage 1 の契約の上で、参照実機での daily driver としての穴を閉じる。汎用機能の追加は
行わない。対象は次の 4 領域に限定する。

1. **実機 daily-driver の blocker 解消**:
   - IV-1/IV-2/IV-3 の uinput absolute / 複数デバイス / pointer constraints 併用検証: **完了 (2026-12-20)**。
   - physical connector hotplug、NixOS module / systemd 経由の実ログイン起動と自動再起動、
     2画面 30 分 soak: **完了 (2026-12-20)**。
   - DRM screencopy (`grim -o`) の再検証: **完了 (2026-12-19)**。
   - session-lock recovery、IME popup、DnD などの既存実機検証を Core 1.0 でも再確認する
     (既存の実機検証記録あり。クライアント互換性マトリクスで再実行する)。
2. **UX 継続性の仕上げ**:
   - theme/config reload 時に scene document が作り直されても、同一 `id` / `data-misty` /
     `name` 要素の DOM focus・入力値・selection・IME 対象を復元する: **完了 (2026-12-19/20)**。
   - 失敗時フォールバック、エラーバナー、高コントラスト、キーボード操作、accessibility
     semantics の契約が実利用で破綻しないことを確認する。
3. **性能とリソースの維持**:
   - 参照環境 1080p で 60fps・CPU renderer の予算内を維持する。2画面同時フルアニメーション
     soak では `last_frame_ms` 最大 28.37ms / 平均約 25.5ms を記録しており、実利用ワークロード
     での評価基準を §0.7 で整理する。
   - 4K / 高アニメーションで `overlay_ms` がフレーム予算の 20% (または 4ms) を超えるなど、
     計測で必要が示された場合のみ R-2 (GPU migration) の spike を再評価する。
     explicit-sync / direct scanout / GPU テキストは Core 1.0 の必須条件にしない。
4. **配布・安全・説明責任**:
   - Core 1.0 リリース (`v1.0.0`)、Nix flake / NixOS module / getting-started の再現手順、
     対応ハードと既知の制限、破壊的変更の移行手順を整備する。
   - bridge 認証・`/api/eval` 既定無効・`/api/spawn` のリスク・allowlist の fail-closed を
     文書化し、既定で安全な構成を維持する。
   - 依存ライセンス一覧 / third-party notice を整備する。

**Stage 2 の現状 (2026-12-20)**: 実機 uinput / NixOS module 実ログイン起動・自動再起動 /
physical HDMI hotplug / 2画面 30 分 soak は完了。外部クライアントは mako、Atlas + foot +
wofi + fcitx5 IME、Firefox + host、Waybar (exclusive zone の commit/destroy による usable
更新・2画面 local 座標・layout hook 再配置・click、tooltip/context menu popup、出力別
設定/margin、fractional scale、`keyboard_interactivity=none`) に加え、wofi/fuzzel の
候補選択キーボード・クリック起動、fcitx5 + mozc の kitty/GTK (zenity)/Firefox 通常
text-input-v3 IME まで実機確認済み。Waybar の P0 互換性修正 (`81f3a19`)、NixOS session
設定修正 (`b322b03`)、exclusive layer の自動キーボードフォーカス修正 (`795ac34`) と
`client-compat-check.sh` の拡充 (隔離 headless 2 出力で **PASS=36 / FAIL=0 / SKIP=4**)
も完了した。残る P0 は swaylock の実機 DRM 手動ロック・解除確認 (現行 DRM session は
`MISTY_SESSION_LOCK_CLIENTS` 未設定で fail-closed、隔離 headless/winit は描画・present
evidence 制約のため確定不能) と `v1.0.0` リリース。

**Stage 2 でやらないこと**: 通知 API の復活、UX テンプレートの同梱、単一 Ecosystem の
育成・公開、plugin ABI、blur/3D、multi-seat、tablet protocol、特定クライアント専用 IPC、
portal 実装、generic な shell 機能の追加。

#### Stage 3 — Core 1.0 公開後の保守・相互運用

Core 1.0 の完了条件を満たしたら `v1.0.0` を公開し、コアは保守モードへ移る。ここでの
「卒業」は単一の Misty-Ecosystem へ移ることではなく、**ユーザーが他の Repository から
借用したソフトウェアで自分自身のデスクトップを組める土台として安定させること**を意味する。

- コアの責務: bugfix、セキュリティ、標準プロトコル追従、依存更新、実機検証と外部クライアント
  互換性マトリクスの維持、公開契約の互換性管理。
- コアは `Misty-Ecosystem` のような単一の外部リポジトリを同梱・公開・維持しない。ユーザーが
  個人のデマンドに応じて Waybar / mako / wofi / fuzzel / foot / kitty / swaybg / swaylock /
  swayidle / grim / slurp / wl-clipboard / fcitx5 / Firefox 等を別 Repository から借用する。
- 将来の機能追加は、外部クライアントの実利用で汎用 primitive の不足が実証された場合だけ、
  §0.3 の基準でコアへ入れる。単一テンプレートや単一 UX の都合をコアへ持ち込まない。

### 0.5 Core 1.0 完了条件

1. **実機品質**: 参照 2画面 DRM 環境で P0 daily blocker が無く、drm-smoke / headless-smoke /
   E2E / unit (default + drm) / CI が緑。uinput 等の環境制約は手順と残存制約が明記されている。
   物理ホットプラグ、NixOS 起動、長時間運用の記録がある。
2. **契約の完成**: layout / tile / bridge / template / JS API の公開契約が文書化・
   バージョン管理され、契約回帰テストが CI にある。未文書の内部挙動への依存がない。
3. **外部ソフトウェア互換**: ユーザーが外部 Repository から借りる標準クライアント
   (Waybar / mako / wofi / fuzzel / foot / kitty / fcitx5 / swaybg / swaylock / swayidle /
   grim / slurp / wl-clipboard / Firefox / XWayland アプリ等) を、コア固有の改造なしに
   設定・公開契約・標準プロトコルだけで動かせる。[client-compatibility.md](client-compatibility.md)
   の公開マトリクスで実機検証済みであり、**Waybar の layer-shell exclusive zone 対応を含む
   P0 互換性項目が緑**であること。実運用の要望は汎用 primitive かユーザー側クライアントの
   変更へ分解できる。
4. **配布と持続性**: 性能目標を満たし、NixOS module / flake / 移行手順 / 対応ハード・
   既知制限 / third-party notice が整い、再現可能にリリースできる。`v1.0.0` をタグ付けする。
   **単一の外部 Ecosystem リポジトリの公開は条件ではない**。

### 0.6 現状評価 (2026-12-20)

**強み**

- プロトコル面・検証面は既に「しっかりした compositor」と言える範囲にある: DRM 2画面、
  wlr-layer-shell、xdg-shell、XWayland、IME (text-input-v3 / input-method-v2)、
  pointer-constraints / relative-pointer、session-lock / recovery、shortcuts-inhibit、
  output-management、screencopy (grim -o)、fractional-scale / viewport / xdg-output、
  idle-inhibit、data-control / primary-selection、DnD、foreign-toplevel、pointer-gestures、
  tearing-control、security-context、bridge 認証等を実装・回帰テスト化している。
- 実機基準値: unit 521 (default) / 540 (`--features drm`)、実機 E2E 449、DRM smoke 6/6、
  headless smoke 5/5、CI green。uinput IV-1/2/3 (**2/0, 4/0**)、NixOS module 実ログイン起動・
  自動再起動、physical HDMI hotplug、2画面 30 分 soak (**PASS**) を実機確認済み。
- 外部クライアント実績: mako (**3/0**)、Atlas + foot タイル + wofi ランチャー + fcitx5 IME
  (**6/0**)、Firefox dashboard + host (**10/0**)、Waybar v0.15.0 の両画面バー描画・
  クリック入力は実際に動作した。
- アーキテクチャ面: core は Rust のプロトコル/状態機械、見た目とレイアウトは JS/HTML/CSS、
  外部連携は HTTP/SSE と標準プロトコル、失敗隔離と Rust フォールバック、既定 fail-closed
  認証を持ち、外部ソフトウェアを同梱せずに組み合わせる方向に適している。

**弱点・未解決の互換性ギャップ (ロードマップの根拠)**

1. **Waybar / layer-shell exclusive zone (P0) — 修正済み (2026-12-20, `81f3a19`)**:
   Waybar 実機起動で、両画面の `waybar` layer surface (`top`, `1920x32`,
   `exclusive_zone=32`, anchor top+left+right) とクリック (`on-click`) は動作していたが、
   次の互換性バグを発見し修正した。
   - layer surface の commit / ack_configure / destroy が `refresh_snapshot` と
     `layout_dirty` を呼ばず、`/api/outputs` と `Misty.output().usable` が Waybar
     起動・停止後に古いままになる → usable area の前後比較で layout と snapshot を即時更新。
   - `Misty.outputs()[].usableX/Y` が出力原点付きのグローバル座標を返す →
     契約どおり出力 local 座標へ統一。
   - JS レイアウトフックの第2引数 `output` が `{w,h}` のみで usable を渡さない →
     `OutputInfo` 全体 (usableX/Y/W/H 含む) を渡し、`Misty.layout.*` も usable を既定利用。
   回帰: fake-layer-shell の exclusive zone 対応と headless E2E (`exclusive zone` 6 項目・
   multi-output local usable 1 項目、計 **457 passed / 0 failed**)、実機 Waybar v0.15.0
   2 出力で **PASS=9 / FAIL=0** (commit/destroy の usable 更新、local usable、foot の
   y=8→40→8 再配置、click、`/api/errors` 0)。
2. **Waybar の追加機能 / workspaces**: tooltip/context menu の xdg_popup、出力別設定/
   margin、fractional scale は実機の実クライアントで確認済み (2026-12-20)。Waybar 自身は
   `keyboard_interactivity=none` を要求するためバー/メニューへキーボード入力は届かない
   (キーボード操作は wofi/fuzzel の exclusive layer と Waybar menu の pointer 操作で確認)。
   Waybar の workspaces module 向けに標準プロトコル `ext-workspace-v1` を実装した
   (2026-12-20: 固定 index 0..9 + 使用中/active index を公開、workspace group への
   output 紐付け、`activate` 要求による workspace 切替、fake client E2E 回帰。隔離
   headless の実 Waybar 0.15.0 でも manager bind・0..9 の workspace 受信・ボタン click
   の `activate` → `/api/state.workspace` 切替と bar 再描画を確認)。compositor 固有
   IPC は追加しない。
3. **クライアントマトリクスの検証済み範囲と残り**: `client-compat-check.sh` により
   Waybar / mako / foot / kitty / wofi / fuzzel / swaybg / swayidle / grim / wl-clipboard /
   Xwayland の起動・基本動作に加え、Waybar tooltip/context menu popup/出力別設定/margin/
   fractional scale、wofi/fuzzel の候補選択 click/キーボード起動、fcitx5 + mozc の
   kitty/GTK (zenity)/Firefox 通常 text-input-v3 を自動確認できるようになった
   (2026-12-20, 隔離 headless 新 binary で **PASS=36 / FAIL=0 / SKIP=4**)。あわせて
   wlr-layer-shell の `keyboard_interactivity=exclusive` (wofi/fuzzel) が map 時に自動で
   キーボードフォーカスを取得しない互換性バグを発見し、`795ac34` で修正・E2E 化した。
   一方で swaylock の実 DRM 手動ロック・解除 (実 PAM 入力と allowlist 設定が必要;
   隔離 headless/winit では確定できない)、GTK/Qt の一般アプリ、portal/screencast は
   未検証または対象外として残る。Waybar workspaces は `ext-workspace-v1` を実装して
   標準プロトコル経路で対応した (上記)。
4. **NixOS module の Ly セッション設定**: `programs.misty.settings` / `configFile` /
   `extraArgs` を `autoStart` の systemd サービスだけでなく `templates` から生成する
   `sessionPackages` の Exec にも渡すよう修正済み。外部クライアントの起動手順も
   [getting-started.md](getting-started.md) に追記した。
5. **性能基準の定義 (2026-12-20)**: [performance.md](performance.md) と
   `scripts/device-verify/performance-check.sh` を追加し、Core 1.0 の 60fps 目標を
   daily interactive workload (bar + terminal + browser + pointer motion) の
   `last_frame_ms` p95 <= 8ms (CPU frame budget) と出力 60Hz cadence として明文化した。
   実測は gate 0.62ms / stress 1.58ms で PASS。full-screen CSS animation stress は
   `overlay_ms` p95 <= 4ms (gate) / <= 5ms (stress)、`last_frame_ms` p95 <= 20ms /
   max <= 30ms で PASS (実測 overlay p95 3.5〜4.0ms, last_frame p95 17.9〜18.0ms)。
   一方、連続フルスクリーンアニメーションの effective fps は 35〜58fps でばらつき、
   2画面同時 soak では平均約 25.5ms / 最大 28.37ms (約 38fps) と 60fps を安定維持
   できていない。R-2 (GPU migration) は v1.0.0 の blocker にはせず P1 の再評価項目として
   保留し、既知の制限を [performance.md](performance.md) に記録した。
6. **ドキュメント/配布の前提**: 一部の記述が `Misty-Ecosystem` の存在を前提にしているが、
   これはユーザーが外部ソフトウェアを借用して自分の環境を組む方針と合わない。コアの
   ドキュメントは「ユーザーが任意の外部クライアント・テンプレートを選ぶ」形へ整理する。
   リリース版番号・タグはまだ `0.1.0` のままで、Core 1.0 タグは P0 修正後に切る。

### 0.7 今後のロードマップ (2026-12-20 決定)

優先順位は **実行時のユーザー体験 (外部ソフトウェアが普通に動く) > コアの新機能**。
各項目は unit / headless E2E / 実機の回帰テストと [client-compatibility.md](client-compatibility.md)
の更新を伴う。

#### P0 — Core 1.0 の blocker (外部ソフトウェア互換)

1. **Waybar / layer-shell exclusive zone 修正 (最優先)**: **完了 (2026-12-20, `81f3a19`)**
   - commit / ack_configure / destroy で usable area の前後を比較し、変化時に
     `layout_dirty` と `refresh_snapshot` を更新する。
   - `Misty.outputs()[].usableX/Y` を出力 local 座標へ統一し、`Misty.output().usable`
     と一致させた。`__misty_on_layout` の `output` 引数に `OutputInfo` 全体
     (`usableX/Y/W/H` 含む) を渡し、`Misty.layout.*` は usable が存在すればそれを基準にする。
   - 回帰テスト: fake-layer-shell の exclusive zone 付き headless E2E (commit/destroy、
     layout hook 再配置、multi-output local usable) と実機 Waybar v0.15.0 (**PASS=9/0**)。
2. **外部クライアント互換性マトリクスの自動化と拡充**
   - `scripts/device-verify/client-compat-check.sh` を追加: インストール済みバイナリだけを
     検査し未導入・対話操作は SKIP する非破壊チェック。Waybar / mako / foot / kitty /
     wofi / fuzzel / swaybg / swayidle / grim / wl-clipboard / Xwayland を対象にし、
     2026-12-20 時点で実機 headless 新 binary (`795ac34`) **PASS=22 / FAIL=0 / SKIP=6**、
     実機 DRM では grim/swaybg を含む PASS を確認した。クライアントは Repository に
     同梱しない。mako の複数通知スタック/クリック dismiss と、wofi/fuzzel の Esc 終了も
     自動検証済み (前者は実クライアント、後者は `795ac34` の exclusive layer フォーカス
     修正が前提)。
   - **追加検証済み (2026-12-20)**: Waybar tooltip/context menu popup、出力別設定/margin、
     fractional scale、`keyboard_interactivity=none` の動作、wofi/fuzzel の候補選択
     click/キーボード起動、fcitx5 + mozc の kitty / GTK (zenity) / Firefox 通常
     text-input-v3 を実クライアントで確認し、`client-compat-check.sh` に反映した
     (隔離 headless 2 出力で **PASS=36 / FAIL=0 / SKIP=4**)。
   - **残り**: swaylock の実機 DRM での手動ロック・解除確認。現行ユーザー DRM session は
     `MISTY_SESSION_LOCK_CLIENTS` 未設定で session-lock global が fail-closed で無効の
     ため、設定追加と rebuild/reboot、実パスワード入力による手動確認が必要。
     `client-compat-check.sh` に `MISTY_COMPAT_SWAYLOCK_MANUAL=1` の手動チェックを
     実装済み (未実行)。
3. **NixOS module / session 起動の仕上げ**
   - `templates` の Ly sessionPackages にも `settings` / `configFile` / `extraArgs` を渡す: **完了**。
     ユーザーが借用クライアント (Waybar / mako / wofi 等) を自分の systemd user service や
     起動スクリプトで起動する手順を getting-started に明記: **完了**。
4. **Core 1.0 リリース**
   - P0 の Waybar 修正と互換性マトリクスが緑になった後、版番号を `1.0.0` に更新し、
     CHANGELOG / release notes / tag `v1.0.0` を付ける。`Misty-Ecosystem` の公開は行わない。

#### P1 — 互換性と性能の継続改善 (1.0 後)

- 性能基準と実機計測: **完了 (2026-12-20)** — [performance.md](performance.md) と
  `performance-check.sh` で daily interactive 60fps frame budget (p95 <= 8ms; 実測
  0.62〜1.58ms) と full-screen animation stress の CPU raster / pacing 基準を明文化。
  連続フルスクリーンアニメーションの実効 fps (35〜58fps; 2画面 soak 約 38fps) は
  既知の制限として記録し、R-2 GPU migration は v1.0.0 blocker にせず P1 で継続監視する。
- layer-shell / xdg-shell / fractional-scale の実クライアント由来の不整合を修正する
  (残: Waybar の scale 組合せ、mako の anchor/margin、popup の追加 keyboard routing 等)。
- 標準プロトコルの追加は、具体的な外部クライアントが必要とする汎用 primitive に限る:
  `ext-workspace-v1` は Waybar の workspace 表示需要に対して実装済み (2026-12-20)。
  portal / screencast は外部 portal との組合せで必要なプロトコルだけを提供する。
- 診断・エラー可視化・ドキュメントを「ユーザーが自分のクライアントを組み合わせる」
  視点で整備する。

#### P2 — 保守・将来判断

- Core 1.0 タグ後の定期リリース、依存・ライセンス・サードパーティ notice 更新、CI /
  実機検証の維持。
- 新しい daily UX や大型機能はユーザー側の外部クライアント/設定で検証し、コアに入れるのは
  §0.3 を満たす汎用 primitive だけにする。コアを単一 Ecosystem の母体にしない。

---

## 1. 原則（変えない技術境界）

ロードマップの提案が破ってはいけない技術境界。ここを破る提案は採用しない。

| # | 原則 | 理由 / 既存の決定 |
|---|---|---|
| 1 | **設定は JS/HTTP。** Rust を再ビルドせず UI/挙動を拡張できる | 再ビルドなしの設定即時リロードが Compositor の中核価値 |
| 2 | **Compositor は最小、重い表現は外部 process へ委譲** | Canvas/WebGL/Three.js は deno_core へ移植せず、browser/WPE を Wayland client として合成する |
| 3 | **内蔵 UI は Blitz (HTML/CSS) + CPU full-raster を基本とする** | 既存の計測: release 1080p アニメ約1.8ms/frame。GPU は部分追加ではなく **renderer 全体の migration** として扱う |
| 4 | **CPU/GPU の hybrid 合成は採らない** | 部分混在は同期モデルと負荷予測が壊れやすい。移行は一括、CPU 版は fallback/比較用に残す |
| 5 | **protocol / security / coordinate / lifecycle は Rust core** | 壊れやすい差分（座標変換・hotplug・focus lifecycle）は Rust に置き、JS から安全に使わせる |
| 6 | **任意 Rust plugin ABI は提供しない** | JS/HTML で足りる範囲を優先。ABI 固定のコストに見合わない |
| 7 | **failure isolation** | HTML/CSS parse、browser process、resource 取得の失敗は scene/surface 単位で隔離し、全体を落とさない |
| 8 | **自動検証優先** | unit / headless E2E で判定できるものは自動化する。実操作が必要なものはスクリプト化し、ユーザー実施の手順は check list に残す |
| 9 | **破壊的変更は logical commit 単位** | 1 commit = 1 意味。公開済み API/UiScene の commit は書き換えず、修正は追加 commit にする |
| 10 | **汎用性より「日常の見せ方」に集中** | Niri / Hyprland との機能数競争をしない。コアは Wayland サーバ内でしか実現できない能力と Misty の差別化に限定する |
| 11 | **Core 1.0 後は保守・相互運用へ移る** | 完了条件 (§0.5) を満たしたらコアは保守中心へ移る。単一 Ecosystem へ卒業せず、ユーザーが外部 Repository からクライアントを借用して組める土台を維持する |

---

## 2. 優先度と Definition of Done

### 2.1 優先度

| 優先度 | 意味 | 例 |
|---|---|---|
| **P0** | daily driver の blocker / correctness。壊れたまま出すべきでない | DRM hardware mode、physical output disable、入力検証の穴 |
| **P1** | 表現力・操作性の中核。利用価値を作る | layer/window scene、アセット、アクセシビリティ |
| **P2** | 性能・将来拡張。P1 の土台の上に乗る | GPU renderer、explicit-sync、dirty 領域再描画 |
| **P3** | 任意連携・環境依存。欠けても成立する | WPE、portal、DRM lease |

### 2.2 Definition of Done (各項目の完了条件)

1. **自動回帰テスト**を unit または headless E2E で追加する。
   自動化が不可能な場合は「実機手順 + 期待結果」を docs に残し、代替として headless 模擬テストを追加する。
2. `./scripts/check.sh` が緑（fmt / clippy(default+drm) / test / E2E）。
3. default / `--features drm` の **release build** が成功する。
4. 公開 API を変えた場合は `docs/js-api.md` を更新する。
5. **logical commit** に整理し、origin/main へ push、実機 `deployed` ブランチへ同期、CI green を確認する。
6. 実機での確認が必要な項目は `docs/two-screen-check.md` 等に結果を記録する。

> 既知の運用注意: E2E 実行中に `cargo build` を並行すると session-lock 系が flaky 失敗するため、
> E2E は単独実行を前提とする。実機の release binary は `--features drm` ビルドが必須。

---

## 3. 現在の基準値 (2026-12-18)

| 指標 | 値 |
|---|---|
| 構造的 unit テスト | 521 (default) / 540 (`--features drm`) |
| E2E (コア: 実 compositor / 実ピクセル) | 449 項目 (実機 `luke@192.168.3.3` の最新検証 `5aa7c6d`: 449 passed / 0 failed。CI は Alacritty 不在で1項目 SKIP の見込み) |
| E2E (misty-ui: standard / atlas) | 73 項目 (0 failed / `Misty-Ecosystem/misty-ui/tests/e2e.sh`) |
| UiScene E2E | 27 項目 (＋ テーマ 7 項目 ＋ 通知 API 削除 7 項目 ＋ 設定なし Rust フォールバック 5 項目 ＋ タイル 9 項目 ＋ カーソル拘束 7 項目 ＋ API parity 7 項目 ＋ IME popup 5 項目 ＋ client DnD 4 項目) |
| headless smoke | 5 項目 (0 failed) |
| 実機 DRM smoke | 6 項目 (0 failed, 2026-12-18 2画面 eDP+HDMI) |
| fmt / clippy (default + drm) | clean |
| release build (default + drm) | 成功 (実機 release DRM build 2026-12-18) |
| CI | fmt / clippy / test / E2E (drm feature 含む) green |
| 実機 objective 計測 | `scripts/device-verify/` (点滅・ring 幾何・layer/装飾 DOM・SIGTERM・**クリック/hover 6判定**・**テーマ 7判定**・**タイル 7判定**・**カーソル拘束 7判定**)。通知系 2 スクリプトは削除済み API のため obsolete (SKIP) |
| 実機 mako eDP | eDP に `namespace=notifications` / `layer=top` / `320x64` / anchor top+right の layer surface を確認し、`forward:true` click で `/api/layers=[]` (dismiss) を確認 (`grim -o` は 2026-12-19 再検証で PNG/PPM とも成功) |
| 実機 uinput | 2026-12-20 完了: `/dev/uinput` に `input` グループ書き込み権限を付与して実行。`uinput-absolute-check.sh` **PASS=2/0** (2 台の absolute device 検出 + absolute pointer 座標一致)、`uinput-constraint-check.sh` **PASS=4/0** (locked/confined の absolute 抑止・relative 維持・release 復帰)。`ydotool` virtual device は `absolute=false` で代替不可 |
| 実機 NixOS module / hotplug / soak | 2026-12-20 完了: `misty-tty1.service` が tty1/logind seat0 で起動 (`--template standard`)、`kill -9` 後 2 秒で自動再起動 (`965→1467`, `NRestarts=1`)。physical HDMI unplug/replug で eDP scene 維持・HDMI 新 scene 再作成・per-output overlay source 保持・errors 0・service 再起動なし。2画面 30 分 soak **PASS** (1801.54s、failures 0、eDP/HDMI 各 5 回キャプチャ 1920x1080、MainPID/NRestarts 不変、FD 83–93)。詳細は [device-testing.md](device-testing.md) |

**達成済み (WS-1〜5 の土台)**

- 共通コアループ + `Backend` trait (winit / DRM / headless)、headless backend、CI smoke。
- マルチ出力: udev イベント + 2 秒ポーリング、2 画面同時駆動、per-output overlay source policy (hotplug 保持)。
- `wlr-output-management-v1`: configuration 状態機械 / test / apply / 適用後・hotplug 時の manager 通知 (software lifecycle まで)。**DRM hardware mode set は opt-in** (`MISTY_DRM_HARDWARE_MODESET=1`、D-1)。**physical output disable も opt-in** (`MISTY_DRM_PHYSICAL_OUTPUT_DISABLE=1`、D-2)。
- 描画: 無変化スキップ、DRM 部分再描画、DPMS、HW カーソル、linux-dmabuf v4 feedback、Blitz CPU 並列ラスタ。
- 入力: 生入力フック、IME (外部 fcitx5 + mozc 実機確認済)、pointer-constraints、shortcuts-inhibit、session-lock、touch 転送、疑似ジェスチャ API、XKB/libinput 設定。
- UI: Blitz HTML/CSS、scene-local DOM/editor state、global focus 1 つ、`Misty.dom.*`、`data-misty` イベント、hover/focus/scroll、`/ui/` からの template 読込。
- 運用: `programs.misty` NixOS module、flake app/package/overlay、自動再起動、CLI、HTTP bridge (unix socket + token + Origin 検査)。

**未達・残課題 (2026-12-20 時点 / 今後の扱いは §0 を正とする)**

- IV-1/IV-2/IV-3 の実機 uinput 検証、NixOS module の実ログイン起動/自動再起動、
  physical HDMI hotplug、2画面 30 分 soak は 2026-12-20 に完了。
- 外部クライアント実機検証は 2026-12-20 に mako / foot / wofi / fuzzel / Firefox /
  fcitx5 (overlay + 実アプリ) / Waybar (exclusive zone・popup・出力別設定・
  `ext-workspace-v1` workspaces 等) / kitty まで完了。Waybar の exclusive zone バグは
  修正・回帰テスト済み。単一の `Misty-Ecosystem` の Git リポジトリ化・公開は不要で、
  Core 1.0 完了条件に含めない。`v1.0.0` タグは残る P0 (swaylock 実 DRM 手動確認) と
  最終検証後。`grim -o` は 2026-12-19 再検証で PNG/PPM とも成功。
- 基本機能 (D-1〜D-8、E-1〜E-5、E-8、A-1〜A-5、Q-4/Q-6、R-1/R-6) は実装・実機検証済み。
- 未着手・保留: R-3 explicit-sync、R-4 direct scanout、R-5 GPU テキスト、R-2 GPU migration
  (CPU 性能が十分なため保留。連続フルスクリーンアニメーションの実効 fps 制限は
  [performance.md](performance.md) を参照)、portal / multi-seat / tablet。
  いずれも §0 の基準で必要が実証されるまで着手しない。
- Q-2 DRM 自動 CI は hosted runner では不成立 (2026-12-18 スパイク)。参照実機の
  `drm-smoke.sh` と nightly release build を実機検証の主軸とする。Q-3 は corpus + mutation
  fuzz で運用し、本格 cargo-fuzz harness は任意の将来課題とする。
- JS API / HTTP API の入力契約 parity (Q-6) は 2026-12-04 に解消済み。未知キーは
  HTTP 400 / JS 無視＋警告ログのまま。

---

## 4. ワークストリーム

ID 体系: `D` = daily driver、`E` = expression (表現力)、`R` = renderer/platform、
`Q` = engineering quality (運用・検証)、`X` = external integration。

### WS-1 Daily driver 化 (P0)

| ID | 項目 | 現状 | 完了条件 | 自動検証 | 依存 |
|---|---|---|---|---|---|
| **D-1** | DRM **hardware mode set** | **実装済** (opt-in)。`wlr-output-management-v1` の apply は software lifecycle まで。hardware mode は既定で `failed` | 実 connector で mode 変更が反映され、mode 不整合時は `failed` を返し画面が壊れない | headless 状態機械 E2E ＋ 実機 `wlr-randr`-相当チェック | D-2 |
| **D-2** | **physical output disable** (connector 停止) | **実装済** (DRM は opt-in)。`wlr-output-management-v1` の disable/enable は backend へ委譲し、headless/winit は software 相当 (Space unmap/map ＋ `wl_output` global の破棄/再生成)、DRM は connector の atomic commit で物理停止 | disable した出力が Wayland から消え、再 enable で復帰する。headless は software 相当、DRM は実機 | headless E2E ＋ 実機抜差し/再広告 | D-1 |
| **D-3** | 実 **monitor transform** 変更 | **実装済** (DRM は opt-in)。`wl_output.transform` は実 monitor transform を保持。transform変更は backend へ委譲し、headless/winit は software 相当、DRM は opt-in (`MISTY_DRM_HARDWARE_TRANSFORM=1`) のときだけ kernel commit まで待って `succeeded`。実機客観計測・目視確認とも完了 | 回転した monitor で pointer routing / logical size / IME caret が一致する | coordinate unit ＋ headless E2E ＋ 実機確認 | D-1 |
| **D-4** | **session-lock secure recovery UI** | **実装済**。`ext-session-lock-v1` に `authenticate` request は無い (wayland-protocols 0.32) なので認証は client 責務・成功の合図は `unlock_and_destroy` のみ。Compositor は「死亡したownerを別 allowlist の recovery client へ引き継ぐ (takeover)」policy を実装し、lock 中の認証UIを client 側 (lock surface へ SHM 描画) で提供する | lock → recovery → unlock が protocol 的に成立する | session-lock state machine E2E | — |
| **D-5** | **XWayland HiDPI scaling** | **実装済**。mutter と同じ Model B (X11 client space = logical × scale) で、client scale = `ceil(max 出力scale)`。`MISTY_XWAYLAND_HIDPI` (`auto`/`on`/`off`、既定 auto) で制御。`-dpi` と XSettings (`Xft/DPI` / `Gdk/UnscaledDPI` / `Gdk/WindowScalingFactor`) も scale に追随し、runtime の scale 変更にも Live 更新する。実機客観計測は 10判定 ALL PASS (2026-12-13)。実機目視：scale=2 で X11 window は logical×2 の client space に描画され、以前の「左上1/4に縮小・文字小さく」は発生せず window 内容は正しい倍率で画面全体に拡大表示されることを確認 | X11 window が出力 scale に追従する | unit ＋ headless E2E ＋ 実機 (X11 クライアント) | — |
| **D-6** | 実機 **入力経路の検証** (F1–F4) | absolute input / multi-device / click grab + DnD / XDG popup 親子 menu / layer-shell / IME popup が未検証 | 各項目に再現手順と期待結果、可能ならスクリプト化 | 疑似入力 E2E ＋ 実機手順書 ([input-verification.md](input-verification.md)) | — |
| **D-7** | **複数 monitor 運用モデル** | **実装済** (実機自動確認済 2026-12-15)。per-output overlay/layer/tile/theme に加え、layout (`{layout:{per_output:...}}`) と窓装飾 (`{window:{per_output:...}}`) の出力別 policy を実装。margin/titlebar/preset/gap を出力ごとに上書き可能 | 設定だけで「eDP = 内蔵 UI / HDMI = ダッシュボード」構成を script 化 | headless E2E (source policy) ＋ 実機自動確認 (`scripts/device-verify/d7-d8-check.sh`) | E-1 |
| **D-8** | idle inhibit / 電源 profile | **実装済** (実機自動確認済 2026-12-15)。idle inhibit 要求中に `systemd-inhibit --what=idle:sleep` で suspend 抑制、DRM DPMS off も抑制。クライアント切断時も確実に解除 | idle-inhibit 相当の要求で DPMS/suspend を抑制できる | unit ＋ 実機自動確認 (`scripts/device-verify/d7-d8-check.sh`) | — |

> D-1〜D-3 は DRM kernel/driver 差の影響が大きい。**software fallback を必ず残し**、
> 失敗時は `failed` を返す（誤った success を返さない）ことを完了条件に含める。

### WS-2 表現力の拡張 (P1)

| ID | 項目 | 概要 | 完了条件 | 自動検証 | 依存 |
|---|---|---|---|---|---|
| **E-1** | **統合 scene model** (旧 Phase B2) | overlay / layer / window decoration / tile を **1 つの UiScene パイプライン**へ統一。scene-local DOM + global focus 1 つの維持 | `Misty.setLayer` / 装飾 scene / tile scene が overlay と同じ DOM/入力/IME 契約で動く | scene lifecycle unit ＋ headless E2E (hotplug/focus/IME) | — |
| **E-1a** | 出力別 **layer** (bar/panel) | 出力固定・anchor 付き HTML/CSS シーン | anchor 4 方向、per-output 指定、layer-shell client との共存 | pixel golden ＋ headless E2E | E-1 |
| **E-1b** | **window decoration scene** | server-side 固定装飾を HTML/CSS frame に置換 or 並走 | 窓ごとの decoration HTML、focus/hover 連動、closure 時破棄 | unit ＋ pixel golden | E-1 |
| **E-1c** | **カスタムタイル** (Atlas) | タイルの内容を HTML/CSS で描画。`Misty.setTile` / `setTileFor` が出力local矩形にHTML sceneを置く (窓より背面、既定 input=false) | Atlas の tile が HTML scene を表示し、click/focus が既存の tile 選択と整合 | E2E (Atlas) ＋ pixel golden | E-1 |
| **E-2** | **画像・SVG アセット** (旧 Phase B) | `<img src>` / `background-image` / `/ui/` アセットローダ / LRU cache / サイズ上限 | 画像 decode が scene-local cache に入り、壊れた画像で scene が落ちない | unit (decode/cache) ＋ pixel golden | — |
| **E-3** | **テーマ / CSS 変数** | 共有テーマ、per-output theme、CSS custom property | テーマ切替が scene 単位で即時反映、reload 後維持 | headless E2E ＋ pixel golden | E-1 |
| **E-4** | **アニメーション拡張** | timeline / easing 一括管理、`reduceMotion` 連動、frame budget、動的品質 (アニメ中は shadow 簡略化) | `Misty.tween` 相当が scene 群を横断し、予算超過時に品質を落とす | unit (budget) ＋ stats API 観測 | — |
| **E-5** | **通知 / OSD (削除済み)** | コアの通知モジュール・通知 API・通知 scene・通知ゾーンを削除 (2026-12-16)。通知 UI とキューは外部 notifier と汎用の overlay / layer 能力へ移行 | `/api/notify*` / `/api/notifications` / `/api/notification-zone` が無く、通知 API と `Misty.ui` は undefined。設定なし Rust fallback で起動 | headless E2E 回帰 (削除済み通知 golden は撤去) | — |
| **E-6** | **入力表現** | absolute input、multi-device、gesture 実配線、tablet (protocol/event 未実装・未広告のまま) | 実 device で absolute/gesture が apps へ届く。tablet は広告しない前提を維持 | 疑似入力 E2E ＋ 実機 (D-6) | D-6 |
| **E-7** | **クリップボード/選択の拡張** | data-control ベース clipboard manager の組み込み例、primary selection UI | allowlist 必須のまま UI 提供 (fail-closed 維持) | unit ＋ E2E | — |
| **E-8** | **アクセシビリティ** | UI semantics (role/label)、focus order、Tab 巡回、高コントラスト、reduced motion 既定尊重、スクリーンリーダー bridge | キーボードのみでの UI 操作、reduced-motion でアニメ停止 | unit ＋ headless E2E | E-1 |
| **E-9** | **外部 browser content 連携** (旧 Phase C) | compositor 側は「Wayland client として起動し合成」だけを担う。自動起動、出力固定、focus 規則、sandbox、失敗隔離を規格化 | browser プロセスが落ちても Compositor は無傷、focus/damage/screencopy に正常参加 | 任意 profile の E2E (client として検証) | — |
| **E-10** | 観測 HUD / インスペクト拡張 | 出力別 scene 一覧、IME 状態、layer 構成の可視化 (debug 既定無効) | HUD 表示が Compositor 挙動を壊さない | headless E2E | — |

> E-9 は「ブラウザ機能をCompositorに移植する」ではない。**ブラウザを起動して Wayland
> socket に繋ぐ**だけで、Canvas/WebGL/Three.js の表現力は browser 側の責任のまま維持する。
> 2026-12-16 にコアから分離し、汎用 window rule (`output`/`fullscreen`/`consumeCloseKeys`)
> とユーザー側の外部ブラウザ監督クライアント（例: ローカルで借用した host + dashboard）で実現する。

### WS-3 Renderer / Platform (P2)

| ID | 項目 | 概要 | 完了条件 | 自動検証 | 依存 |
|---|---|---|---|---|---|
| **R-1** | **dirty 領域再描画** (overlay) | 変更矩形だけ再ラスタ、texture 更新量を削減 | 静的 UI の idle 再描画 0 回/秒、アニメ中も dirty 矩形のみ更新 | `damage_area` / `overlay_renders` の観測値 | — |
| **R-2** | **GPU renderer migration** (旧 Phase D/E) | `wgpu` + Vello 等の GPU rasterizer へ **一括** 移行。CPU 版は fallback として維持 | 1080p で 60fps / 1 frame 8ms 目安、CPU 版と出力同等の見た目を維持 | pixel golden 差分 ＋ 性能計測 | R-1 |
| **R-3** | **explicit-sync** | linux-dmabuf v4 の explicit sync 対応 (feedback は実装済) | GPU app で tearing/tearing artifacts が発生しない | driver 依存。実機 + CI (vkms) | — |
| **R-4** | **direct scanout** | 単一全画面 client を scanout 直送 | 動画/ゲームで合成コストが最小 | 実機 latency/負荷測定 | 要素ベース合成の要素化 |
| **R-5** | GPU テキスト | GPU 側でのテキスト描画 | CPU 負荷下がる | 実機計測 | R-2 |
| **R-6** | occlusion 短絡 | 隠れた surface の描画省略 | 負荷低下 | 実機計測 | R-4 |

> R-2 は最大リスク項目。**CPU 版を必ず維持**し、切り替えは feature/flag で行い、
> visual regression (pixel golden) で差分を detectable にしてから既定化する。

### WS-4 運用・検証基盤 (P1 continuous)

| ID | 項目 | 概要 | 完了条件 | 自動検証 | 依存 |
|---|---|---|---|---|---|
| **Q-1** | `main.rs` 分割 / `MistyState` サブステート化 | 残存は `MistyState` struct 定義と protocol global 初期化 | 残りの monolith が解消し、差分が局所化 | 既存 suite が緑のまま | — |
| **Q-2** | **DRM 自動 CI** (vkms / NixOS VM) | `scripts/drm-smoke.sh` を CI で nightly 実行、VM test で起動→bridge→screencopy | CI/nightly で DRM smoke が緑 (失敗時は regression として起票) | CI job 追加 | — |
| **Q-3** | **fuzz** | bridge 入力、config parser、scene HTML/CSS parser | 既知 crash なし、fuzz corpus を repo に置く。**回帰 corpus (`tests/fuzz-corpus/`) を add し unit + headless E2E で検証済み (2026-12-17)**。残: cargo-fuzz harness/job | unit (corpus) ＋ headless E2E (`fuzz corpus regression`) | — |
| **Q-4** | release channel / bisect | nightly build、git bisect 補助スクリプト、regression 時の bisect 手順 | 問題発生時に 10分以内に bisect できる | 手順書 ([bisect.md](bisect.md)) + `scripts/bisect.sh` (`--self-test` を CI で実行) + `.github/workflows/nightly.yml` | — |
| **Q-5** | 観測 API の拡張 | `/api/state` `/api/stats` `/api/errors` の拡張と snapshot 取得 | 診断が remote から可能 | E2E | — |

### WS-6 分割の仕上げ (P0)

コア分離 (2026-12-16) で境界は綺麗になったが、移動先がまだ空の項目を閉じる。
**Wave 3 (性能) より先に実施する**。原則 §1 は変えない (通知プロトコルをコアへ戻さない)。

| ID | 項目 | 概要 | 完了条件 | 自動検証 | 依存 |
|---|---|---|---|---|---|
| **A-1** | ブリッジ API 契約固定 | `GET /api/version` に `apiVersion` (semver) と `deprecated` を追加し、互換ポリシー・安定性ティア・認証・エラー形式を [bridge-api.md](bridge-api.md) に固定 | `api` はメジャーのまま、`apiVersion` が semver、`deprecated` が常に配列。契約を E2E で検証 | unit (`version_json_exposes_a_stable_compatibility_contract`) ＋ E2E | — |
| **A-2** | 外部 notifier の受け入れ (mako 借用) | 通知デーモンは Repository に同梱せず、mako / dunst 等の標準 layer-shell client を動作させるコア能力 (初期 configure / frame callback / pointer forward) と利用手順を整備。コアに通知プロトコル/API を戻さない | notify-send → 通知表示 → クリックで消える。コアに通知 API 追加ゼロ | headless E2E (`fake-layer-shell` / mako 手動検証) ＋ 実機確認 | A-1 |
| **A-3** | 同梱 UX の外部化完了 | bar / dashboard / Atlas を `Misty-Ecosystem` へ移管し、コア repo は examples のみ | コア repo から同梱 UX が消え、外部 repo から起動できる | 外部 repo の E2E (`misty-ui/tests/e2e.sh`) | A-1 |
| **A-4** | D-6 残項目の検証 | 絶対入力デバイス or uinput で IV-1/IV-2 を自動化。click grab + DnD、XDG popup 親子、layer-shell、IME popup | [input-verification.md](input-verification.md) が「手順確定」から「結果確定」へ。protocol 検証可能な項目 (layer-shell / XDG popup 親子 / IME popup) は headless E2E で自動化。**IV-5 (XDG popup 親子) と IV-6 (layer-shell multi-output/transform) は 2026-12-17 に自動検証済み** | 疑似入力 E2E ＋ 実機 | — |
| **A-5** | リリース体裁 | v0.1.0 タグ、CHANGELOG、`--version`、Nix からの導入手順 | 第三者が clone → 起動できる最短手順が docs に存在 | CI | A-1 |

### WS-5 外部連携 (P3)

| ID | 項目 | 概要 | 備考 |
|---|---|---|---|
| **X-1** | 外部 notification daemon 連携 | Wayland 通知プロトコル対応 daemon (mako / dunst 等) を標準 layer-shell client として接続する。コア通知は削除済みで `/api/notify` 経路なし。手順は [external-notifier.md](external-notifier.md) | コアに protocol/API を増やさず client として扱う。mako は同梱しない |
| **X-2** | screen sharing portal | xdg-desktop-portal 相当 | 依存が大きい。P3 |
| **X-3** | DRM lease / security-context | VR 用途・隔離クライアント | 既存 `wp-security-context-v1` あり |
| **X-4** | WPE / WebKitGTK (旧 Phase E/F) | 任意 feature / 外部 process | コア必須依存にしない |
| **X-5** | multi-seat | 複数 seat | daily driver では不要との判断 |
| **X-6** | remote-control / scripting API | 外部から UI を駆動する script API | `/api/eval` は既定無効のまま。安全な subset を別途設計 |

---

## 5. 進行順 (wave)

> 2026-12-19 追記: この節の Wave は 2026-12-18 までの実施履歴。今後の優先順位・採否は
> §0 を正とする。Wave 3〜5 の未着手項目 (explicit-sync / direct scanout / GPU 移行 /
> WPE / portal / 汎用 protocol 拡張) は §0 の基準で必要が実証されるまで着手しない。

依存関係と「最短でユーザー価値が出る順」で並べます。各 wave は **1 logical commit 群**で進めます。

### Wave 0 — 土台を固める (P0/P1, 即着手)

| 対象 | 内容 | 完了条件 |
|---|---|---|
| D-6 | 実機入力検証の残り項目に再現手順と結果表を追加。可能なら `scripts/` に自動化 | check list が「未検証」から「手順確定」へ更新 ([input-verification.md](input-verification.md) 追加、`scripts/input-devices.sh` 追加) |
| Q-1 | `MistyState` の残 monolith 分割 | 既存 suite 緑 |
| E-1a | 出力別 layer scene (bar/panel) | headless E2E + pixel golden |
| E-2 | 画像/SVG アセット | decode/cache unit + pixel golden |
| E-4 | アニメーション基盤 (timeline/budget/reduceMotion) | stats 観測で予算超過が分かる |

**Wave 0 exit**: headless E2E で「出力別 bar + 画像 + アニメ」の 1 シーンが成立。

### Wave 1 — 表現力の中核 (P1)

E-1b (window decoration、**実装済**) → E-3 (theme、**実装済**) → E-5 (通知/OSD、**コアから削除済み** 2026-12-16) → E-1c (custom tile、**実装済**)。
scene model を 1 つに統一することで以後の追加が「scene 追加」だけになる。

**Wave 1 exit**: 設定 JS だけで「出力別 bar + 窓装飾 + タイル」が出る
(通知は外部 notifier と汎用 overlay / layer 能力で扱う)。

### Wave 2 — daily driver の穴を埋める (P0) — **完了 (2026-12-15)**

D-1 (**実装済**) → D-2 (**実装済**) → D-3 (**実装済**)、
D-4 (**実装済**)、D-5 (XWayland HiDPI、**実装済**)、D-7 (複数 monitor 運用モデル、**実装済**)、D-8 (idle inhibit、**実装済**)。

**Wave 2 exit**: 2 画面運用で mode/rotation/disable が実機で成立し、lock からの復帰経路がある。D-5/D-7/D-8 は実機自動確認 (`scripts/device-verify/d7-d8-check.sh` 等) で ALL PASS。

### Wave 3 — 性能と検証 (P2 + Q)

R-1 (dirty 領域再描画) → Q-2 (vkms/VM CI) → Q-3 (fuzz) → R-3 (explicit-sync)。
(Q-6 = JS/HTTP API の parity 自動化は **実装済**。)

**Wave 3 exit**: idle 時の overlay 再描画が 0、DRM smoke が nightly CI で緑。

### Wave 4 — GPU renderer とアクセシビリティ (P2/P1)

R-2 (GPU renderer 一括移行、CPU fallback 維持) → E-8 (アクセシビリティ) → R-5/R-6。

**Wave 4 exit**: pixel golden 差分が説明可能で、CPU 版と GPU 版が同じ UX。

### Wave 5 — 外部表現 (P3)

E-9 (外部 browser content) → X-1〜X-6。いずれも optional。

### Wave 6 — 分割の仕上げ (P0) — **進行中 / Wave 3 より先に実施**

分離で空いた穴を閉じる。番号は追加順で、実施順は Wave 2 の直後。

| 対象 | 内容 | 完了条件 |
|---|---|---|
| A-1 | ブリッジ API 契約固定 ([bridge-api.md](bridge-api.md)) | **完了 (2026-12-17)**: `apiVersion` / `deprecated` 追加、互換ポリシー文書化、E2E 契約テスト |
| A-2 | 外部 notifier の受け入れと eDP 通知経路の復旧 | **完了 (2026-12-18)**: mako を同梱せず標準 layer-shell client として動かすコア能力 (初期 configure 仕様準拠 / headless frame callback / `forward:true` pointer-button) と [external-notifier.md](external-notifier.md) を整備。headless と実機 eDP の両方で mako 表示・クリック dismiss を確認 |
| A-3 | bar / dashboard / Atlas の外部 repo 移管 | **完了 (2026-12-17)**: `standard` / `atlas` / `_shared` を `Misty-Ecosystem/misty-ui/templates` へ移管。コアは雛形 `_template` と探索・検証・`/api/templates`・`/ui/` 配信のみ |
| A-4 | D-6 残項目 (絶対入力・click grab + DnD・popup・layer-shell・IME popup) | **完了 (2026-12-18)**: IV-4/IV-5/IV-6/IV-7 を自動 E2E 化。IV-1/IV-2 は uinput 検証スクリプトを追加し実機権限制約で SKIP を記録、IV-3 は権限待ち |
| A-5 | v0.1.0 タグ / CHANGELOG / `--version` / 導入手順 | **完了 (2026-12-17)**: `CHANGELOG.md` / [getting-started.md](getting-started.md)、`--version` の E2E 検証、`v0.1.0` タグ |

**Wave 6 exit**: 分離前のユーザー可視機能 (通知・bar・dashboard) が外部 repo 経由で
復旧し、外部プロジェクトが `api: "1"` に依存できる。

---

## 6. テスト戦略

| レベル | 手段 | 対象 | 実行 |
|---|---|---|---|
| L0 unit | `cargo test` / `cargo test --features drm` | scene lifecycle、座標、DOM/IME、config、JS bridge | CI 必須 |
| L1 headless E2E | `tests/e2e.sh` (headless backend) | 出力追加/削除、scene registry、source policy、focus/IME routing、API 契約 | CI 必須 |
| L2 pixel golden | `MISTY_UI_TEST` / `tests/golden` | CSS 表現、layer/装飾/タイル、テーマ | CI 必須 |
| L3 実機 script | `scripts/drm-smoke.sh`, `scripts/ime-verify.sh`, `scripts/report-spec.sh` | DRM mode/hotplug、IME、2 画面運用 | 実機 / ユーザー実施 |
| L4 手動チェック | `docs/two-screen-check.md` | 実 monitor transform、DnD、popup menu | ユーザー実施 |

原則:

- **gate** は L0〜L2。L3/L4 は「merge 可能だが未完成」の明示を許す。
- 実機が必要な項目は、headless で擬似再現できるなら擬似テストを先に足す
  （例: hotplug は headless の出力集合差し替えで代替し、実 uniqueness のみ L3 で確認）。
- performance は `/api/stats/frame` (`last_frame_ms`, `damage_area`, `overlay_ms`,
  `overlay_renders`, `overlay_animating`) を観測指標にし、閾値を E2E で検証する。

---

## 7. リスクと緩和

| リスク | 影響 | 緩和 |
|---|---|---|
| GPU renderer migration の工数/互換性 | 高 | 一括移行・CPU fallback 維持・hybrid 禁止・pixel golden で差分可視化・既定化は最後 |
| DRM hardware mode の driver 差/クラッシュ | 高 | software fallback、timeout、`failed` 返却、実機 2 画面で確認。D-1 は opt-in から |
| 外部 browser 依存の環境差 | 中 | 失敗は surface 単位で隔離、内蔵 HTML UI を常に fallback として残す |
| CI DRM の不安定さ | 中 | 既存の poll-based readiness を維持、nightly 専用、flaky は即座に revert せず隔離 |
| API 面肥大（Misty.* の増加） | 中 | 1 wave = 1 API グループ、API contract を先に docs 化、既存 API は non-breaking |
| 実機検証のユーザー負担 | 中 | スクリプト自動化 (`scripts/ime-verify.sh` 等)を先に作る。check list は期待結果つきで短く |
| scope creep（3D/効果/汎用WM への拡大） | 中 | §8 の非目标和 §1 の原則で gate する |

---

## 8. 非目標・却下した案

| 案 | 判断 | 理由 |
|---|---|---|
| Rust plugin ABI | 却下 | JS/HTML で足りる範囲を優先。ABI 固定のコストに見合わない |
| deno_core 内へ Canvas/WebGL を移植 | 却下 | engine 依存とセキュリティ境界の侵食。browser を Wayland client として合成する |
| CPU/GPU hybrid 合成 | 却下 | 同期モデルと負荷予測が壊れやすい。一括移行のみ |
| 汎用 WM の完全再現 (niri/Sway 対抗) | 却下 | JS 駆動 + 空間認知 (Atlas) に特化 |
| 3D/美麗エフェクト (blur 等) | 保留 | CPU raster がボトルネック。R-2 (GPU) 完了後に再検討 |
| 任意の外部 process 実行 API の拡張 | 保留 | `/api/spawn` は既に高リスク。拡張せず、X-6 は安全な subset として再設計 |
| tablet protocol/event の広告 | 保留 | 実装と実機検証が未。F1/F3 対象外として明示済み |
| Niri / Hyprland 級の汎用機能網羅 | 却下 | Misty は日常の「見せ方・配置・情報の置き方」を変える daily driver に集中する (§0) |
| 通知 UI / 通知 API のコア回帰 | 却下 | 通知は mako / dunst 等の外部クライアントに任せる。コアへ UX 専用 API を戻さない |
| テンプレート / UX のコア同梱 | 却下 | UX はユーザーが外部 Repository 等から用意し、コアは探索・検証・実行基盤のみを持つ |
| Core 1.0 後の汎用機能追加 | 却下 (保守除く) | 1.0 後は bugfix / security / 標準プロトコル追従 / 実機検証維持を優先し、新機能はユーザー側の外部クライアント/設定で検証する。コアへ入れるのは §0.3 を満たす汎用 primitive のみ |

---

## 9. 状態一覧 (2026-12-04)

| ID | 項目 | 状態 | 備考 |
|---|---|---|---|
| D-1 | DRM hardware mode set | 実装済 (opt-in / 実機客観計測済) | `MISTY_DRM_HARDWARE_MODESET=1` のときだけ `wlr-output-management-v1` の apply が kernelのatomic commit (modeset) まで待って `succeeded` を返す。opt-inなし・connectorに無いmode・custom mode・commit失敗・5秒timeoutはいずれも `failed` (誤った success を返さない)。失敗時は旧modeへrevertする。connectorの全modeを広告し、headlessは代替mode (半解像度) を広告する。回帰テストは `src/output_management.rs` の unit 5件 (opt-in無しで拒否 / 存在しないmodeを拒否 / backendへ委譲 / custom modeを拒否) と `tests/e2e.sh` の `mode change fails without hardware modeset opt-in` (test/apply とも `failed`、current modeと出力サイズが不変) ＋ `external resize updates the /api/outputs snapshot` (mode変更で公開スナップショットも更新される)。実機客観計測は `scripts/device-verify/mode-check.sh`。**実機計測 (2026-12-05, 2画面 DRM / eDP=0,0 1920x1080 + HDMI=1920,0 1920x1080)**: 判定6項目すべて PASS — eDP は 1920x1080@30 → 1920x1080@60 (mode identity 変化。解像度が同じでもrefreshが違うmodeは別のmode)、HDMI は 1920x1080@240 → 1920x1080@60、HDMI を 1680x1050@60 へ変更すると `GET /api/outputs` の `w`/`h` も 1680x1050 へ変化し、元の 1920x1080 へ復元できた (恒久的な変更を残さない)。opt-in無し起動でも Test/Apply とも `failed`・current mode と出力サイズ不変を確認 (software fallback)。**注意**: 実機では HDMI の 1920x1080@240 へ切り替えた直後 (約8秒後) に connector の link が一度落ちた (kernel が `disconnected` 判定。compositor は eDP を維持したまま該当出力を unmap して生存し、compositor 再起動で復帰した)。再現は1回のみで、240Hzを避けた測定 (HDMI 1680x1050@60 / eDP 1920x1080@60) では 発生していない。connector が広告する mode でも実 link が安定するとは限らないため、physical mode 変更は opt-in のまま運用する |
| D-2 | physical output disable | 実装済 (opt-in / 実機客観計測・目視確認とも完了) | `wlr-output-management-v1` の disable/enable 要求は backend 固有処理が必要なため、`state.pending_output_toggles` へ queue して backend が処理する (D-1 の deferred mode set と同じパターン)。`Test` は適用可否の検査のみで `succeeded`、`Apply` は backend が物理切替完了まで保留し、成功で `succeeded`、失敗/timeout (5秒 `OUTPUT_TOGGLE_TIMEOUT`) で `failed`＋状態復元。headless/winit は software 相当 (Space の unmap/map ＋ `wl_output` global の破棄/再生成) で常に成功、DRM は **opt-in** (`MISTY_DRM_PHYSICAL_OUTPUT_DISABLE=1`) のときだけ connector を atomic commit で物理停止 (connector の `CRTC_ID=None`、CRTC の `ACTIVE=false`/`MODE_ID=0`、対象 plane の `FB_ID=0`/`CRTC_ID=0`)。opt-in なし・kernel commit 失敗・atomic 非対応はいずれも `failed` (誤った success を返さない)。connector 停止で vblank event が届かない可能性のため `DrmOutput.frame_pending` を追跡し、pending frame 解消まで `Deferred` で待つ (描画を止めて `disabling=true`)。disable 済み出力は head を retire せず `enabled(0)` で広告継続 (再 enable 可能)、`state.disabled_outputs` を単一の真実として manager head の enabled state・`known_outputs()`・hotplug 判定・DRM render skip に使う。mode 変更との併用は拒否 (`combining output enable/disable with a mode change is not supported`)、disable 済み出力への mode/transform 変更も拒否。`Space::map_output` は末尾へ積むため、再 enable 時は `output_management::set_space_output_order()` で元の並びへ戻す (並びは `focused()` のフォールバックと `/api/outputs` に出る)。回帰テストは `src/output_management.rs` の unit 9件 (disable で toggle 要求生成 / disable 済み出力の enable で toggle 要求生成 / 再 disable は toggle 不要 / disable 済み出力への mode 変更を拒否 / transform 変更を拒否 / toggle と mode 変更の併用を拒否 / known outputs が disabled 出力を含む / 並びを元へ戻す / 並び指定に無い出力は消えない) と `tests/e2e.sh` の `disable removes the output from Wayland` / `disabled output disappears from /api/outputs` / `re-enable restores the output` / `re-enabled output returns to /api/outputs` / `re-enable restores the output order` / `disable/enable round trip` の6項目 (headless)。実機客観計測は `scripts/device-verify/disable-check.sh`。**実機計測 (2026-12-05, 2画面 DRM / eDP=0,0 1920x1080 + HDMI=1920,0 1920x1080)**: 判定7項目すべて PASS — eDP (head index 0) と HDMI (head index 1) の両方で disable の `Apply` が `succeeded`、head の `enabled` が 0 へ、`wl_output` global が Wayland から消滅、`GET /api/outputs` からも消滅し、再 enable の `Apply` が `succeeded`、head の `enabled` が 1 へ戻り、`wl_output` global と `/api/outputs` の出力が復活した (出力の並びも disable 前と同一)。connector は disable 後も `connected` のまま (kernel 側の停止は connector 状態ではなく `CRTC_ID`/`ACTIVE` で表現される) で、compositor は生存しもう一方の画面も描画し続けた。opt-in 無し起動でも disable の `Apply` は `failed` で、出力は disable されず両画面とも `connected` のまま (software fallback / 誤った success にしない) を確認。**目視確認 (2026-12-05, ユーザー実施)**: `scripts/device-verify/disable-manual.sh` (disable 状態を20秒保持してから再 enable する目視用スクリプト) で **内蔵 eDP (head index 0) と外付け HDMI (head index 1) の両方** を対象にdisable し、判定 **A (対象画面が消灯)** を確認した (映像信号を失ったため monitor が消灯し、再 enable で復帰。両出力とも他画面の描画停止・復帰後のBAR/DOCK/窓のずれは無し) |
| D-3 | 実 monitor transform | 実装済 (opt-in / 実機客観計測・目視確認とも完了) | `wlr-output-management-v1` の transform 変更要求は backend 固有処理が必要なため、`state.pending_output_transforms` へ queue して backend が処理する (D-1/D-2 と同じ deferred パターン)。`Test` は適用可否の検査のみで `succeeded`、`Apply` は backend が実commit完了まで保留し、成功で `succeeded`、失敗/timeout (5秒 `OUTPUT_TRANSFORM_TIMEOUT`) で `failed`＋状態復元。headless/winit は software 相当 (出力の transform state を書き換えるだけ) で常に成功、DRM は **opt-in** (`MISTY_DRM_HARDWARE_TRANSFORM=1`) のときだけ成功し、opt-in なしは `failed` (誤った success を返さない)。**座標系モデル**: `wl_output.transform` = monitor transform、Wayland logical space は post-transform (`outputs::logical_size` / `Space::output_geometry` / `xdg_output.logical_size`)、scene (窓・layer・cursor) は display space、**overlay DOM は source space (mode.size) のまま**焼き、描画時に transform する (`outputs::overlay_physical_size` / `inverse_transform_local_point` / `transform_overlay_rect`)。**hardware rotation 機構**: 本機 i915 に CRTC `__ROTATION` は無く、connector の `panel orientation` は immutable なので、primary plane の `rotation` property を使う。180度だけ plane rotation (fb 寸法が mode と一致する)、90/270度は renderer (software) 側の回転。**primary plane が `rotation` property を持たない場合は 180度も renderer 側へ落とす** (kernel は rotation を無視して commit するだけなので、そのままでは「回転しないのに `succeeded`」という誤った success になる。capability check は `plane_supports_rotation` / `hardware_rotation_for` で、回帰テストは `src/backend_drm.rs` の `hardware_rotation_is_limited_to_180_degrees_with_plane_support`)。connector の `panel orientation` は enum **名前**で対応付け (Normal/Upside Down/Left Side Up/Right Side Up → Normal/_180/_90/_270。kernel enum 値順の変化に耐える)、property が無ければ None (→Normal)。**回転出力では HW cursor plane が画像を回転しない**ため、カーソルを scene へ焼く (`CursorCompositing::Scene`)。mode/toggle との併用は kernel commit の境界が衝突するため拒否、disable 済み出力の transform 変更も拒否。回帰テストは `src/output_management.rs` の unit 7件 (backend へ委譲 / opt-in 無しで拒否 / 変更なしは要求なし / mode 併用を拒否 / toggle 併用を拒否 / disabled 出力で拒否)、`src/outputs.rs` の `display_physical_size_swaps_dimensions_for_quarter_turns`、`src/render.rs` の `texture_at_dest_swaps_dimensions_for_quarter_turn_transforms` / `drm_cursor_is_baked_into_the_scene_for_rotated_outputs`、`tests/e2e.sh` の `transform change updates the head transform` / `transform restore keeps the output size` (headless)。実機客観計測は `scripts/device-verify/transform-check.sh`。**実機客観計測 (2026-12-06, 2画面 DRM / eDP=0,0 1920x1080 + HDMI=1920,0 1920x1080)**: opt-in 付きの起動で eDP/HDMI の両出力 × 90/180/270度 の全6組み合わせで判定10項目がすべて PASS (Test/Apply が `succeeded`、head の transform が新しい値へ更新、90/270度では出力の logical size が post-transform (1080x1920) へ変わる、180度では 1920x1080 のまま、元の transform へ復元でき、復元後にサイズが元へ戻る)。connector の `panel orientation` は `Normal` だった。opt-in 無しの起動では transform 変更の Test/Apply がともに `failed` になり、head の transform も出力サイズも変わらないことを確認 (software fallback)。primary plane は `rotation` property を保持しているため 180度は hardware plane rotation が使われる (capability warning は出ない)。**目視確認 (2026-12-06, ユーザー実施)**: `scripts/device-verify/transform-manual.sh` で eDP / HDMI の両出力 × 90度 を確認し、画面全体の回転、BAR/DOCK/窓が画面外へ出ないこと、overlay の赤枠が出力外へ出ないこと、ポインタの向きが反転しないこと、IME キャレットが入力位置と一致すること、復元後に元の向き・配置へ戻ることを確認 (判定 A: 正常)。 |
| D-4 | session-lock secure recovery | **実装済** (自動検証完了 / 実機客観計測完了 / **実機目視完了** 2026-12-12) | **protocol 前提**: 当リポジトリの `ext-session-lock-v1` (wayland-protocols 0.32.13) に `authenticate` request は存在しない。認証は **client 責務** であり、成功の合図は `unlock_and_destroy` のみ。Compositor は「Compositors may allow a new client to create an ext_session_lock_v1 object and take responsibility for unlocking the session」を compositor policy として許可し、**takeover (引き継ぎ)** 方式を実装した。**takeover 条件**: 现任 owner が死亡し (`owner_dead`)、かつ recovery client が別 allowlist `MISTY_SESSION_LOCK_RECOVERY_CLIENTS` に含まれる場合のみ許可。owner 生存中の二重 lock は `finished` で拒否。allowlist 未設定は空＝誰も引き継げない (**fail-closed**)。**owner モデル**: `LockOwner { Primary, Recovery }` ＋ `owner_generation` (monotonic) ＋ `owner_dead`。`LockPhase` に `RecoveryPending` を追加 (session は locked のまま通常contentは黒、入力隔離維持、saved_input は元の lock 時の値を保持し最終 unlock で復元)。**失敗時**: recovery 引き継ぎの失敗 (deadline 超過・切断) は session を **locked のまま** 維持 (unlock しない)。`abort_recovery` は owner を Primary/死亡扱いに戻し再試行を許す。**stale primary 防护**: `lock_resource` identity 一致 (`is_active_lock`) で現在 owner 以外の `unlock_and_destroy` は `invalid_unlock`。**vendored smithay 改変**: `SessionLocker` に要求 `Client` を持たせ `client()` で参照可能に (takeover 認可用)。Misty は manager dispatch のみ委譲、lock/lock-surface dispatch は自前実装のまま。**recovery UI は client 側** (lock surface に SHM で描画。compositor の overlay/DOM pipeline は lock 中 bypass されるため再利用不可)。認証は client 責務 → token を **定数時間比較** (`MISTY_RECOVERY_TOKEN` / `MISTY_RECOVERY_TOKEN_FILE`、既定 `~/.config/misty/recovery.token`)。**PAM は production 側の課題として docs に明記**。**text 描画**: `ab_glyph` (dev-dependency) ＋ `fc-match` でシステムフォント探索、`tiny-skia` は不使用 (自前 Canvas で矩形/円/文字描画)。回帰テストは `src/session_lock.rs` の unit 5件 (`recovery_client_disconnect_aborts_recovery_but_keeps_locked` / `recovery_takeover_requires_dead_owner` / `lock_admission_allows_recovery_only_for_authorized_dead_owner` / `begin_recovery_keeps_session_locked_and_bumps_generation` / `recovery_owner_is_reported_in_stats`)、`examples/fake-session-lock-recovery.rs` の unit 9件 (keymap fd を先頭から読む: `keymap_fd_is_read_from_the_beginning_even_after_another_reader` / `keymap_fd_read_returns_the_whole_content`、特殊キーを文字として数えない: `special_keys_are_not_counted_as_characters` / `backspace_removes_the_last_character` / `special_keycodes_resolve_to_actions_not_characters` (実 keymap を経て wl_keyboard の keycode が文字ではなく操作へ解決されることを検証) / `key_events_are_applied_as_actions` (key event → バッファ の経路全体を検証) / `evdev_keycodes_are_offset_by_eight_to_xkb_keycodes` (**evdev→xkb の +8 変換**を実 US keymap で検証) / `modifier_keys_are_held_and_not_counted_as_characters` (**修飾キーを保持**して Shift+letter を大文字として解決) / `uppercase_characters_are_typed_correctly` (大文字を含む文字列が入力どおりに積まれること))、`examples/fake-ime.rs` の unit 2件 (`us_layout_keycodes_match_linux_evdev_codes` (**evdev keycode は QWERTY 順**。アルファベット順と取り違えると別のキーになる) / `typed_characters_round_trip_through_the_xkb_keymap` (送った evdev keycode が受け取る側の keymap で同じ文字へ戻る))、`tests/e2e.sh` の `P0 session-lock recovery` 7項目 (headless: 死亡ownerの引き継ぎ可 → recovery client が owner を引き継ぎ (owner=recovery / generation≥1) → recovery client 切断後も locked 維持 → 誤token で locked 維持 → 正token で unlock ＋ `session_lock_owner=="none"` → **対話モードでkeyboard keymapを受信** (`keymap=true`) → **virtual keyboard (`zwp_virtual_keyboard_v1`) で token を実 key event として入力して unlock** (token は **大文字を含む** `Correct-Recovery-Token`。token+大文字1文字を入力 → Backspace で余分な1文字を削除 → Enter で認証成功))。client 実装は `examples/fake-session-lock-recovery.rs` (`MISTY_RECOVERY_SCRIPT=unlock`/`wrong`/`hold`、状態ファイル `MISTY_RECOVERY_STATE`)。**注意**: `unlock_and_destroy` の直後に client が exit する場合は protocol 規定どおり `wl_display.sync` (roundtrip) で server が request を処理した事を確認してから切断する (flush だけだと server が切断を先に処理して locked のまま残る)。**対話モードの2つのバグを修正**: (1) `wl_keyboard` は global ではないので `wl_seat.get_keyboard` 経由で取得する (globalとしてbindしても keymap は来ない = token入力を解釈できない)。(2) keymap fd は SCM_RIGHTS で受け取った **sender と同じ open file description** を共有するため file offset も共有される。先に別のclientがkeymapを読んで(offsetが末尾)ると **空** になるので、0 へ seek してから event の `size` バイトだけ読む (mmap と同じ扱い)。lock 中は合成入力 (`/api/input`) が意図的にdropされるため、token 入力そのものは **実キーボード** による目視確認に委ねる。**`wl_keyboard.key` は evdev keycode** (xkb keycode ではない。protocol は「xkb keycode を得るには key event の keycode に 8 を足す」と明記。compositor も evdev で送る)。recovery client は **+8** して keymap へ解決する。+8 を忘れると Backspace が `5` キー、Enter が `t` キーへ解決され、**文字として数えられる** (token も全部化ける。入力欄が ● でマスクされるため気付きにくい)。**修飾キー (Shift 等) は press で保持し release で離す**: press ごとに押して離すと `xkb_state` の修飾状態も解除済みのため、Shift+letter が小文字のままになる (token に大文字が含まれると認証できない)。修飾キー自体は文字として数えない。**実機目視では(token に大文字がある)** 入力欄の ● の数と `typed=` がずれないことを確認する。**入力バッファには token の実文字だけが入る**: `Enter`/`Backspace`/`Esc` は文字ではなく操作なので文字数に数えない (状態ファイルの `typed=` は実文字数)。`Backspace` は直前の1文字を削除する (削除しないと typo を修正できず文字数も合わなくなる)。token 不一致時は `Authentication failed` が出て入力欄はクリアされる。**実機客観計測 (2026-12-07, 2画面 DRM / eDP=0,0 1920x1080 + HDMI=1920,0 1920x1080)**: `scripts/device-verify/session-lock-recovery-check.sh` の判定6項目すべて PASS — primary owner で lock (`session_lock_owner=primary`)、owner 死亡後も `session_locked=true` を保ったまま `session_lock_recovery_available=true`、recovery client が `session_lock_owner=recovery` / `session_lock_owner_generation=3` / `session_lock_recovery_available=false` へ引き継ぎ、recovery client 切断後も `session_locked=true` のまま `session_lock_recovery_available=true` へ復帰、正しいtokenで `session_locked=false` / `session_lock_owner=none` へ復帰、誤tokenは `status=rejected` で `session_locked=true` のまま維持。**実機目視確認 (2026-12-12, 2画面 DRM / eDP=0,0 1920x1080 + HDMI=1920,0 1920x1080)**: `nix develop --command bash scripts/device-verify/session-lock-recovery-manual.sh` (1コマンドで3ステップを自動進行し、ユーザーの操作は「実キーボードで token を打って Enter」だけ) により **A/B/C の3点すべて PASS** — **両出力に recovery UI が出る** / **入力欄に ● (masked dot) が増える** / **Enter で通常画面へ戻る**。|
| D-5 | XWayland HiDPI scaling | **実装済** (自動検証完了 / **実機客観計測完了** 2026-12-13 / 実機目視完了 2026-12-13 (scale=2 で X11 window は logical×2 client space に描画され、以前の「左上1/4に縮小・文字小さく」は発生せず window 内容は正しい倍率で画面全体に拡大表示されることを確認)) | **採用モデル**: mutter MR 3567 と同じ **Model B** — X11 client space = **logical × scale**。client scale は mutter と同じく `ceil(max 出力scale)` (最低1)。**実装**: vendored smithay の `XWayland::spawn` に `args` と `client_scale` を追加し、`insert_client` **前**に `CompositorClientState::set_client_scale` を適用 (per-client scale が `wl_output`/`xdg_output` の座標変換と X11Wm の X px⇔logical 変換へ効くため)。Misty 側は `src/xwayland.rs` に `HidpiMode` (`MISTY_XWAYLAND_HIDPI` = `auto`/`on`/`off`、既定 auto)、`xwayland_client_scale` / `effective_client_scale` / `xwayland_dpi` を追加。`auto`/`on` は scale>1 のときだけ有効 (scale 1 は従来と完全に不変)、`off` は常に client scale 1。**DPI**: Xwayland の `-dpi` に `96 × client_scale` を渡す (Xwayland は `mmWidth = width_px * 25.4 / dpi` で物理サイズを算出するため、client space が physical px なら DPI も倍にしないと物理サイズが矛盾する)。**XSettings**: GNOME の gsd-xsettings と同じ3点セットを送出する — `Xft/DPI` = **スケール済み** DPI (`96 × client_scale`, 1024分の1dpi単位)、`Gdk/UnscaledDPI` = **基準** DPI (96, 1024分の1dpi単位)、`Gdk/WindowScalingFactor` = GTK3 の描画倍率 (`client_scale`)。GTK3 は `Gdk/UnscaledDPI` (あれば `Xft/DPI` より優先) と `Gdk/WindowScalingFactor` を掛け合わせて実効DPIを決めるため、`Gdk/UnscaledDPI` をスケール済みの値にすると **二重スケール (2x × 2x = 4x)** になる。`Xft.dpi` (ドット) は XSettings の名前としては使われない (libXft が読むのは X *resource* 名で `Xft/DPI` ではない) ので XSettings には送らない。libXft は X resource が無ければ X server の DPI (`-dpi` = `96 × client_scale`) を使うため、同じ値が効く (vendored smithay の XSettings 名検証は spec 準拠で `/` を許可)。**runtime 変更**: `wlr-output-management-v1` の scale 変更 (`apply_logical_configuration` / `apply_configuration`) から `sync_client_scale` を呼び、per-client scale を Live 更新 → 既存X11窓を論理サイズ不変で再 configure → XSettings を更新 → `change_current_state(None,None,None,None)` で logical size を再 publish。**観測 API**: `/api/xwayland` に `hidpi` / `clientScale` / `dpi` を追加。**回帰テスト**: `src/xwayland.rs` の unit 15件 (`HidpiMode::parse` 各種 / `xwayland_client_scale` / `effective_client_scale` / `xwayland_dpi` / `xwayland_window_scale_factor` / `xwayland_xsettings`)、`tests/e2e.sh` の "xwayland hidpi scaling" 7件 (scale=1 で 1920x1080+DPI 96、scale=2 で 1920x1080+DPI 192、runtime scale 変更で XSettings 追従、`Gdk/UnscaledDPI`=96 で GTK3 二重スケールなし、`off` で client scale 1)。**プローブ**: `scripts/x11-hidpi-probe.py` (X11 core protocol 直叩きで screen px/mm/DPI と XSettings を JSON 出力。`xprop`/`xdpyinfo` 非依存)。**実機客観計測** (2026-12-13): `scripts/device-verify/xwayland-hidpi-check.sh` で **9判定 ALL PASS** — API の hidpi/clientScale/dpi、X11 screen px が「全出力のlogical bbox × clientScale」と一致 (実機は eDP+HDMI の2出力なので 3840x1080)、mm 由来DPI、XSettings 3点、runtime scale 変更 (eDP 1→2) で `Xft/DPI`=192 ＋ screen px 追従、scale 復元と DPI 復帰まで確認。**制限**: Xwayland の server DPI (`-dpi`) は spawn 時固定のため、runtime の scale 変更では X11 screen の **mm 由来DPI** は追従しない (mm は pixel に追随するため)。DPI を見る libXft / GTK3 は XSettings 経由なので追従する。起動時から scale>1 なら `-dpi 96×scale` が渡るため mm 由来DPI も正しい。**実機目視**: `scripts/device-verify/xwayland-hidpi-manual.sh` (1コマンド / 画面を見て Enter の2回) |
| D-6 | 実機入力検証 (F1–F4) | **完了 (2026-12-20)** | 2026-12-20 追加: IV-1/IV-2 を `scripts/device-verify/uinput-absolute-check.sh` で **PASS=2/0** (2 台の absolute device 検出 + connector 関連付け + absolute pointer 座標一致)、IV-3 を `uinput-constraint-check.sh` で **PASS=4/0** (locked/confined の absolute 抑止・relative 維持・release 復帰)。`uinput_emit.py` の ioctl 修正、pointer mode、`FAKE_POINTER_CONSTRAINTS_REGION` 対応も追加。詳細は [input-verification.md](input-verification.md)。2026-12-18 以前の記録: IV-4 (client DnD) / IV-7 (IME popup) を headless protocol E2E 化、`scripts/input-devices.sh` で実機 10 device の connector/absolute を確認、IME/HDMI unplug-replug は検証済 |
| D-7 | 複数 monitor 運用モデル | 実装済 (実機確認待ち) | per-output overlay source policy は hotplug 保持で実装済。**layout 出力別ポリシー**: `Misty.configure({layout:{per_output:{"eDP":{preset:"columns",gap:8},"HDMI-A-1":{preset:"stack"}}}})` で出力ごとに layout preset/gap/margin を上書き可能。**窓装飾出力別ポリシー**: `Misty.configure({window:{per_output:{"eDP":{margin:8,titlebar:true},"HDMI-A-1":{titlebar:false}}}})` で出力ごとに margin/titlebar を上書き可能 (`MistyState::window_config_for(output)` で解決、render.rs と layout.rs で使用)。未指定の出力はグローバル値 |
| D-8 | idle inhibit | 実装済 (実機確認待ち) | IdleInhibitHandler は実装済み (zwrp_idle_inhibit-v1)。`/api/state` に `idleInhibited` を追加。`Misty.idleInhibited()` JS API を追加。idle inhibit 要求中に `systemd-inhibit --what=idle:sleep --mode=block` でシステムの idle/suspend を抑制 (PID は `state.idle_inhibit_pid` に保持、kill で解除)。DRM backend の DPMS off 条件に `inhibitors.is_empty()` を追加し、idle inhibit 中は画面を消さない。handlers.rs の inhibit/uninhibit から logind 連携を呼び出し |
| E-1 | 統合 scene model | E-1a / E-1b / E-1c 完了 | scene registry を `(出力, SceneSlot)` へ一般化し、overlay scene・layer scene・窓装飾 scene・タイル scene を同一のDOM/入力/IME契約で扱う。global focus はregistry全体で1つのまま |
| E-1a | 出力別 layer scene (bar/panel) | 実装済 (実機客観計測済 / 実機目視完了 2026-12-13) | `Misty.setLayer` / `Misty.setLayerFor` で anchor 4方向・per-output 指定・z-order・input可否を指定。layer scene は overlay より背面 (`background → window → layer → overlay`)。source policy はdetachで消さずreplugで再適用。`/api/state` の `layerSources` と `uiScenes[].layer` で観測。実機計測 (2026-12-01): global layer への DOM 反映は両出力で同一 (126px, bbox `(1805,14)-(1903,24)`)、`output` 指定は対象出力のみ変化 (95px, `(1841,...)`)、復元成功。layer scene への DOM 指定 (`layer` payload) は `a8a6d96` で修正済み。実機目視 (2026-12-13): global layer は両出力に同一表示、output 指定は対象出力のみ変化し他出力は不変、復元で元に戻ることを確認 |
| E-1b | window decoration scene | 実装済 (実機客観計測済 / 実機目視完了 2026-12-13) | `__misty_on_decoration(win)` が窓ごとに `{html,inset,input}` を返し、`SceneSlot::Decoration` scene として生成。装飾は窓より背面 (`background → decoration → window → layer → overlay`)、viewport は「窓 + inset*2」(inset は logical px、0〜256 clamp)。装飾を持つ窓は server-side の dim/titlebar/border を無効化 (shadow は server-side が残る)。`input` 既定 false (client へ素通し)、true のときだけ pointer routing へ参加し、窓本体 (client 所有領域) は除外。focus/hover/title/レイアウト変化で `decoration_dirty` を立て再解決。窓を閉じると scene (DOM/texture/focus/hover) も破棄。`Misty.dom.request({..., decoration: winId})` と `Misty.timeline({tracks:[{decoration: winId}]})` で装飾 scene を直接操作可能。`/api/state` の `uiScenes[].decoration` と `decorations[]` で観測。document 差し替えは `redraw_dirty` を立て (layer scene と同じ扱い)、装飾テクスチャの再importは damage 矩形として明示するため DRM の部分更新でも古い frame が残らない。ring を窓へ密着させるには CSS `inset` を `inset - border幅` にする (`inset:32` + `border:8px` なら `inset:24px`)。2窓の装飾が重ならないよう layout の `gap` は `inset*2` 以上、`margin` は `inset` 以上にする。実機計測 (2026-12-01): ring 内端 = 窓縁 (隙間 0)、ring 外端どうしに 80px の背景帯 (重なりなし)、装飾 DOM は窓ごとに双方向に独立 (差し替え対象窓だけ変化、他窓は 0px、復元も完全一致)、viewport = 窓 + inset*2。**クリック/hover は合成入力で自動判定可能 (2026-12-02)**: `scripts/device-verify/click-check.sh` が6項目 (装飾 BTN クリックで `deco clicks` 増加 / `input:false` で不変 / 装飾 BTN で窓が blur されない / `input:false` で background click として blur する / BAR BTN のアクセント反転 / hover で緑 ring) を判定。`hovered` は `Misty.windows()` / `GET /api/windows` から観測でき、合成 pointer-motion でも実入力と同じ条件で更新される (`forward` は client へ流すかのみ制御)。実機目視 (2026-12-13): 窓ごとに独立した装飾 DOM が反映され、窓を閉じると装飾 scene も破棄されることを確認 |
| E-1c | カスタムタイル (Atlas) | 実装済 (実機客観計測済 / 実機目視完了 2026-12-13) | Rust側 `src/tile.rs` に `TileSpec` / `TileRect` / `TileState` を実装。**出力内の任意矩形** に置く HTML scene で、矩形は出力local **logical px** (layerの厚み、装飾のinsetと同じ単位)、物理px変換は出力scale。`Misty.setTile(id, spec)` / `Misty.setTileFor(output, id, spec)` で global / 出力専用を定義 (専用はglobalを上書き、解除でglobalへ戻る)。`spec` は `{html, rect:{x,y,w,h}, input, z}` で、`input` 既定 **false** (タイルは背景に徹して窓のクリックを奪わない)、`z` はタイル同士の前後。描画順は `background → tile → decoration → window → layer → overlay` (**窓より背面**。矩形内に窓があれば窓に隠れない余白だけvisible、空タイルなら矩形全体がvisible)、入力順は `overlay → layer → tile → decoration`。出力から1画面以上外れたタイルはculling (marksと同じ挙動)。上限は出力ごとに16タイル / 矩形 16384 logical px。source policy はdetachで消さずreplugで再適用 (layer/通知と同じ持ち方)。`Misty.dom.request({..., tile: "..."})` と `Misty.timeline({tracks:[{tile:"..."}]})` でタイル scene を直接操作可能。HTTP は `POST /api/tile` (`{id,spec}`) / `POST /api/tile-for` (`{output,id,spec}`) / `GET /api/tiles`。`/api/state` の `tileSources` (`global`/`perOutput`/`outputs`) と `uiScenes[].tile` で観測。Atlas テンプレート (`Misty-Ecosystem/misty-ui/templates/atlas/lib/menu.js`) は `updateBar()` で各タイルの矩形から `Misty.setTileFor(出力, "tile:<i>", {...})` を呼び、タイル主要内容 (番号バッジ) を tile scene として描画する (Marks による既存のクリック経路 `mark` → `tile:<i>` 選択は維持)。回帰テストは `src/tile.rs` の unit 10件、`src/ui/scene.rs` の `tile_scenes_are_independent_per_output_and_tile` / `tile_scene_without_input_does_not_receive_pointer` / `tile_scene_with_input_receives_pointer_before_decoration` / `outputs_for_tile_lists_every_output_that_has_the_tile` / `sync_outputs_removes_tile_scenes_with_the_output` / `tile_needs_render_tracks_the_tile_texture_state` (タイルのテクスチャ変更時にscene cacheを再構築して古いテクスチャを防ぐ)、`src/pixel_tests.rs` の `tile_scene_renders_html_in_its_own_rect` (golden) / `tile_rect_uses_output_local_logical_pixels`、`tests/e2e.sh` の `custom tile scenes (E-1c, headless)` 9項目 (global/per-output分離・viewport・source policy・`/api/tiles`・入力非奪取・DOM指定・未知id no-op・削除でscene破棄) と `misty-ui/tests/e2e.sh` の `atlas tiles` の Atlas 統合 2項目 (tile scene生成・viewport一致)。**実機客観計測 (2026-12-02, 2画面 DRM)**: `scripts/device-verify/tile-check.sh` の7判定すべて PASS (global タイルは両出力で指定矩形の bbox と一致 / per-output は eDP のみで HDMI には 0px / 窓の周囲の帯にはタイル色があり窓の本体には 0px (窓より背面) / DOM 変更はタイル矩形内だけ変化し overlay は 0px / 合成クリック後も tile scene は focused でない / 削除で scene と `GET /api/tiles` から消える / 不透明 overlay 下ではタイル色が出ない) |
| E-2 | 画像・SVG アセット | 実装済 | `<img src>` / `background-image` / `/ui/` アセットローダを実装。読み込みバイトはプロセス共有LRUキャッシュ (1ファイル8MiB・全体32MiB・128エントリ)、decode済み画像はscene-local cache。ヘッダ寸法で16Mpxを超える画像は拒否。壊れた画像ではsceneが落ちない (`/api/state` の `uiScenes[].images` と `assetCache` で観測) |
| E-3 | テーマ / CSS 変数 | 実装済 (実機客観計測済 / 目視は残) | Rust側 `src/theme.rs` に `Theme` / `ThemeState` を実装。共有テーマ (global) と出力別 patch (`perOutput`) を保持し、**出力別 patch は global への相対差分** として保存するため global を変えても追従する。patch は差分適用で、色は `#rgb`/`#rgba`/`#rrggbb`/`#rrggbbaa` と許可キーワードのみ (CSS injection attempt を含む **1項目でも不正なら patch 全体を拒否** してテーマは前の状態のまま = atomic)、フォント宣言も安全文字のみ許可。`Theme::css_variables()` が `<style>html{--misty-*}</style>` を返し、各出力のscene document 先頭に注入する (scene は出力ごとに独立documentなので per-output がそのまま効く)。JS API は `Misty.setTheme(patch)` / `Misty.setThemeFor(output, patch)` と `Misty.theme.set` / `Misty.theme.setFor` (空patchで解除)、`Misty.theme.get()` は `{global,perOutput}`、`Misty.theme.on("changed", cb)` は `theme-changed` イベントを購読。HTTP は `POST /api/theme` (patch本体) / `POST /api/theme-for` (`{output,theme}`)、`GET /api/theme`、`GET /api/state` の `theme` (`{global,perOutput,effective}`)。`Misty.configure({theme:{...}})` も対応。回帰テストは `src/theme.rs` の unit 11件、`src/pixel_tests.rs` の `theme_custom_properties_resolve_in_a_scene` / `theme_change_rebuilds_the_document_and_updates_the_pixels` (var() 解決と document 再構築)、`src/ui/scene.rs` の `per_output_theme_css_survives_a_global_theme_change` / `theme_css_for_output_name_touches_only_that_output` (global 変更で per-output の scene CSS を上書きしない)、`tests/e2e.sh` の `theme (E-3)` 7項目 (API公開/global set/per-output限定/相対追従/不正色拒否/changeイベント/空patch解除)。実機客観計測は `scripts/device-verify/theme-check.sh` / `theme-chip.py` (BAR 左端の `#theme-chip` が `var(--misty-accent)` を使う): 2026-12-02 の実機 (2画面 DRM) で7判定すべて PASS (global=#ff8a3d → 両出力 `255,138,61`、eDP だけ `#00ff88` → eDP `0,255,136` / HDMI `255,138,61`、global を `#0000ff` に変えても eDP は `0,255,136` のまま、`accent:"red;} body{display:none}"` は `theme rejected` で拒否され両出力とも不変、空 patch で eDP が `0,0,255` へ復帰) |
| E-4 | アニメーション拡張 | 実装済 (実機確認待ち) | Rust側 `src/timeline.rs` に timeline / frame budget / 動的品質を実装。`Misty.timeline({tracks})` は overlay scene・layer scene・別出力のscene群を横断でき、完了は `timeline-done` イベント＋Promise解決で通知。`Misty.cancelTimeline(id)` で中断。easingはRust側 `Easing` enumへ一括管理 (12種、既定 `cubic-out`、未知は `cubic-out`)。`animations.frameBudget` (1〜100ms、既定8ms) 超過分は次回フレームへ回し `overruns` として観測。アニメーション中はshadow簡略化 (`quality: reduced`)。`animations.reduceMotion` と `MISTY_REDUCE_MOTION=1` (設定より優先) 有効時は最終値を即時適用して完了扱い。統計は `Misty.animationState()` / `/api/state` の `animation` / `/api/stats/frame` の `animation` で観測 |
| E-5 | 通知 / OSD | 削除済み (2026-12-16) | コアから `src/notification.rs`、通知 API (`Misty.notify` 等・`/api/notify*`・`/api/notifications`・`/api/notification-zone`)、通知 scene slot、通知ゾーン表示、通知 golden を削除。通知 UI・キューは外部 notifier と汎用の overlay / layer 能力へ移行する。回帰テストは `default_overlay_has_no_clock_bar_or_window_count`、`missing_explicit_config_boots_rust_fallback_without_bundled_ux`、`tests/e2e.sh` の通知 API 廃止・`configure.notifications` 400 検証 |
| E-6 | 入力表現 | 一部 | 疑似ジェスチャ API は存在。実 absolute/gesture 未検証 |
| E-7 | クリップボード/選択 | 一部 | data-control は対応済 (allowlist 必須) |
| E-8 | アクセシビリティ | **実装済 (2026-12-18)** | reducedMotion、キーボード操作 (Tab/Shift+Tab focus 巡回、focus 中 `data-misty` コントロールの Enter/Space 活性化 → `__misty_on_element` click)、AccessKit semantics の focus 要素公開 (`/api/state` `uiScenes[].focusedSemantics`: role/label/description/disabled)、**`GET /api/accessibility` で全 scene の AccessKit semantics tree (focus + nodes: id/role/label/description/disabled/hidden/children) を read-only 公開**、**高コントラスト設定 (`Misty.configure({accessibility:{highContrast}})` / `MISTY_HIGH_CONTRAST=1` / `/api/state.accessibility.highContrast`)** を実装。高コントラスト時は `--misty-high-contrast:1` と最大コントラストのテーマ CSS 変数を注入 (`src/state.rs::accessibility_css`、`pixel_tests` の `accessibility_high_contrast_css_overrides_theme_variables`)。回帰テスト: `src/ui/blitz.rs` の Tab/Shift+Tab、focus semantics、focused activation、`src/config.rs` の schema、`tests/e2e.sh` の keyboard activation / `/api/accessibility` / highContrast configure |
| E-9 | 外部 browser content | **分離済** (2026-12-16) | コアの `external_client.rs` / `/api/state` の `externalClient` を削除し、汎用 window rule の `output` / `fullscreen` / `consumeCloseKeys` と `POST /api/rules`（追記）/ `DELETE /api/rules`（解除）へ置換。browser の起動・監督・自動再起動・dashboard は `../Misty-Ecosystem/misty-web`（`host/misty_web_host.py`, `dashboard/`, `bridge/misty-bridge.js`, 実機確認 `scripts/device-verify/misty-web-host-check.sh`）へ移行。設定 JS のルールは `POST /api/rules` で上書きされない |
| E-10 | 観測 HUD 拡張 | 一部 | inspect HUD / `/api/state` / `/api/errors` は存在 |
| E-11 | カーソルの画面外防止 | 実装済 (実機客観計測済 / 目視は残) | ポインタを出力layoutの **union** (全出力矩形の和集合) の内側に収める (`src/outputs.rs` の `layout_rects()` / `confine_to_layout()` / `confine_pointer()`)。いずれかの出力矩形内ならそのまま (隣接出力の **境界は横断できる**)、外側なら最も近い出力の縁で止まる (**上下と外周はブロック**)、出力が1つも無ければ位置不変。実入力 (absolute/relative)、session-lock 中の motion、合成入力 (`/api/input`) の全経路へ適用。protocol拘束 (`zwp_pointer_constraints_v1` の locked/confined) が有効なときは protocol 側の拘束を優先して丸めない。`GET /api/state` の `pointer` (`{x,y}`) で観測。回帰テストは `src/outputs.rs` の unit 6件 (矩形内/境界横断/上下ブロック/外周ブロック/隙間/出力0件) と `tests/e2e.sh` の `multi-output` 7項目 (2出力 800x600 で上下・外周ブロックと境界横断)。実機客観計測は `scripts/device-verify/cursor-check.sh`: 2026-12-03 の実機 (2画面 DRM / eDP=0,0 1920x1080 + HDMI=1920,0 1920x1080) で全判定 PASS (上下は y=0 / y=1079 で停止、外周は x=0 / x=3839 で停止、境界 x=1920 は横断可) |
| R-1 | dirty 領域再描画 (overlay) | **実装済 (2026-12-18)** | `OutputOverlay` が前回 pixmap を保持し `pixel_diff_bbox` で差分 bbox を算出。`update_output_overlay` はピクセル不変の periodic/dirty 再描画で texture 再 import を行わず、キャッシュ済みテクスチャを再利用する (idle 再描画抑制)。変化時は DRM フレームの damage に差分矩形だけを追加 (`Prepared.overlay_damage`)。回帰 unit: `pixel_diff_and_occlusion_tests` (`pixel_diff_bbox_reports_identical_and_changed_regions` / `unchanged_overlay_frames_do_not_require_texture_reimport`)。実機 `api/stats/frame` で `overlay_renders` / `damage_area` を観測可能 |
| R-2 | GPU renderer migration | **判断: 保留 (2026-12-18)** | R-1/R-6 実装後の実機 DRM (`scripts/drm-smoke.sh`) で `last_frame_ms=1.54`、`overlay_renders=2`、`overlay_animating=false` を確認。CPU renderer の frame 時間は既に 8ms 目安を大きく下回るため、GPU migration の着手は急がない。CPU 版 (release 1080p 約 1.8ms/frame) を維持し、GPU が必要になる機能 (direct scanout 等) の着手時に再判断する |
| R-3 | explicit-sync | 未着手 | dmabuf v4 feedback は実装済 |
| R-4 | direct scanout | 未着手 | |
| R-5 | GPU テキスト | 未着手 | |
| R-6 | occlusion 短絡 | **実装済 (2026-12-18)** | `visible_element_mask` が要素を前面から走査し、不透明 (`alpha>=0.999`) 要素の opaque region が下の要素を完全に覆う場合その要素の描画を省略。`/api/state.accessibility` と独立に `/api/stats/frame.occluded_elements` で観測。部分被覆・半透明は短絡しない。回帰 unit: `visible_element_mask_skips_fully_covered_lower_elements`。実機 DRM smoke で `occluded_elements=0` (単一窓) を確認 |
| R-7 | 描画 damage 規約 (dest-relative) | 実装済 (点滅修正) | Smithay の `RenderElement::draw` / `render_texture_from_to` は **dest原点基準** のdamageを期待する (upstream の `OutputDamageTracker` も `d.loc -= element_geometry.loc` を行う)。DRM backend は window を個別要素ではなく retained scene texture へ焼くため、compositor 自身が `dest_relative_damage()` で出力絶対→dest-relative 変換する。出力をそのまま渡すと GLES の `render_texture_from_to` が `loc` を dest サイズで constrain したあと `size` をクランプし、矩形が幅0へ潰れて要素が1pxも描画されない (部分更新フレームで内容が背景色へ点滅)。回帰テストは `src/render.rs` の `absolute_damage_collapses_the_gles_draw_rect` / `absolute_damage_matches_relative_damage_only_for_full_output_damage`。なお screencopy (`grim`) は frame damage を全画面へ強制するため、スクリーンショットでは pre-fix/post-fix の差分が原理的に出ない。実機計測 (2026-12-01) でも busy client 窓の clear ピクセルは 24 フレーム中 0 件 (上端 strip も 0/24) で、部分更新が起きている状態 (差分 bbox = 時刻テキスト領域のみ) でも背景色が透けていないことを確認した。実判定は部分damage中の目視であり、計測スクリプトは `scripts/device-verify/` に収録済み |
| R-8 | 停止の確実性 (SIGTERM watchdog) | 実装済 (CI e2e フレーク修正) | winit backend は親 Wayland compositor の応答を待って block するため、親が DPMS off になるとメインループが `interrupted()` を確認できず、SIGTERM を処理できないまま動き続ける (CI の e2e が `kill` 後の `wait` で 14分43秒停止待ち→20分タイムアウト)。対策3点: (1) CI の weston に `--idle-time=0` を付けて DPMS off 自体を止める、(2) compositor 側は SIGINT/SIGTERM で猶予10秒の `setitimer` watchdog を起動し、block したままでも `_exit(0)` で必ず終了する、(3) テスト側は `stop_pid` / `wait_pid` で停止待ちを有界化 (上限後は SIGKILL)。回帰テストは `src/main.rs` の `watchdog_force_exits_a_blocked_process` (fork した子で block →
watchdog 発火を検証) と `tests/e2e.sh` の `sigterm: exits within 20s` |
| Q-1 | main.rs 分割 | ほぼ完了 | 残: `MistyState` struct 定義 と protocol global 初期化 |
| Q-2 | DRM 自動 CI | **スパイク実施: hosted runner 不可 (2026-12-18)** | `.github/workflows/drm-spike.yml` を実行 (run 50304340770)。hosted runner は `hyperv_drm` の `/dev/dri/card1` (`root:video`) を持ち `sudo modprobe vkms` で root-only の `card0` を作れるが、runner user は書き込めず `renderD*` も無いため DRM smoke 不成立 (初回は build timeout)。workflow は書き込み可能 card + render node が無ければ SKIP するよう修正。代替は self-hosted 実機 (実機 `drm-smoke.sh` 6/6) または特権 VM/container + vkms + render node。詳細は §10.3 |
| Q-3 | fuzz | **実装済 (2026-12-18) / cargo-fuzz harness は未導入** | `tests/fuzz-corpus/` に config 5 / synthetic input 5 / scene HTML/CSS 3 の回帰 corpus。unit (`fuzz_corpus_config_inputs_never_panic` / `fuzz_corpus_scene_documents_never_panic`) に deterministic byte mutation fuzz (固定 seed で flip/truncate/insert) を追加し、config 検証と Blitz scene render が panic しないことを確認。headless E2E (`== fuzz corpus regression (bridge/config/scene) ==`) で実 bridge 経由の validate/configure/input/overlay とプロセス生存を確認。cargo-fuzz は nightly toolchain が必要なため CI には組み込んでいない (stable の mutation fuzz + corpus で代替) |
| Q-4 | release channel / bisect | **実装済** (2026-12-17) | 手順書 [bisect.md](bisect.md)、`scripts/bisect.sh` (good 既定=最新タグ / bad 既定=HEAD / 終了時 `git bisect reset` で復帰、dirty 拒否、`--self-test` で一時リポジトリ検証)、nightly release build workflow (`.github/workflows/nightly.yml`、default + drm を artifact 7 日保存)、CI/check.sh で `--self-test` 実行 |
| Q-5 | 観測 API 拡張 | 一部 | `/api/state` `/api/stats` `/api/errors` は存在 |
| Q-6 | JS/HTTP API の parity 自動化 | 実装済 (回帰テスト付) | 受理キーの正本を Rust 側の型定義 (`src/schema.rs` の `json_schema!`) に集約し、検証 (`src/config.rs`) はその表 (`KEYS`) だけを参照する。通知 API 削除に伴い `notifications` は受理キーから外れ、HTTP では未知キーとして 400 になる。`configure` / `animations(+zoom)` / `effects` / `layout` / `grid` / `window` / `keyboard` / `input` / `inputPolicy` / `inputCapture` / `windowFlags(+floating)` / `keybinds(+when)` を対象にした。**実際に見つかった drift**: `layout.preset` と `keybinds[].when` は JS では動いていたが HTTP の検証が 400 にしていた (固定済み)。JS 経路 (`Misty.configure` / `setKeybinds` / `setWindowFlags`) は前方互換のため未知キーは無視するが、HTTP と同じ検証を通して **警告ログ** に出す。回帰テストは `src/config.rs` の `every_declared_key_is_accepted_and_unknown_keys_are_rejected` (表駆動: 全キー サンプルの受理・キー単独の受理・未知キーの拒否・サンプルと `KEYS` の一致) / `validate_accepts_keys_the_implementation_already_supported` / `js_section_validation_matches_the_http_section`、`tests/e2e.sh` の `api/configure accepts layout.preset` / `layout.preset applied (columns)` / `JS configure applies layout.preset too` / `api/keybinds accepts when` / `api/configure rejects an unknown key (400)` / `JS configure warns about an unknown key` / `api/config/validate accepts layout.preset` の7項目 |
| A-1 | ブリッジ API 契約固定 | **実装済** (2026-12-17) | `GET /api/version` は `{api, apiVersion, compositor, deprecated}` を返す。`api` は既存クライアント互換のためメジャーのみ (`"1"`)、`apiVersion` は semver (`"1.0.0"`)、`deprecated` は常に配列 (空でもキーを出す)。互換ポリシー (同一メジャー内は追加のみ / 削除は `deprecated` に1マイナー置いてから / 1.0.0 が最初の固定契約)、未知キーの扱い (HTTP 400 / JS 無視＋警告)、安定性ティア (stable / experimental / debug)、認証・エラー形式を [bridge-api.md](bridge-api.md) に固定。回帰テストは `src/js.rs` の `version_json_exposes_a_stable_compatibility_contract` と `tests/e2e.sh` の `version (apiVersion/deprecated contract)` |
| A-2 | 外部 notifier の受け入れ (mako 借用) | **完了 (2026-12-18)** | 実機 eDP 確認済み: mako が eDP (`misty-drm-EmbeddedDisplayPort-1`) に `namespace=notifications` / `layer=top` / `320x64` / anchor top+right の layer surface を作成し、`/api/input` `forward:true` pointer-motion + pointer-button で `/api/layers=[]` (click dismiss) を確認。手順は [external-notifier.md](external-notifier.md) / [device-testing.md](device-testing.md)。(注: `grim -o` は 2026-12-19 再検証で成功)。従来の記録:  通知デーモンは Repository に同梱せず、mako / dunst 等を標準 layer-shell client として動かす。コア修正: (1) wlr-layer-shell の初期 configure を client の initial commit 後に `on_commit` で `arrange()` 後に `send_pending_configure()` で送るよう修正 (以前は `new_layer_surface` の即時 configure が既定サイズ (画面半分) を送っていた)、(2) headless backend が client commit 契機で通常 window / layer の frame callback を返すよう修正 (mako の描画完了・クリック dismiss に必要)、(3) `/api/input` の `forward:true` が pointer-motion に加えて pointer-button も client へ配送。手順書は [external-notifier.md](external-notifier.md)。回帰テストは `examples/fake-layer-shell.rs` と `tests/e2e.sh` の `== wlr-layer-shell client (headless) ==` (configure+buffer commit / frame callback / `/api/layers` anchored geometry / pointer motion / pointer button / click dismiss で layer 削除)。headless + dbus-run-session + notify-send + mako で通知表示・クリック dismiss を確認済み。実機 eDP 表示も確認済み |
| A-3 | 同梱 UX の外部化完了 | **実装済** (2026-12-17) | `templates/standard` / `templates/atlas` / `templates/_shared` を `../Misty-Ecosystem/misty-ui/templates` へ移管し、コア repo から `git rm` した。コアに残るのは雛形 `templates/_template`、探索 (`$MISTY_TEMPLATE_DIR` > `./templates` > `~/.config/misty/templates` > `/usr/share/misty/templates`; 既定名は `standard` のまま実行時解決)、`list_templates_in` / `check_template`、`/api/templates`、`/ui/` 配信のみ。`MISTY_TEMPLATE_DIR` を設定する NixOS module には `templateDir` を追加し `templates` 既定を `[]` に変更、`package.nix` は `_template` のみ同梱して `misty.desktop` から `--template standard` を外した。回帰テストはコア unit の `lists_templates_from_search_roots` / `check_template_validates_a_fixture_config`、コア E2E のフィクスチャ (`alpha`/`beta`) による `/api/templates` と `--check-template` 検証、`misty-ui/tests/e2e.sh` の 73 項目 (standard / atlas) |
| A-4 | D-6 残項目 | **完了 (2026-12-20)** | 2026-12-20: **IV-1/IV-2** `uinput-absolute-check.sh` PASS=2/0、**IV-3** `uinput-constraint-check.sh` PASS=4/0 (実機 DRM + `/dev/uinput`)。従来: **IV-4** `examples/fake-dnd.rs` + E2E 4項目、**IV-7** `examples/fake-ime-popup.rs` + E2E 5項目、**IV-5** 親子 popup E2E、**IV-6** layer-shell multi-output/transform E2E、unit + E2E 固定済み。詳細は [input-verification.md](input-verification.md) |
| A-5 | リリース体裁 | **実装済** (2026-12-17) | `CHANGELOG.md` (v0.1.0、Keep a Changelog 形式) と [getting-started.md](getting-started.md) (ソースから / Nix flake / UX テンプレート / NixOS module / 検証手順) を追加。`--version` は既存実装を E2E (`cli: --version`) で検証。README のクイックスタートからテンプレート非同梱を反映し `nix run` / `nix profile install` 手順を明記。`v0.1.0` タグを付与 |
| X-1 | 外部 notification daemon 連携 | **完了 (2026-12-18)** | mako / dunst を標準 layer-shell client として接続する手順を [external-notifier.md](external-notifier.md) に追加。コアに通知 API/protocol は戻さない。mako を Repository に同梱しない。実機 eDP で mako の通知表示とクリック dismiss を確認済み (A-2 参照) |
| X-2〜X-6 | 外部連携 | 未着手 | optional |

---

## 10. Sprint 1〜3 実施結果 (2026-12-18)

### 10.1 実機検証 (git bundle, `luke@192.168.3.3`, `deployed`)

- bundle を `deployed` に fast-forward 同期 (未追跡 `docs/atlas/`, `samples/`,
  `scripts/dpms-test.sh`, `scripts/partial-test.sh` は保持)。`nix develop --command
  cargo build --locked --release --features drm` 成功。
- ローカル: `cargo test --locked` 517 passed、`--features drm` 536 passed、
  `cargo fmt --check` / `clippy --all-targets` (default + drm) clean。
- 実機 `scripts/drm-smoke.sh` (`MISTY_DRM_DEVICE=/dev/dri/card1`, `MISTY_DRM_NO_SEAT=1`):
  6 passed / 0 failed。eDP + HDMI の 2 出力、`/api/stats/frame` の
  `last_frame_ms=1.54`, `overlay_renders=2`, `occluded_elements=0`,
  `overlay_animating=false` を確認。
- 実機 `scripts/headless-smoke.sh`: 5 passed / 0 failed。
- 実機 `tests/e2e.sh` (weston headless): 446 passed / 0 failed。
- 実機 mako: eDP に通知 layer surface (`notifications` / `top` / `320x64` /
  anchor top+right) を確認し、`forward:true` click で `/api/layers=[]` (dismiss)。
  `grim -o` は 2026-12-19 再検証で PNG/PPM とも成功。
- 実機 uinput: `/dev/uinput` は `root:root 0600`、`sudo` はパスワード必須のため
  `uinput-absolute-check.sh` は SKIP 理由を表示して rc=0。`ydotool` virtual device は
  `absolute=false` で代替不可。

### 10.2 Sprint 1 — 完了

- mako 実機 eDP 確認 (A-2 / X-1) と手順記録。
- IV-4 (`examples/fake-dnd.rs` + E2E 4項目)、IV-7 (`examples/fake-ime-popup.rs` +
  E2E 5項目) を自動化。`/api/ime` に `popup_list` を追加。
- IV-1/IV-2 用 `scripts/device-verify/uinput-absolute-check.sh` / `uinput_emit.py` を追加。
  IV-3 は absolute device 権限待ち。
- 実機テストフローを [device-testing.md](device-testing.md) に固定。

### 10.3 Sprint 2 — 完了 (環境制約を明記)

- E-8: `GET /api/accessibility` (AccessKit semantics tree read-only)、
  `configure.accessibility.highContrast` / `MISTY_HIGH_CONTRAST` / CSS 変数
  (`--misty-high-contrast` 等)、Shift+Tab 回帰テスト、E2E の accessibility /
  high-contrast 検証を追加。
- Q-3: corpus (config 5 / input 5 / scene 3) + deterministic byte mutation fuzz を
  config 検証・Blitz scene render の unit test に追加し、bridge E2E も維持。
  実 cargo-fuzz harness は nightly toolchain と CI job の追加コストが大きく、
  stable の mutation fuzz + corpus で代替した (未導入)。次に本格導入する場合は
  nightly toolchain を devShell/CI に追加し `fuzz/` crate を workspace 外に置く。
- Q-2 スパイク: `.github/workflows/drm-spike.yml` を実行 (run 50304340770)。
  初回は hosted runner に `/dev/dri/card1` (hyperv_drm, `root:video`) が存在し、
  `sudo modprobe vkms` で `root:root` の `/dev/dri/card0` が作られるものの、
  runner user は書き込めず `/dev/dri/renderD*` も無いため DRM smoke を実行できず、
  debug build が 10 分 timeout に達した。workflow を「書き込み可能な card +
  render node が無ければ SKIP」に修正し、結論は **GitHub hosted runner では
  unprivileged のままでは DRM CI 不成立**。代替は self-hosted 実機 (本実機の
  `drm-smoke.sh` 6/6) または特権付き VM/container + vkms + render node。
- アクセシビリティ tree の外部 AT-SPI プロセス接続 (ブリッジ側実装) は
  `/api/accessibility` の read-only 公開を契約として外部側で行う。

### 10.4 Sprint 3 — 完了

- R-1: `pixel_diff_bbox` + `OutputOverlay.last_pixels/last_diff` でピクセル不変時の
  texture 再 import を省略し、変化時は差分 bbox を `overlay_damage` として DRM の
  部分 damage に渡す。`pixel_diff_bbox_reports_identical_and_changed_regions` /
  `unchanged_overlay_frames_do_not_require_texture_reimport` を追加。
- R-6: `visible_element_mask` + `rect_covers` で不透明要素が完全被覆する下要素の
  描画を省略し `stats.occluded_elements` を公開。`visible_element_mask_skips_fully_covered_lower_elements`
  を追加。実機 smoke で `occluded_elements=0` (単一窓) を確認。
- R-2: 実機 DRM の frame 時間 `last_frame_ms=1.54` と idle 描画抑制を確認し、
  CPU renderer の性能が十分であるため GPU migration は **保留** (direct scanout 等
  必要な機能の着手時に再判断)。

### 10.5 残課題

- 外部クライアント互換の P0 (Waybar exclusive zone 修正、互換性マトリクス自動化、
  NixOS Ly session の settings 反映) と `v1.0.0` の版番号更新・タグ付け (§0.7)。
  単一 `Misty-Ecosystem` の公開は行わない。
- Q-3 の本格 cargo-fuzz harness/CI job (optional)。
- Q-2 の self-hosted / privileged DRM CI 化。

### 10.6 追記 — 2026-12-20 実機 uinput 検証

- `/dev/uinput` 権限付与後、`uinput-absolute-check.sh`: **PASS=2 / FAIL=0**。
  2 台の virtual absolute device が `absolute: true` + `connector: "eDP-1"` で検出、
  absolute pointer `(0.75,0.5)` は 1920x1080 出力で `(1438.56, 539.46)` (期待
  `(1440, 540)`) へ写像された。
- `uinput-constraint-check.sh`: **PASS=4 / FAIL=0**。locked / confined の両方で
  absolute motion 抑止・relative delta 維持・unmap/終了後の release 復帰を確認。
  confined は `FAKE_POINTER_CONSTRAINTS_REGION=0,0,960,540` の領域外移動で検証。
- 関連修正: `uinput_emit.py` の ioctl 修正・pointer mode・device 登録待ち、
  `fake-pointer-constraints` の任意制約領域、`nix/package.nix` の check phase への
  runtime library path 追加。詳細は [device-testing.md](device-testing.md) /
  [input-verification.md](input-verification.md)。

### 10.7 追記 — 2026-12-20 NixOS module / physical hotplug / 2画面 soak

- NixOS module ドラフトを実機で適用・再起動し、`programs.misty` (tty1, `user=luke`,
  `autoStart=true`, `template=standard`) が `misty-tty1.service` として起動。logind
  `seat0` の tty1 セッション、bridge port 3939、eDP+HDMI 2 出力、`/api/errors` 0 件を確認。
- `MainPID` 965 を `kill -9` → 約 2 秒後に PID 1467 で自動再起動 (`NRestarts=1`)。
  bridge と 2 出力も復帰。Nix package の closure ビルドも成功。
- physical HDMI unplug/replug: UNPLUG で eDP のみ残存、REPLUG で 2 出力復帰。
  eDP sceneId 1 維持、HDMI 旧 2 → 新 sceneId 再作成、per-output overlay source 保持、
  errors 0、service 再起動なし、`grim -o` 両出力 1920x1080、panic なし。
- 2画面 30 分 soak: **1801.54s / PASS**。358 samples、failures 0、sceneId 安定、
  16 windows spawn / 14 rotate close (終了後 0)、1120 pointer moves、5 分ごとの両出力
  キャプチャ各 5 回、`frames_total` 712→69864、`overlay_renders` 1229→138389、
  `last_frame_ms` 最大 28.37ms (両出力フルアニメーション負荷)、FD 83〜93、
  service 再起動なし。終了後は一時オーバーレイ・ウィンドウを片付け、errors 0。

### 10.8 追記 — 2026-12-20 Misty-Ecosystem flagship シナリオ実機検証

- Atlas テンプレートを NixOS systemd セッションで起動 (`MISTY_SUPER=1`, `foot`/`wofi` 借用導入):
  eDP/HDMI 2 画面 1920x1080、menu Marks、`/api/errors` 0、両画面キャプチャ成功。
  `Super+Enter` で workspace 入室→`foot` terminal tile (1904x1064)、`Super+Q` で削除、
  `Super+A` で `wofi` layer-surface launcher (960x432, keyboard exclusive)、
  `Super+grave` で menu 復帰を確認。
- fcitx5 IME: 実体 binary を `MISTY_IME_CLIENTS` に指定し、overlay input focus で
  `keyboard_grabbed=true`、English tap 1 文字、mozc Japanese tap +3 UTF-8 bytes を確認
  (**PASS=6 / FAIL=0**)。
- `misty-web` host + Firefox dashboard: 現行契約 (port 3939/`?base=`、`/api/notify` 除去) へ
  追従し、出力固定 (HDMI)・fullscreen・Ctrl+W 消費・自動再起動・SIGTERM cleanup を確認
  (**PASS=10 / FAIL=0**)。
- mako: D-Bus 通知、eDP `notifications` layer surface、forwarded click dismiss を確認
  (**PASS=3 / FAIL=0**)。
- 結果: 外部クライアントの主要シナリオは実機で成立した。ただし 2026-12-20 の再評価で
  Waybar exclusive zone の互換性バグを発見し、Core 1.0 の P0 とした (§0.6 / §0.7)。
  単一 Ecosystem の公開は不要。詳細は [device-testing.md](device-testing.md) /
  [client-compatibility.md](client-compatibility.md)。

---

## 11. 更新手順

1. 実装・検証が完了したら、本文書の §9 の該当行の「状態」を更新し、基準値 (§3) を最新化する。
2. 優先度・依存関係が変わった場合は §4 の表と §5 の wave を更新する。
3. README の「現状評価」「表現力の拡張計画」「開発ロードマップ」の参照リンクを本ドキュメントに揃える。
4. 大きな方向転換 (原則 §1 の変更、wave の再編) は、決定理由と却下案 (§8) を残す。
