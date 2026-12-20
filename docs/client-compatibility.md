# 外部クライアント互換性マトリクス

Misty は外部ソフトウェアを同梱・転載・submodule 化しない。ユーザーが個人のデマンドに
応じて他の Repository や distro package からクライアントを借用し、Misty 上で動かせる
ことを目標とする。この文書は、参照実機での実測結果と未検証項目を記録する。

- 参照実機: NixOS (`x86_64-linux`), 2画面 DRM (eDP 1920x1080 + HDMI 1920x1080),
  `/dev/dri/card1`, release DRM build / `programs.misty` systemd session
- 検証方針: クライアント固有のコア改造を要求しない。標準プロトコル、設定 JS、HTTP bridge、
  window rule のみを使う。バイナリが無い環境では SKIP し、SKIP を PASS と記録しない。
- 最終更新: 2026-12-20

## マトリクス

| クライアント | 種別 / 主なプロトコル | 状態 | 実測・備考 |
|---|---|---|---|
| Waybar 0.15.0 | バー / wlr-layer-shell, xdg-output, GTK | **PASS (実機 9/0)** | 両画面に `top` / `1920x32` / `exclusive_zone=32` の layer surface を生成し描画。commit で `/api/outputs` と `Misty.output().usable` が即時更新され、2画面とも local 座標 (`usableX=0, usableY=32, usableW=1920, usableH=1048`) になる。`__misty_on_layout` の第2引数 `output.usable*` を使って foot が y=8 → y=40 へ再配置され、Waybar 停止で y=8 に復帰。`forward:true` click で custom module の `on-click` が発火 (`/api/errors` 0)。popup/tooltip/context menu、出力別設定/margin、workspaces module (`ext-workspace-v1`) は未検証 |
| mako | 通知 / D-Bus `org.freedesktop.Notifications`, wlr-layer-shell | **PASS (3/0 + 複数通知)** | D-Bus 通知受理、eDP に `namespace=notifications`, `layer=top`, `320x64`, anchor top+right の layer surface、`/api/input` forwarded click で dismiss (`/api/layers=[]`)。`client-compat-check.sh` で 2 通知が同一 layer surface に積み上がり (`h 76 -> 152`)、forwarded click で順に dismiss されることを確認 |
| foot 1.28.0 | 端末 / xdg-shell | **PASS** | Atlas の terminal tile (1904x1064, eDP) と standard セッションの soak で多数回生成・タイル配置・削除。CLI (`make` 等) は端末内で通常実行可能 (foundation: 端末自体は Wayland client `foot`) |
| kitty | 端末 / xdg-shell | **PASS (起動/終了)** | `client-compat-check.sh` で 2 出力 1920x1080 の Misty 上に xdg-shell 窓を map し、プロセス終了で窓が消えることを確認。端末内 CLI の対話操作は未検証 |
| wofi 1.5.3 | ランチャー / wlr-layer-shell | **PASS (起動/Esc/終了)** | `Super+A` で起動、`namespace=wofi`, `layer=top`, `960x432`, `keyboard=exclusive`。クリックなしでキーボードフォーカスを取得する修正 (`795ac34`) 後、`client-compat-check.sh` の forwarded Escape key で layer を閉じられることを確認。Atlas の `MISTY_LAUNCHER` 差し替え経由でも起動。候補選択によるアプリ起動は未検証 |
| fuzzel | ランチャー / wlr-layer-shell | **PASS (起動/Esc/終了)** | `client-compat-check.sh` で `namespace=launcher`, `layer=overlay`, `keyboard=exclusive` の layer surface を確認。forwarded Escape key で layer を閉じ、終了で消えることを確認。候補選択によるアプリ起動は未検証 |
| Firefox | ブラウザ / xdg-shell, Wayland | **PASS (host 検証 10/0)** | misty-web host から dashboard URL を起動。HDMI 出力固定、fullscreen、Ctrl+W 消費、閉じた後の自動再起動、host 終了時の child 停止を確認。dashboard の bridge 接続とテーマ変更 API は外部ページ側 JS |
| fcitx5 5.1.23 + mozc | IME / text-input-v3, input-method-v2, virtual-keyboard | **PASS (6/0, overlay)** | `MISTY_IME_CLIENTS` に実体 binary を指定。overlay `<input>` focus で `overlayIme.active=true`, `server.activeTextInput=overlay`, `keyboard_grabbed=true`、English tap 1 文字、mozc Japanese tap +3 UTF-8 bytes。kitty/Firefox/GTK の通常テキスト入力欄は未検証 |
| swaybg | 壁紙 / wlr-layer-shell background | **PASS (起動/終了)** | 実機 2 出力で `namespace=wallpaper`, `layer=background`, 1920x1080 の surface を確認し、終了で除去されることを確認。`client-compat-check.sh` の一時 PNG 経路は grim 必須 |
| swaylock | セッションロック / ext-session-lock | 未検証 (実クライアント) | protocol は fake client + unit/E2E で検証済み。実 swaylock + PAM は session をロックするため自動チェック対象外 |
| swayidle | アイドル / ext-idle-notify, idle-inhibit | **PASS (常駐確認)** | `client-compat-check.sh` で `swayidle -w timeout 3600` が ext-idle-notify 接続後も常駐することを確認。実際の idle timeout 発火は未検証 |
| grim 1.5 | スクリーンショット / wlr-screencopy | **PASS** | DRM 実機で eDP/HDMI の `grim -o` が 1920x1080 PNG / PPM を取得。`client-compat-check.sh` でも両出力のサイズ一致を確認。headless backend は描画出力なしのため SKIP |
| slurp | 領域選択 / wlr-screencopy + layer overlay | SKIP (自動化対象外) | 実機に導入済み。対話的な領域選択は自動チェックしない |
| wl-clipboard (wl-copy/wl-paste) 2.3.0 | クリップボード / wl_data_device | **PASS (grid セッション)** | `client-compat-check.sh` で `wl-copy --foreground` → `wl-paste` の round-trip を確認 (前後に既存クリップボードを保存/復元)。wl-clipboard 2.3 は focus 取得用に補助 toplevel を作るため、全 window を隠すメニュー専用レイアウトでは `set_selection` が focus を得られず失敗する |
| Xwayland | X11 互換 / xwm | **PASS (capability + 既存実機検証)** | `client-compat-check.sh` で binary と `xwayland` capability を確認。既存の実機 `xeyes` / HiDPI / Wayland↔X selection 検証記録あり |
| wlogout | セッション UI / wlr-layer-shell | 未導入 | 外部から借用可能。core に同梱しない |

