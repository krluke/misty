# 実機計測スクリプト

DRM 実機 (2画面) で **客観的に** 判定できる項目を計測する補助ツール群。
「目視でしか確認できない」項目 (物理ポインタのクリック・hover、HDMI ケーブルの
抜挿) はここに含めず、`docs/two-screen-check.md` のユーザー実施チェックに
残す。

すべてのスクリプトは **元に戻す** 前提である (恒久的な状態変更はしない。
DOM を書き換える `layer-dom-check.sh` / `deco-dom-check.sh` は検証用の config が
持つテキストを推移させ、途中で元に戻す。テーマを差し替える `theme-check.sh` は
global/per-output のテーマを書き換えたうえで、既定のアクセント色と
per-output なしの状態へ戻す)。

## 前提

- compositor が DRM backend で起動済み (`--features drm` の release build)
- bridge token が有効 (`MISTY_TOKEN` / `MISTY_BASE` で上書きできる)
- `grim` と `python3` が使える
- `XDG_RUNTIME_DIR` / `WAYLAND_DISPLAY` が実機の compositor を向いている

```bash
export MISTY_TOKEN=misty-ime-test-87efd17
export MISTY_BASE=http://127.0.0.1:3940
export XDG_RUNTIME_DIR=/run/user/1000
export WAYLAND_DISPLAY=wayland-misty-0
```

## 各スクリプト

| スクリプト | 内容 | 判定 |
|---|---|---|
| `config.js` | 実機計測/目視確認用の総合 config | (実機の compositor をこの config で起動する) |
| `click-check.sh` | 合成入力でクリック/hover の入力到達を検証 | 装飾 BTN 増加 / `input:false` で不変 / 窓が blur されない / `input:false` で blur する / BAR BTN 反転 / hover で緑 ring |
| `flicker-check.sh` | busy client 窓で背景色 (clear color) パッチを検出 | clear ピクセル **0** なら点滅なし |
| `ppm-seq-diff.py` | 連続フレームの差分を汇总 | 差分が **client の文字領域だけ** に限定される |
| `clear-patch.py` | 矩形内の clear 色ピクセル数を modal/max で報告 | spike が無いこと |
| `ppm-diff.py` | 2フレームの差分領域と bbox | 期待矩形だけが変わること |
| `ring-geometry.py` / `ring-geometry.sh` | ring 帯の内外端を走査 | ring 内端 = 窓縁 (隙間 0)、ring 間に背景帯 |
| `layer-dom-check.sh` | layer scene の DOM 反映を両出力で検証 | global = 両出力一致 / output指定 = その出力のみ |
| `bar-state.py` | BAR 右端 (`#deco-state`) の描画ピクセルを数える | 両出力で同じ bbox |
| `deco-dom-check.sh` | 装飾 scene の DOM 反映を窓単位で検証 | 対象窓だけ変化、他窓は 0px、復元も完全一致 |
| `theme-check.sh` / `theme-chip.py` | テーマ (E-3 / CSS custom property) を両出力で検証 | global 変更が両出力に効く / per-output は対象出力だけ / global を変えても per-output は保持 / 不正値は拒否 / 空patchで解除 |
| `notification-check.sh` / `notification-chip.py` | **obsolete** (通知 / OSD E-5 はコアから削除済み 2026-12-16) | スクリプトは SKIP 終了。旧判定は右下配置・出力指定・active固定・3件上限+queue・TTL・overlay前面・テーマ追従だった |
| `notification-zone-check.sh` / `zone-frame.py` | **obsolete** (通知ゾーン表示はコアから削除済み 2026-12-16) | スクリプトは SKIP 終了。旧判定は公開矩形・常設枠・1px輪郭・アクセント色・OFF/ONだった |
| `cursor-check.sh` | カーソルの画面外防止を客観検証 | 出力内はそのまま / 上下・左右の外周で止まる / 隣接出力の境界は横断できる |
| `config-parity-check.sh` | JS/HTTP API の入力契約 (parity, Q-6) を客観検証 | HTTP が `layout.preset`・`keybinds.when` を受け付ける / 同じキーが JS 経路でも効く / HTTP は未知キーを400 / JS は無視＋警告ログ |
| `mode-check.sh` | DRM hardware mode set (D-1) を客観検証 | opt-in が有効 / Test・Apply が `succeeded` / current mode が別のmodeへ更新される / 適用modeのサイズが一致 / 出力サイズが実際に変わる / 元のmodeへ戻せる |
| `disable-check.sh` | physical output disable (D-2) を客観検証 | opt-in が有効 / disable の Apply が `succeeded` / head の enabled が 0 になる / `wl_output` global が Wayland から消える / `/api/outputs` からも消える / 再 enable で復活する |
| `transform-check.sh` | monitor transform 変更 (D-3) を客観検証 | opt-in が有効 / Test・Apply が `succeeded` / head の transform が新しい値へ更新される / 出力の logical size が post-transform へ変わる / 元の transform へ戻せる / 復元後に出力サイズが元へ戻る |
| `session-lock-recovery-check.sh` | session-lock secure recovery / takeover (D-4) を客観検証 | primary owner でlockできる / ownerの死亡後もlockedのまま引き継ぎが募集される / recovery clientがownerを引き継ぐ / recovery clientの切断でもunlockされない / 正しいtokenでunlockできる / 誤tokenは拒否される |
| `session-lock-recovery-manual.sh` | session-lock secure recovery / takeover (D-4) を **目視** 確認 (recovery UI描画・token入力・unlock復帰) | 3ステップを自動進行し、ユーザーの操作は「実キーボードで token を打って Enter」だけ。両出力にrecovery UIが出る / ● (masked dot) が増える / Enter で通常画面へ戻る を人が見る |
| `session-lock-recovery-vk-check.sh` | session-lock secure recovery / takeover (D-4) の **token入力** を人手なしで検証 | virtual-keyboard で実 key event を送信し、token入力 → Backspaceで文字数が減る → Enterで文字数が変わらずunlock まで自動判定 |
| `xwayland-hidpi-check.sh` | XWayland HiDPI scaling (D-5) を客観検証 | API が hidpi/clientScale/dpi を公開 / X11 screen px が logical×scale / X11 DPI が 96×scale / `Xft/DPI` がスケール済みDPI・`Gdk/UnscaledDPI`=96・`Gdk/WindowScalingFactor` が scale に一致 / runtime scale 変更で DPI が追随し元へ戻せる |
| `xwayland-hidpi-manual.sh` | XWayland HiDPI scaling (D-5) を **目視** 検証 (1コマンド) | scale=1 と scale=2 で X11 クライアント (xterm) の文字が **2倍** になることを確認し、scale を元へ戻す |
| `tile-check.sh` / `tile-check.py` | カスタムタイル (E-1c) を実ピクセルで検証 | global は各出力の指定矩形に出る / per-output はその出力だけ / 窓より背面 / DOM変更はタイルだけ / 入力奪取なし / 削除でscene破棄 / overlayより背面 |
| `uinput-absolute-check.sh` / `uinput_emit.py` | uinput absolute device の検出・座標マッピングを検証 (IV-1/IV-2) | 2 台の virtual device が `absolute: true` + connector 付きで検出 / absolute pointer が出力 logical 座標へ一致。`/dev/uinput` 書き込み不可時は SKIP |
| `uinput-constraint-check.sh` | absolute pointer × pointer-constraints を検証 (IV-3) | locked / confined で absolute motion 抑止・relative delta 維持・unmap/終了後の release 復帰。`fake-pointer-constraints` の region 指定に対応 |
| `client-compat-check.sh` | 外部インストール済みクライアントの非破壊互換性チェック (未導入/対話操作は SKIP) | Waybar (exclusive zone/usable/click、tooltip/context menu popup、出力別設定/margin、fractional scale (`MISTY_BIN`)、`keyboard_interactivity=none`)、mako (複数通知/stack dismiss)、foot、kitty、wofi/fuzzel (layer/Esc、候補のキーボード・クリック起動)、swaybg、swayidle、grim、wl-clipboard、Xwayland。`MISTY_COMPAT_IME=1` で fcitx5 + mozc の kitty/GTK zenity/Firefox 通常 text-input-v3 (`MISTY_ZENITY` で GTK binary 指定可)。`MISTY_COMPAT_SWAYLOCK_MANUAL=1` は DRM session で `MISTY_SESSION_LOCK_CLIENTS` と実パスワード入力が必要。新規窓が focus を得られる通常レイアウトで実行する |
| `performance-check.sh` | 実機 DRM の性能計測 (bridge のみ・一時 per-output overlay) | idle skip、daily pointer-motion workload (bar + 開いている window) の `last_frame_ms` p95 <= 8ms、full-screen CSS animation stress の `last_frame_ms` p95 <= 20ms / max <= 30ms と `overlay_ms` p95 <= 4ms (gate) / <= 5ms (stress)。詳細は [docs/performance.md](../../docs/performance.md) |
| `sigterm-measure.sh` | SIGTERM → 終了までの時間 | 10秒未満 (graceful 終了) |

