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
| mako | 通知 / D-Bus `org.freedesktop.Notifications`, wlr-layer-shell | **PASS (3/0)** | D-Bus 通知受理、eDP に `namespace=notifications`, `layer=top`, `320x64`, anchor top+right の layer surface、`/api/input` forwarded click で dismiss (`/api/layers=[]`) |
| foot 1.28.0 | 端末 / xdg-shell | **PASS** | Atlas の terminal tile (1904x1064, eDP) と standard セッションの soak で多数回生成・タイル配置・削除。CLI (`make` 等) は端末内で通常実行可能 (foundation: 端末自体は Wayland client `foot`) |
| kitty | 端末 / xdg-shell | 未検証 | 実機に導入済み。client matrix で確認予定 |
| wofi 1.5.3 | ランチャー / wlr-layer-shell | **PASS** | `Super+A` で起動、`namespace=wofi`, `layer=top`, `960x432`, `keyboard=exclusive`。Atlas の `MISTY_LAUNCHER` 差し替え経由で起動 |
| fuzzel | ランチャー / wlr-layer-shell | 未検証 | 実機に導入済み |
| Firefox | ブラウザ / xdg-shell, Wayland | **PASS (host 検証 10/0)** | misty-web host から dashboard URL を起動。HDMI 出力固定、fullscreen、Ctrl+W 消費、閉じた後の自動再起動、host 終了時の child 停止を確認。dashboard の bridge 接続とテーマ変更 API は外部ページ側 JS |
| fcitx5 5.1.23 + mozc | IME / text-input-v3, input-method-v2, virtual-keyboard | **PASS (6/0, overlay)** | `MISTY_IME_CLIENTS` に実体 binary を指定。overlay `<input>` focus で `overlayIme.active=true`, `server.activeTextInput=overlay`, `keyboard_grabbed=true`、English tap 1 文字、mozc Japanese tap +3 UTF-8 bytes。kitty/Firefox/GTK の通常テキスト入力欄は未検証 |
| swaybg | 壁紙 / wlr-layer-shell background | E2E headless で確認、実機今回は未再実行 | headless E2E で `layer=background` と geometry を確認。実機 2画面での常駐は matrix で再確認 |
| swaylock | セッションロック / ext-session-lock | 未検証 (実クライアント) | protocol は fake client + unit/E2E で検証済み。実 swaylock + PAM は実機未実施 |
| swayidle | アイドル / ext-idle-notify, idle-inhibit | 未検証 (実クライアント) | idle-inhibit と DPMS は API/E2E/実機ログで確認。実 swayidle 常駐は未実施 |
| grim 1.5 | スクリーンショット / wlr-screencopy | **PASS** | DRM 実機で eDP/HDMI の `grim -o` が 1920x1080 PNG / PPM を取得。atomic save で `-t ppm` と拡張子の挙動差あり |
| slurp | 領域選択 / wlr-screencopy + layer overlay | 未検証 | 実機に導入済み |
| wl-clipboard (wl-copy/wl-paste) | クリップボード / wl_data_device | 未検証 (今回の実機 matrix) | XWayland 選択連携の unit/E2E は既存。実機で wl-copy/wl-paste を確認予定 |
| Xwayland | X11 互換 / xwm | 既存の実機検証済み | `xeyes` 等の X11 窓・HiDPI・selection の既存検証記録あり。今回の Atlas セッションでは未再実行 |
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
2. DRM compositor を起動し、`scripts/device-verify/` の互換性チェック (実装予定) または
   各クライアントの起動確認を行う。
3. `/api/layers`、`/api/outputs` (`usable*`)、`/api/windows`、`/api/errors`、`grim -o`、
   クライアント側のクリック/入力結果を記録する。
4. 結果をこの表に追記する。PASS / FAIL / SKIP と、実機・ビルド・日時・制限を明記する。