## この評価で確認したこと

- `mako`、`wofi`、`foot`、`fcitx5`、`Firefox` は Misty の設定・標準プロトコル・bridge だけで
  動作した。クライアント固有の core hack は追加していない。
- `Waybar` で見つかった exclusive zone の動的反映漏れ・`Misty.outputs()[].usableX` の
  global 座標・layout hook の usable 未伝達は修正済み (`81f3a19`)。fake-layer-shell と
  headless E2E の回帰テストに加え、実機の Waybar v0.15.0 で 2 画面・commit/destroy・
  窓の再レイアウト・click を **PASS=9 / FAIL=0** で確認した。残る Waybar の
  popup/tooltip/workspaces は P0/P1 の追加検証項目。
- `Misty-Ecosystem` の公開や単一リポジトリの維持は Core 1.0 の条件ではない。ユーザーが
  各クライアントを別 Repository から導入し、`MISTY_TEMPLATE_DIR` や window rule / bridge で
  組み合わせる。コアはそのための標準プロトコル・設定契約・検証結果を提供する。

## 再検証の手順

1. クライアントをユーザー側で導入する (コア repo へ vendoring しない)。
2. compositor を起動し (DRM または新規 binary の headless 検証セッション)、
   `bash scripts/device-verify/client-compat-check.sh` を実行する。
   未導入バイナリと対話操作 (swaylock/slurp/Firefox 等) は SKIP になり、SKIP は
   PASS と記録しない。通常は新規窓が focus を得られるレイアウトで実行する。
   headless では grim / swaybg の描画確認が SKIP になる。
3. `/api/layers`、`/api/outputs` (`usable*`)、`/api/windows`、`/api/errors`、`grim -o`、
   クライアント側のクリック/入力結果を記録する。
4. 結果をこの表に追記する。PASS / FAIL / SKIP と、実機・ビルド・日時・制限を明記する。
   2026-12-20 の検証: 実機 headless 2 出力の新 binary (`795ac34`) + 実クライアントで
   **PASS=22 / FAIL=0 / SKIP=6** (grim/swaybg は headless のため SKIP)。実機 DRM
   セッションでは grim/swaybg を含む PASS を確認した。