`client-compat-check.sh` の隔離 headless 2 出力 (1920x1080) での 2026-12-20 final 結果は
**PASS=36 / FAIL=0 / SKIP=4** (SKIP: grim/swaybg の headless 描画なし、swaylock の実 DRM
手動確認待ち、slurp 対話操作)。実アプリ IME は private `dbus-run-session` と隔離
`XDG_CONFIG_HOME` で実行し、`MISTY_IME_CLIENTS` に fcitx5 の実 ELF を指定する。
fractional scale チェックは `MISTY_BIN` を指定したときだけ隔離 compositor を起動して実行する。

`deco-dom-check.sh` は基準キャプチャを「2枚連続が一致するまで」(ring の focus
色の遷移アニメーションを待つ) 撮る。安定前に測ると色遷移を DOM 反映の差分と
誤判定する。

## 合成入力 (`POST /api/input`) によるクリック/hover 検証

`click-check.sh` は **物理ポインタを使わず** に、合成入力だけでクリックと
hover の到達を検証する。

- `forward` は「protocol client へも流すか」だけを制御する。compositor 内部の
  hover 状態 (装飾色・`hovered` フラグ) は **forward 無しでも** 実入力と同じ
  条件で更新される。
- `hovered` は `Misty.windows()` / `GET /api/windows` から観測できる
  (装飾 hook が受け取る `hovered` と同じ状態)。
- 実機での検証 (2026-12-01): 装飾 BTN クリックで `deco clicks` が増える、
  `input:false` で増えない、装飾 BTN をクリックしても窓が blur されない、
  `input:false` だと同じ位置のクリックが background click として窓を blur する、
  BAR BTN でアクセント色が反転する、hover で ring が緑 `#4ad07a` になる。

このため、装飾の入力到達・hover 連動・BAR の操作・blur 挙動は **利用者による
実操作を待たずに** 客観判定できる。

判定は6項目:

| # | 判定 | 観測 |
|---|---|---|
| 1 | 装飾 BTN クリックで `deco clicks` が増える | `globalThis.__decoClicks` |
| 2 | `input:false` では増えない | 同上 |
| 3 | 装飾 BTN をクリックしても窓が blur されない | `GET /api/state` の `activeWindow` |
| 4 | `input:false` だと background click として窓が blur する | 同上 |
| 5 | BAR BTN クリックでアクセント色が反転する | `globalThis.__barAccent` |
| 6 | hover で ring が緑になる | ring のピクセル色 |

## 使い方

実機の compositor は **この config** で起動する (出力名と layer の割り当てが
計測スクリプトと一致する必要がある)。

```bash
# 実機へ配置
scp -r scripts/device-verify luke@192.168.3.3:/tmp/

# compositor を検証 config で起動
# MISTY_ALLOW_EVAL=1 を付けると compositor にも引き継がれる
# (任意JS実行は eval 経由。既定は無効)
cd ~/Compositor
MISTY_CONFIG=/tmp/device-verify/config.js MISTY_ALLOW_EVAL=1 \
  bash scripts/run-misty-release.sh /tmp/device-verify/config.js

# client を1つ以上起動 (窓が無いと計測できない)
bash /tmp/spawn-device-clients.sh
```

計測:

```bash
# クリック/hover の入力到達 (物理ポインタ不要)
bash scripts/device-verify/click-check.sh

# 点滅 (部分damageフレーム中の背景色透過)
bash scripts/device-verify/flicker-check.sh /tmp/opencode/flicker-run 24

# ring 幾何
bash scripts/device-verify/ring-geometry.sh /tmp/opencode/ring-geo

# layer / 装飾の DOM 反映
bash scripts/device-verify/layer-dom-check.sh
bash scripts/device-verify/deco-dom-check.sh

# テーマ (E-3 / CSS custom property)
bash scripts/device-verify/theme-check.sh

# 通知 / OSD (E-5) と通知ゾーン表示はコアから削除済み。
# 旧スクリプトは obsolete として SKIP 終了する (外部 notifier + overlay/layer へ移行)。
bash scripts/device-verify/notification-check.sh
bash scripts/device-verify/notification-zone-check.sh

# カーソルの画面外防止
bash scripts/device-verify/cursor-check.sh

# JS/HTTP API の入力契約 (parity, Q-6)
bash scripts/device-verify/config-parity-check.sh

# DRM hardware mode set (D-1。MISTY_DRM_HARDWARE_MODESET=1 起動が前提)
bash scripts/device-verify/mode-check.sh

# 2枚目の出力 (HDMI) を対象にする / 解像度が異なるmodeへ切り替える
MISTY_MODE_HEAD_INDEX=1 MISTY_MODE_TARGET=1680x1050 \
  bash scripts/device-verify/mode-check.sh

# physical output disable (D-2。MISTY_DRM_PHYSICAL_OUTPUT_DISABLE=1 起動が前提)
bash scripts/device-verify/disable-check.sh

# 2枚目の出力 (HDMI) を対象にする
MISTY_DISABLE_HEAD_INDEX=1 bash scripts/device-verify/disable-check.sh

# 目視確認用 (disable状態分钟后保持してから再enableする)
bash scripts/device-verify/disable-manual.sh

# monitor transform 変更 (D-3。MISTY_DRM_HARDWARE_TRANSFORM=1 起動が前提)
bash scripts/device-verify/transform-check.sh

# 2枚目の出力 (HDMI) を対象にする / 回転角度を指定する
MISTY_TRANSFORM_HEAD_INDEX=1 MISTY_TRANSFORM_TARGET=90 \
  bash scripts/device-verify/transform-check.sh

# 目視確認用 (回転状態を20秒保持してから元へ戻す)
bash scripts/device-verify/transform-manual.sh

# session-lock secure recovery / takeover (D-4。allowlist 設定済みの起動が前提)
bash scripts/device-verify/session-lock-recovery-check.sh

# 目視確認用 (1コマンド。操作は「実キーボードで token を打って Enter」だけ)
bash scripts/device-verify/session-lock-recovery-manual.sh

# token 入力の自動検証 (virtual-keyboard 経路・人手不要)
bash scripts/device-verify/session-lock-recovery-vk-check.sh

# カスタムタイル (E-1c)
bash scripts/device-verify/tile-check.sh

# SIGTERM 停止時間 (compositor を停止する点に注意)
bash scripts/device-verify/sigterm-measure.sh
```

## テーマ (E-3) の客観検証

`theme-check.sh` は `config.js` の BAR 左端にある `#theme-chip` (背景色が
`var(--misty-accent)`) のピクセル色を読み、テーマの切替を **物理ポインタも
目視も使わずに** 判定する。

| # | 判定 | 観測 |
|---|---|---|
| 1 | global テーマの変更 → 両出力の chip が新しい色 | chip のピクセル色 |
| 2 | per-output テーマの変更 → 対象出力の chip だけが変わる | 同上 (2出力) |
| 3 | global を変えると per-output の chip は上書きされない | 同上 (相対差分の追従) |
| 4 | 不正な色 (CSS injection attempt) は拒否される | ピクセル + `GET /api/theme` + compositor ログの `theme rejected` |
| 5 | 空 patch で per-output を解除 → global へ戻る | chip のピクセル色 |
| 6 | 既定のアクセント色へ戻せる | chip のピクセル色 |

実機での検証 (2026-12-02): 7判定すべて PASS。global=#ff8a3d で両出力の chip が
`255,138,61`、eDP だけ `#00ff88` で `0,255,136` / HDMI は `255,138,61`、global を
`#0000ff` に変えても eDP は `0,255,136` のまま、`accent:"red;} body{display:none}"`
は `theme rejected` として拒否され両出力とも不変、空 patch で eDP が
`0,0,255` へ戻った。

テーマ変更は scene document の作り直しを伴うため、入力値を持つ scene では
DOM state が消える (既知の副作用)。

## 通知 / OSD (E-5) の客観検証 (obsolete)

> **削除済み (2026-12-16)**: コアの通知モジュール (`notification.rs`)、通知 API
> (`/api/notify` / `/api/notify/dismiss` / `/api/notifications` /
> `/api/notification-zone`、`Misty.notify` 等)、通知 scene、通知ゾーン表示は削除されました。
> 現時点では `/api/notify` 経路は存在しません。
>
> 通知の eDP 表示は将来、外部 notifier (D-Bus `org.freedesktop.Notifications` 等) と
> 汎用の overlay / layer 能力で再構成します。`notification-check.sh` は obsolete として
> SKIP 終了し、`notification-chip.py` は旧検証用の補助として残しています。以前の判定は
> 右下配置 / 出力指定 / active出力固定 / 3件上限+queue / TTL / overlay 前面 / テーマ追従の
> 8項目でした。

## 通知ゾーン表示 (通知が出る場所) の客観検証 (obsolete)

> **削除済み (2026-12-16)**: 通知ゾーン表示と `/api/notification-zone`、通知の
> `configure` キーはコアから削除されました。`notification-zone-check.sh` は obsolete と
> して SKIP 終了し、`zone-frame.py` は旧検証用の補助として残しています。以前の判定は
> 公開矩形 / 常設枠 / 1px 輪郭 / アクセント色 / OFF・ON の5項目でした。

## カーソルの画面外防止の客観検証

`cursor-check.sh` は合成入力 (`POST /api/input` の `pointer-motion`) で
ポインタを動かし、`GET /api/state` の `pointer` で観測する。物理ポインタも
目視も不要。

| # | 判定 | 観測 |
|---|---|---|
| 1 | 出力矩形の内側ならポインタはそのまま | `pointer` が要求位置と一致 |
| 2 | 上端の外側へ出ると上端 (y=0) で止まる | 同上 |
| 3 | 下端の外側へ出ると下端 (y=h-1) で止まる | 同上 |
| 4 | 左端の外側へ出ると左端 (x=0) で止まる | 同上 |
| 5 | 右端の外側へ出ると右端 (x=w-1) で止まる | 同上 |
| 6 | 隣接する出力の **境界** は横断できる | 境界で引っかからない |
| 7 | 2枚目の中は自由に移動できる | 同上 |

期待値は `src/outputs.rs` の `confine_to_layout()` と同じ算法
(出力矩形 union + 最も近い縁への丸め) で Python 側で計算する。
スクリプトは最後にポインタを最初の出力の左上へ戻す。

実機での検証 (2026-12-03, 2画面 DRM / eDP=0,0 1920x1080 + HDMI=1920,0
1920x1080): **全判定 PASS**。出力内はそのまま、上下は y=0 / y=1079 で停止、
外周は x=0 / x=3839 で停止、eDP と HDMI の境界 (x=1920) は横断できた。

## カスタムタイル (E-1c) の客観検証

`tile-check.sh` は `Misty.setTile` / `Misty.setTileFor` で置いたタイルを
**実ピクセル** で読み、タイルの位置・分離・z-order を判定する。タイルの色は
CSS の hex (`#204080` 等) で指定し、同じ色を RGB 三つ組 (`32,64,128`) でも
持つ (ピクセル照合用)。

判定に使う空き位置は `tile-check.py free-rect` が **窓 (と装飾の inset) と
layer (BAR / DOCK / VEIL) に隠れない** 場所を探す。窓が多いときは
120x60 → 40x30 へ大きさを順に小さくして試す。

| # | 判定 | 観測 |
|---|---|---|
| 1 | global タイルは **各出力の指定矩形** に出る | タイル色の bbox = 指定矩形 (logical×scale) |
| 2 | per-output タイルは **その出力だけ** に出る | 対象出力のタイル色あり / 別出力は 0px |
| 3 | タイルは **窓より背面** | 窓の周囲の帯にはタイル色あり / 窓の本体には 0px |
| 4 | タイル scene の DOM 変更は **タイルだけ** に効く | タイル矩形内の差分あり / overlay の同名要素は 0px |
| 5 | 既定 `input:false` のタイルは **クリックを奪わない** | 合成入力後も tile scene が focused でない |
| 6 | タイルを削除すると **scene も消える** | `uiScenes[].tile` と `GET /api/tiles` |
| 7 | タイルは **overlay より背面** | 透明 overlay 下では見える / 不透明 overlay 下では出ない |

実機での検証 (2026-12-02, 2画面 DRM / eDP=kitty 窓あり): **全判定 PASS**。
global タイルは両出力で bbox `(43,48,60,40)` (期待どおり)、per-output
タイルは eDP のみで HDMI には 0px、窓の左の帯 (1847px) にはタイル色があり
窓の本体 (1680x840) には 0px、DOM 変更でタイル矩形内 475px だけ変化し
overlay 領域は 0px、削除で scene と `GET /api/tiles` から消えた。

出力1台だけ接続されているときは「2枚目の出力に現れない」判定を SKIP する
(HDMI 抜挿中など)。スクリプトは最後に overlay を透明へ戻す。

## DRM hardware mode set (D-1) の客観検証

`mode-check.sh` は `wlr-output-management-v1` の Test/Apply を通して、**kernel の
atomic commit による実mode切替** が成立するかを判定する。物理ポインタも目視も
不要 (出力解像度が実際に変わることは `GET /api/outputs` で観測する)。

前提は compositor が **`MISTY_DRM_HARDWARE_MODESET=1`** 付きで起動されていること。
opt-in が無い場合は mode 変更が `failed` になる (software fallback) ので、
このスクリプトは opt-in 済みの起動を前提とする。

| # | 判定 | 観測 |
|---|---|---|
| 1 | compositor が hardware mode set を有効にしている | ログの `hardware mode set enabled` |
| 2 | Test が `succeeded` になる (connector が持つmodeが受理される) | client の `expected=succeeded` |
| 3 | Apply が `succeeded` になり current mode が別のmodeへ更新される | client の `current_mode_changed=true` (mode identity) |
| 4 | 適用されたmodeのサイズが広告したalternate modeと一致する | client の `applied_size` |
| 5 | 出力サイズが実際に変わる (解像度が変わるalternate mode の時) | `GET /api/outputs` の `w`/`h` |
| 6 | 元のmodeへ戻せる (revert可能) | client の `restored=true` + 復元後の `GET /api/outputs` |

**判定は解像度の差ではなく mode identity で行う。** 解像度が同じでも refresh が
違うmodeは別のmodeなので「変更あり」と判定する (eDP のconnectorは 1920x1080 の
modeを複数持つ)。解像度が変わらないalternate mode を選んだ場合、判定5は
SKIP になる (判定3・4・6で実mode切替は確認できる)。

**connector が広告する mode でも実 link が安定するとは限らない。** 実機では
HDMI の 1920x1080@240 へ切り替えた直後 (約8秒後) に connector の link が落ちた
ことが1回あり、compositor は該当出力を unmap して生存 (compositor 再起動で復帰)。
安定する mode を選ぶため、実測では `MISTY_MODE_TARGET` で 60Hz のmodeを
指定しています。

client binary は実機で `cargo build --release --features drm --example
fake-output-mgmt` して使う (`MISTY_OUTPUT_MGMT_BIN` で上書き可)。

| 環境変数 | 意味 |
|---|---|
| `MISTY_MODE_TARGET=WxH` | 目標modeのサイズを明示する (未指定なら「現在以外の最初の広告mode」) |
| `MISTY_MODE_HEAD_INDEX=N` | 対象のhead (active head の並び、0始まり) を指定する (既定0 = eDP、1 = HDMI) |
| `MISTY_MODE_HOLD_SECS=N` | 適用後・復元前の保持秒数 (この間だけ新しいmodeで出力される。既定4) |

スクリプトは最後に元のmodeへ戻すため、**恒久的な状態変更は残さない**。

## physical output disable (D-2) の客観検証

`disable-check.sh` は `wlr-output-management-v1` の disable/enable を通して、
**connector が物理的に停止し、Wayland から出力が消える** かを判定する。物理
ポインタも目視も不要 (出力の消滅は `GET /api/outputs` と `wl_output` global の
破棄/再広告で観測する)。

前提は compositor が **`MISTY_DRM_PHYSICAL_OUTPUT_DISABLE=1`** 付きで起動され
ていること。opt-in が無い場合は disable の Apply が `failed` になる (software
fallback) ので、このスクリプトは opt-in 済みの起動を前提とする。

| # | 判定 | 観測 |
|---|---|---|
| | compositor が physical output disable を有効にしている | ログの `physical output disable enabled` |
| 2 | disable の Apply が `succeeded` になる | client の `outcomes=succeeded` |
| 3 | 対象head が `enabled=0` になる | client の `disabled_enabled=false` |
| 4 | `wl_output` global が Wayland から消える | client の `wl_output_removed=true` |
| 5 | `GET /api/outputs` に対象出力が含まれない | 出力名の一覧 |
| 6 | 再 enable の Apply が `succeeded` になり head が `enabled=1` へ戻る | client の `reenabled_enabled=true` |
| 7 | `wl_output` global と `/api/outputs` の出力が復活する | client の `wl_output_restored=true` ＋ 出力名の一覧 |

disable は **別client** で行う (1st client が disable した状態を引き継ぎ、2nd
client が再 enable する)。そのため compositor 側の disable 状態は script 終了
時も残らない (enable までが1セット)。

client binary は実機で `cargo build --release --features drm --example
fake-output-mgmt` して使う (`MISTY_OUTPUT_MGMT_BIN` で上書き可)。

| 環境変数 | 意味 |
|---|---|
| `MISTY_DISABLE_HEAD_INDEX=N` | 対象のhead (active head の並び、0始まり) を指定する (既定0 = eDP、1 = HDMI) |

**connector の `status` は disable 後も `connected` のまま。** kernel 側の停止は
connector の接続状態ではなく `CRTC_ID=None` / CRTC の `ACTIVE=false` で表現される
ため、`/sys/class/drm/card1-*/status` が変わらない。判定は connector status で
はなくて、Wayland 側の出力の消滅 (`wl_output` global と `GET /api/outputs`) で
行う。

実機客観計測 (2026-12-05, 2画面 DRM / eDP=0,0 1920x1080 + HDMI=1920,0
1920x1080): eDP (head index 0) と HDMI (head index 1) の両方で判定7項目すべて
PASS。disable 中も compositor は生存し、もう一方の画面も描画し続けた。
opt-in 無し起動でも disable の Apply は `failed` で、出力は disable されないこと
も確認済み。

#### 目視確認 (disable-manual.sh)

`disable-check.sh` は disable→再 enable を **約0.1秒** で往復するため、肉眼では
何も見えない。`disable-manual.sh` は disable 状態を一定時間 (既定20秒) 保持して
から再 enable するので、monitor の実際の挙動を目視できる。

| 環境変数 | 意味 |
|---|---|
| `MISTY_DISABLE_HEAD_INDEX=N` | 対象のhead (既定0 = eDP、1 = HDMI) |
| `MISTY_DISABLE_HOLD_SECS=N` | disable 状態を保持する秒数 (既定20) |
| `MISTY_DISABLE_KEEP_DISABLED=1` | 最後に再 enable しない (disable状態のまま残す) |

目視で確認する点:

1. disable した出力の monitor が映像信号を失って**消灯**する (外付け monitor は
   OSD に「No Signal」、内蔵 eDP は OSD が無いので真っ暗)。
2. もう一方の出力は通常描画を続ける (BAR / DOCK / 窓が動き続ける)。
3. 再 enable で monitor が再同期して画面が戻り、BAR (上端・両画面共通) と
   DOCK (下端・HDMI専用) が正しい画面に戻り、窓の位置も元通り。

目視確認の実施結果 (2026-12-05, ユーザー実施): 内蔵 eDP (head index 0) と外付け
HDMI (head index 1) の **両方** で判定 **A (対象画面が消灯)** を確認。他画面の
描画停止・復帰後の BAR/DOCK/窓のずれは無し。

## monitor transform 変更 (D-3) の客観検証

`transform-check.sh` は `wlr-output-management-v1` の transform 変更を通して、
**出力の logical space が post-transform へ変わる** かを判定する。物理ポインタ
も目視も不要 (head の transform と `GET /api/outputs` のサイズで観測する)。

前提は compositor が **`MISTY_DRM_HARDWARE_TRANSFORM=1`** 付きで起動されている
こと。opt-in が無い場合は transform 変更の Apply が `failed` になる (software
fallback) ので、このスクリプトは opt-in 済みの起動を前提とする。

| # | 判定 | 観測 |
|---|---|---|
| 1 | compositor が hardware transform を有効にしている | ログの `hardware output transform enabled` |
| 2 | Test と Apply が `succeeded` になる | client の `expected=succeeded` / `outcomes` |
| 3 | head の transform が新しい値へ更新される | client の `transform_changed=true` / `applied_transform` |
| 4 | 出力の logical size が post-transform へ変わる | `GET /api/outputs` の `w`/`h` (90/270度は入れ替わる) |
| 5 | 元の transform へ戻せる | client の `restored=true` |
| 6 | 復元後に出力サイズが元へ戻る | `GET /api/outputs` の `w`/`h` |

client binary は実機で `cargo build --release --features drm --example
fake-output-mgmt` して使う (`MISTY_OUTPUT_MGMT_BIN` で上書き可)。

client binary は Wayland client ライブラリを動的リンクするため、実機では
runtime shell 内で実行する (Wayland ライブラリが見つからないと
`The wayland library could not be loaded` で失敗する)。

```bash
nix develop .#runtime -c bash scripts/device-verify/transform-check.sh
```

| 環境変数 | 意味 |
|---|---|
| `MISTY_TRANSFORM_TARGET=90\|180\|270` | 目標transformを指定する (既定90) |
| `MISTY_TRANSFORM_HEAD_INDEX=N` | 対象のhead (active head の並び、0始まり) を指定する (既定0 = eDP、1 = HDMI) |
| `MISTY_TRANSFORM_HOLD_SECS=N` | 適用後・復元前の保持秒数 (この間だけ回転した状態で出力される。既定4) |

スクリプトは最後に元の transform へ戻すため、**恒久的な状態変更は残さない**。

実施結果 (2026-12-06, 2画面 DRM / eDP=0,0 1920x1080 + HDMI=1920,0
1920x1080): **eDP / HDMI × 90 / 180 / 270度 の全6組み合わせで判定10項目が
すべて PASS**。90/270度では出力の logical size が post-transform
(1080x1920) へ変わり、180度では 1920x1080 のままだった。connector の
`panel orientation` は `Normal`、primary plane は `rotation` property を
保持 (180度は hardware plane rotation)。**opt-in 無しの起動**では Test/Apply
がともに `failed` になり、head の transform も出力サイズも変わらないこと
を確認 (software fallback)。

目視確認の実施結果 (2026-12-06, ユーザー実施): eDP / HDMI の **両方** で
`transform-manual.sh` を実行し、判定 **A (画面が回転し、レイアウトも回転して
いる)** を確認。BAR / DOCK / 窓・overlay の赤枠はいずれも出力外へ出ず、
ポインタの向きは反転せず、IME キャレットは入力位置と一致し、復元後に元の
向き・配置へ戻った。

座標系の注意:

- `wl_output.transform` は **monitor transform** であり、Wayland logical space
  は **post-transform** (`outputs::logical_size` / `Space::output_geometry` /
  `xdg_output.logical_size` はすべて回転後のサイズ)。
- **overlay DOM は source space (mode.size) のまま**焼かれ、描画時に回転する。
  HTML 内の固定px配置は回転前サイズを基準に組まれる。
- scene (窓・layer・cursor) は display space なので回転する。回転出力では HW
  cursor plane が画像を回転しないため、カーソルは scene へ焼く。

#### 目視確認 (transform-manual.sh)

`transform-check.sh` は transform 変更→復元を短時間で往復するため、肉眼では
回転前後を区別しにくい。`transform-manual.sh` は回転状態を一定時間 (既定20秒)
保持してから元へ戻すので、pointer routing / logical size / IME caret を目視
できる。

| 環境変数 | 意味 |
|---|---|
| `MISTY_TRANSFORM_HEAD_INDEX=N` | 対象のhead (既定0 = eDP、1 = HDMI) |
| `MISTY_TRANSFORM_TARGET=90\|180\|270` | 目標transform (既定90) |
| `MISTY_TRANSFORM_HOLD_SECS=N` | 回転状態を保持する秒数 (既定20) |
| `MISTY_TRANSFORM_KEEP_ROTATED=1` | 最後に復元しない (回転状態のまま残す) |

目視で確認する点:

1. 対象出力の画面全体が回転し、BAR (上端・両画面共通) / DOCK (下端・HDMI専用) /
   窓が表示外へはみ出さず配置が保たれる。
2. 赤い `OVERLAY` の四角が回転後のどこに来ても出力外へはみ出さない
   (overlay は source space で焼かれるため、位置は回転前サイズ基準になる)。
3. ポインタを端まで動かしても座標の向きが反転しない。
4. IME の入力欄でキャレットが入力位置と同じ向き・位置にある。
5. 復元後に元の向き・配置へ戻る。

## session-lock secure recovery / takeover (D-4) の客観検証

`session-lock-recovery-check.sh` は **死亡したlock ownerをrecovery clientが
引き継いでunlockできる** かを、実機 (DRM backend = physical present が
伴う) で客観検証する。物理ポインタも目視も不要 (状態は
`GET /api/stats/frame` の `session_lock_owner` /
`session_lock_owner_generation` / `session_lock_recovery_available` と、
recovery client の状態ファイルで観測する)。

前提は compositor が **allowlist 設定済み** で起動されていること。
`MISTY_SESSION_LOCK_RECOVERY_CLIENTS` が空/未設定だと fail-closed で
recovery client は一切引き継げない。

```bash
export MISTY_SESSION_LOCK_CLIENTS="$PWD/target/release/examples/fake-session-lock,$PWD/target/release/examples/fake-session-lock-recovery"
export MISTY_SESSION_LOCK_RECOVERY_CLIENTS="$PWD/target/release/examples/fake-session-lock-recovery"
```

| # | 判定 | 観測 |
|---|---|---|
| 1 | primary owner でlockできる | `session_lock_owner=primary` / `session_locked=true` |
| 2 | ownerの死亡後もlockedのまま維持され、引き継ぎが募集される | `session_locked=true` / `session_lock_recovery_available=true` |
| 3 | recovery clientがownerを引き継げる | `session_lock_owner=recovery` / `session_lock_owner_generation>=1` / `session_lock_recovery_available=false` |
| 4 | recovery clientの切断でもunlockされない | `session_locked=true` / `session_lock_recovery_available=true` へ戻る |
| 5 | 正しいtokenでunlockできる | `session_locked=false` / `session_lock_owner=none` |
| 6 | 誤tokenは拒否される | 状態ファイルが `status=rejected` / `session_locked=true` のまま |

client binary は実機で `cargo build --release --features drm --example
fake-session-lock --example fake-session-lock-recovery` して使う
(`MISTY_SESSION_LOCK_BIN` / `MISTY_SESSION_LOCK_RECOVERY_BIN` で上書き可)。

token は recovery client 側 only の概念で、既定は
`~/.config/misty/recovery.token` (または `MISTY_RECOVERY_TOKEN` /
`MISTY_RECOVERY_TOKEN_FILE`) から読む。スクリプト側で token を指定したい
場合は `MISTY_RECOVERY_TOKEN` を渡す。

**スクリプトは「session が unlocked の状態」から始める。** 既にlockedだと
primary owner が `finished` を受けて判定できないため、その場合は明示的に
FAIL する (引き継ぎ可能なownerがいる状態で手動解除する)。

スクリプトは最後に session を unlocked へ戻すため、**恒久的な状態変更は
残さない**。

## session-lock secure recovery / takeover (D-4) の目視検証

`session-lock-recovery-check.sh` は **機械判定** everything だが、
recovery UI の描画・token入力・unlock復帰の **見た目は人** が見る必要がある。
`session-lock-recovery-manual.sh` はそのためのスクリプトで、**1コマンド**で
3ステップを自動進行する。ユーザーが行う操作は **「実キーボードで token を
打って Enter」だけ**。

```bash
cd ~/Compositor
nix develop --command bash scripts/device-verify/session-lock-recovery-manual.sh
```

| ステップ | スクリプトが行うこと | 画面で見るべきこと |
|---|---|---|
| [1] | `fake-session-lock` (primary owner) で lock させる。この client は lock 確定後にプロセス終了するので **owner 死亡** になる。Compositor は locked のまま維持し引き継ぎを募集する | 画面は **真っ黒** が正常 (primary の lock surface は不透明黒。owner 死亡後の fallback も黒) |
| [2] | `fake-session-lock-recovery` を **対話モード** で起動し、Compositor に owner を引き継がせる | **両出力** に recovery UI が出る (暗い背景＋中央パネル＋見出し `MISTY SESSION LOCKED`＋入力欄＋`Enter: unlock / Esc: cancel`)。片出力だけなら **bug** |
| [3] | token 入力と Enter を待つ | 打った文字が入力欄に **● (masked dot)** で1文字ずつ増える (増えないなら keyboard が届いていない)。Enter 後 **通常画面 (BAR/DOCK/窓) へ戻る** (戻らないなら bug) |

| 環境変数 | 意味 |
|---|---|
| `MISTY_RECOVERY_TIMEOUT_SECONDS=N` | 入力待ちの猶予秒数 (既定120) |
| `MISTY_SESSION_LOCK_MANUAL_KEEP_LOCKED=1` | 最後に session を unlocked へ戻さない (locked のまま残す) |
| `MISTY_RECOVERY_TOKEN_FILE=path` | token ファイル (既定 `~/.config/misty/recovery.token`) |
| `MISTY_SESSION_LOCK_BIN` / `MISTY_SESSION_LOCK_RECOVERY_BIN` | client binary の path 上書き |

スクリプトは最後に session を unlocked へ戻すため、**恒久的な状態変更は
残さない**。前回の中断で locked のまま残っていた場合は、自動で解除してから
本題へ進む。

**実機目視確認 (2026-12-12, 2画面 DRM / eDP=0,0 1920x1080 + HDMI=192,0
1920x1080)**: 上記スクリプトを **ユーザー実施** し、**A/B/C の3点すべて
PASS** を確認した。

| # | 見るべきこと | 結果 |
|---|---|---|
| A | 手順[2]の後、**両出力** に recovery UI が出る (暗い背景＋中央パネル＋見出し `MISTY SESSION LOCKED`＋入力欄＋`Enter: unlock / Esc: cancel`) | **PASS** |
| B | token を打つと入力欄に **● (masked dot)** が1文字ずつ増える | **PASS** |
| C | Enter の後、**通常画面 (BAR/DOCK/窓) へ戻る** | **PASS** |

この確認で「Enter と Backspace が文字としてカウントされる」バグの修正が
実キーボードで裏付けられた (keycode の evdev→xkb **+8** 変換と、修飾キー
の保持)。

**token は実キーボードで打つ必要がある。** lock 中は合成入力
(`POST /api/input`) が意図的に drop されるため、token 入力の自動検証は
できない。実キーボードの入力は compositor の seat 経由で lock surface の
client へ配送されるので、terminal には echo されない (入力できたかは画面上
の ● の個数で確認)。

**入力バッファには token の実文字だけが入る。** `Enter` / `Backspace` / `Esc`
は文字ではなく操作なので文字数に数えない (状態ファイルの `typed=` は実文字数)。
`Backspace` は直前の1文字を削除する。token が違うと `Authentication failed`
が出て入力欄はクリアされる。

## session-lock secure recovery / takeover (D-4) の token 入力の自動検証

`session-lock-recovery-vk-check.sh` は **token 入力まで** を人手なしで検証する。
実キーボードは自動注入できない (実機の `/dev/uinput` は root 専用) ため、
`zwp_virtual_keyboard_v1` 経路で **実 key event と同じ evdev keycode** を
送る。keymap 解決 (evdev→xkb の **+8** 変換、**Shift の保持**) まで含めて
本物の key event として検証できる。

```bash
cd ~/Compositor
nix develop --command bash scripts/device-verify/session-lock-recovery-vk-check.sh
```

| # | 判定 | 観測 |
|---|---|---|
| 1 | virtual keyboard クライアントが起動する | 状態ファイルに `virtual-keyboard-created` |
| 2 | primary owner で lock して owner が死亡する | `session_lock_owner=primary` → `session_lock_recovery_available=true` |
| 3 | recovery client が owner を引き継ぐ | `session_lock_owner=recovery` / `keymap=true` |
| 4 | token + 余分な1文字を入力できる | 状態ファイルの `typed=` が token長+1 |
| 5 | **Backspace が直前の1文字を削除する** (文字に数えない) | `typed=` が token長+1 → token長 (**減る**) |
| 6 | **Enter が文字数に数えない** ＋ token が一致して unlock | `typed=` が token長のまま / `status=unlocked` / `session_lock_owner=none` |

**前提**: compositor の起動時に `MISTY_IME_CLIENTS` に `fake-ime` の
絶対path が入っていること (未設定だと `zwp_virtual_keyboard_manager_v1` が
広告されない)。また allowlist は **canonical path + device/inode** で解決
されるため、**client binary を rebuild したら compositor を起動し直す** こと
(古い inode のままだと global が広告されない)。

実機客観計測 (2026-12-12, 2画面 DRM / eDP=0,0 1920x1080 + HDMI=192,0
1920x1080): **全項目 PASS**。key trace は
`code=45 action=char:X typed=21` → `code=14 action=backspace typed=20` →
`code=28 action=enter typed=20` となり、**Backspace は文字数を減らし、
Enter は文字数を変えていない** (これが「Enter と Backspace が文字として
カウントされる」バグの修正の直接証拠)。

実機客観計測 (2026-12-07, 2画面 DRM / eDP=0,0 1920x1080 + HDMI=1920,0
1920x1080): **判定6項目すべて PASS**。primary owner で lock した直後の
snapshot は `session_lock_owner=primary`、owner を kill すると
`session_locked=true` を保ったまま `session_lock_recovery_available=true`、
recovery client は `session_lock_owner=recovery` /
`session_lock_owner_generation=3` / `session_lock_recovery_available=false`
へ引き継ぎ、recovery client を kill しても `session_locked=true` のまま
`session_lock_recovery_available=true` へ戻り、正しい token では
`session_locked=false` / `session_lock_owner=none` へ復帰、誤 token は
`status=rejected` で `session_locked=true` のまま維持された。

## XWayland HiDPI scaling (D-5) の客観検証

`xwayland-hidpi-check.sh` は **X11 client space が出力 scale に追従する** かを
実機で客観検証する。物理ポインタも目視も不要 (X11 screen の pixel サイズ・mm・
DPI と XSettings は X11 core protocol を直接叩いて観測する)。

前提は compositor が **Xwayland 付きで起動している** こと (既定) と、`python3`
と `Xwayland` が PATH にあること。プローブは
[`scripts/x11-hidpi-probe.py`](../../scripts/x11-hidpi-probe.py) を使う
(`xprop` / `xdpyinfo` が無くても動く)。

採用モデルは **mutter と同じ Model B** — X11 client space = **logical × scale**。
client scale は `ceil(max 出力scale)` (最低1)。

| # | 判定 | 観測 |
|---|---|---|
| 1 | `/api/xwayland` が HiDPI の実効値を公開する | `hidpi` / `clientScale` / `dpi` |
| 2 | API の DPI が `96 × clientScale` | `/api/xwayland` の `dpi` |
| 3 | X11 screen の pixel サイズが `全出力のlogical bbox × clientScale` | プローブの `screenPx` と `GET /api/outputs` の `x`/`y`/`w`/`h` |
| 4 | X11 screen の DPI (mm から算出) が `96 × clientScale` | プローブの `dpi` |
| 5 | XSettings の `Xft/DPI` が `96 × clientScale` (スケール済みDPI) | プローブの `xftDpi` |
| 6 | XSettings の `Gdk/UnscaledDPI` が 96 のまま (GTK3 の二重スケール防止) | プローブの `gdkUnscaledDpi` |
| 7 | XSettings の `Gdk/WindowScalingFactor` が `clientScale` | プローブの `gdkWindowScalingFactor` |
| 8 | runtime の scale 変更で X11 screen / XSettings が追随する | 変更中の連続プローブで `xftDpi` が目標値に到達し、`screenPx` も bbox×clientScale に一致 |
| 9 | 元の scale へ戻せる (revert可能) | client の `restored=true` ＋ 復元後に DPI が元へ戻る |

判定3の X11 screen サイズは **先頭の出力ではなく全出力の union** で判定する
(実機は eDP + HDMI の2出力)。X11 client space は logical 空間全体の
`clientScale` 倍なので、bbox 全体を `clientScale` 倍したものが screen
サイズになる。

判定8・9 は `wlr-output-management-v1` の scale 変更を使う。client binary は
実機で `cargo build --release --features drm --example fake-output-mgmt` して
使う (`MISTY_OUTPUT_MGMT_BIN` で上書き可)。

**注意**: `fake-output-mgmt` は wayland-client を **dlopen** するため、
`libwayland-client.so.0` が探索できないと
`The wayland library could not be loaded` で起動に失敗する。スクリプトは
起動前に `nix develop` の `LD_LIBRARY_PATH` を取得して export する
(`MISTY_CLIENT_LD_LIBRARY_PATH` で明示指定もできる)。

**制限**: Xwayland の server DPI (`-dpi`) は **spawn 時固定** のため、runtime の
scale 変更では X11 screen の **mm 由来DPI** は追従しない (mm は pixel サイズに
追随するため、DPI は spawn 時の値のままになる)。DPI を参照するアプリ
(libXft / GTK3) は XSettings (`Xft/DPI` / `Gdk/*`) を見るのでこちらは
追従する。起動時から scale>1 の場合は `-dpi 96×scale` が渡るため mm 由来DPI
も正しい。

| 環境変数 | 意味 |
|---|---|
| `MISTY_HIDPI_RUNTIME=0` | runtime の scale 変更判定 (8・9) を省略する |
| `MISTY_HIDPI_HEAD_INDEX=N` | 対象のhead (active head の並び、0始まり) を指定する (既定0 = eDP) |
| `MISTY_HIDPI_HOLD_SECS=N` | 適用後・復元前の保持秒数 (この間だけ変更された scale で X11 を観測する。既定4) |
| `MISTY_CLIENT_LD_LIBRARY_PATH=path` | client binary 用の `LD_LIBRARY_PATH` (libwayland-client の探索パス) |
| `MISTY_WAYLAND_DISPLAY=name` | client binary が接続する Wayland socket (既定 `wayland-misty-0`) |

スクリプトは最後に元のscaleへ戻すため、**恒久的な状態変更は残さない**。

## XWayland HiDPI scaling (D-5) の目視検証

`xwayland-hidpi-manual.sh` は **X11 アプリの文字が HiDPI に追従する** ことを
目視で確認するためのスクリプトで、**1コマンド**で手順を自動進行する。
ユーザーが行う操作は **「画面を見て Enter」の2回** だけ。

```bash
cd ~/Compositor
nix develop --command bash scripts/device-verify/xwayland-hidpi-manual.sh
```

| ステップ | スクリプトが行うこと | 画面で見るべきこと |
|---|---|---|
| [1] | 出力scale=1 のまま X11クライアント (`xterm`) を起動する | 文字が小さい (96dpi 前提) こと、他の文字と並べたときの基準になる |
| [2] | 出力scaleを 2 にして `xterm` を **起動し直す** (DPI は起動時に決まるため) | 文字が [1] の **ちょうど2倍** になっていること。**同じ大きさのまま**なら「X11 アプリが HiDPI を無視」、**4倍**なら「二重スケール」 |
| [3] | `xterm` を終了し、scale を 1 へ戻す | (画面変化なし。恒久的な変更を残さない) |

| 環境変数 | 意味 |
|---|---|
| `MISTY_XTERM_BIN=path` | X11クライアントの binary (既定: PATH → `/nix/store/*-xterm-*/bin/xterm` の順で探す) |
| `MISTY_XTERM_FONT=name` | `xterm` のフォント (既定 `monospace`) |
| `MISTY_XTERM_FONT_SIZE=N` | `xterm` のフォントサイズ (pt, 既定10) |
| `MISTY_HIDPI_HEAD_INDEX=N` | scale を変更する head (active head の並び、0始まり) を指定する (既定0 = eDP) |
| `MISTY_CLIENT_LD_LIBRARY_PATH=path` | client binary 用の `LD_LIBRARY_PATH` (libwayland-client の探索パス) |
| `MISTY_WAYLAND_DISPLAY=name` | client binary が接続する Wayland socket (既定 `wayland-misty-0`) |

**注意**: 既に起動している X11 アプリは、実行中に DPI が変わっても追従しない
(libXft は起動時に DPI を読む)。そのためスクリプトは scale 変更後に
`xterm` を起動し直す。GTK3 は `Gdk/UnscaledDPI` / `Gdk/WindowScalingFactor`
を XSettings で受け取るため、X11 アプリの中でも **runtime 変更に追従する**
数少ない toolkit である。

**注意**: `fake-output-mgmt` は wayland-client を **dlopen** するため、
`libwayland-client.so.0` が探索できないと起動に失敗する。スクリプトは
起動前に `nix develop` の `LD_LIBRARY_PATH` を取得して export する
(`MISTY_CLIENT_LD_LIBRARY_PATH` で明示指定もできる)。また開発シェルの
`WAYLAND_DISPLAY` は実機の socket ではないため、接続先は
`MISTY_WAYLAND_DISPLAY` (既定 `wayland-misty-0`) で明示する。

## screencopy の制約
`grim` 等の screencopy は compositor に「全画面damageで描画せよ」と強制する
(`render_drm_frame` の `needs_capture=true` → `damage=vec![full]`)。全画面
damage の場合だけ出力絶対damageと dest-relative damage が同一の描画結果に
なるため、**スクリーンショットだけ比較しても点滅の差分は原理的に検出
できない**。

実機での点滅判定は「部分damageが起きている状態での目視」が正であり、
上のスクリプトは背景色が透けていないことの補助に留まる。回帰は
`src/render.rs` の unit テスト
(`absolute_damage_collapses_the_gles_draw_rect` /
`absolute_damage_matches_relative_damage_only_for_full_output_damage`) で
固定している。
