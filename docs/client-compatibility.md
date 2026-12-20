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
| Waybar 0.15.0 | バー / wlr-layer-shell, xdg-output, GTK | **PASS (実機 9/0 + script Waybar 12項目)** | 両画面に `top` / `1920x32` / `exclusive_zone=32` の layer surface を生成し描画。commit で `/api/outputs` と `Misty.output().usable` が即時更新され、2画面とも local 座標 (`usableX=0, usableY=32, usableW=1920, usableH=1048`) になる。`__misty_on_layout` の第2引数 `output.usable*` を使って foot が y=8 → y=40 へ再配置され、Waybar 停止で y=8 に復帰。`forward:true` click で custom module の `on-click` が発火 (`/api/errors` 0)。追加検証 (隔離 headless 2 出力): tooltip を hover すると `zwlr_layer_surface_v1.get_popup` → `xdg_popup` が configure (例 `137x46`) され leave で破棄、右クリックで context menu の `xdg_popup` が configure (例 `191x38`) されて項目クリックが `menu-actions` のコマンドを実行し Waybar は生存。出力別 JSON 配列で出力ごとに異なる `height`/`margin` を設定でき、例: top `height=32,margin-top=4` → layer y=4/h=32/exclusive=32/margin.top=4/usableY=36、bottom `height=40,margin-bottom=10` → y=1030/h=40/exclusive=40/margin.bottom=10/usableH=1030。`MISTY_SCALE=1.5` の隔離 compositor で出力 logical `1280x720/scale=1.5`、Waybar layer `1280x32`、`wl_output.scale(2)` / `set_buffer_scale(2)` / buffer `2560x64` を確認。Waybar 自身は `keyboard_interactivity=none` を要求し、バー/メニューはポインタ駆動でキーボード event は届かない (Waybar の仕様)。workspaces module (`ext/workspaces`) は 2026-12-20 に `ext-workspace-v1` を実装して隔離 headless の実 Waybar 0.15.0 で確認: manager bind、group への `output_enter`、workspace 0..9 の `id`/`name`/`coordinates`/`state(active)`/`capabilities` 受信、workspace ボタン click が `ext_workspace_handle_v1.activate()` + `manager.commit()` を送って `/api/state.workspace=1` へ切替、server からの active state 更新と bar の再描画 (`damage`) を確認 (`/api/errors` 0) |
| mako | 通知 / D-Bus `org.freedesktop.Notifications`, wlr-layer-shell | **PASS (3/0 + 複数通知)** | D-Bus 通知受理、eDP に `namespace=notifications`, `layer=top`, `320x64`, anchor top+right の layer surface、`/api/input` forwarded click で dismiss (`/api/layers=[]`)。`client-compat-check.sh` で 2 通知が同一 layer surface に積み上がり (`h 76 -> 152`)、forwarded click で順に dismiss されることを確認 |
| foot 1.28.0 | 端末 / xdg-shell | **PASS** | Atlas の terminal tile (1904x1064, eDP) と standard セッションの soak で多数回生成・タイル配置・削除。CLI (`make` 等) は端末内で通常実行可能 (foundation: 端末自体は Wayland client `foot`) |
| kitty 0.49.2 | 端末 / xdg-shell, text-input-v3 | **PASS (起動/終了 + IME)** | `client-compat-check.sh` で 2 出力 1920x1080 の Misty 上に xdg-shell 窓を map し、プロセス終了で窓が消えることを確認。fcitx5 + mozc の通常 text-input-v3 経路でも日本語確定を確認 (IME 行参照)。端末内 CLI の対話操作は未検証 |
| wofi 1.5.3 | ランチャー / wlr-layer-shell | **PASS (起動/Esc/終了/候補起動)** | `Super+A` で起動、`namespace=wofi`, `layer=top`, `960x432`, `keyboard=exclusive`。クリックなしでキーボードフォーカスを取得する修正 (`795ac34`) 後、`client-compat-check.sh` の forwarded Escape key で layer を閉じられることを確認。隔離 `XDG_DATA_*` に一時 `.desktop` を置いた検証で、キーボード `Enter` (keycode 36) で選択アプリが起動し layer が消えること、候補のダブルクリック (wofi 1.5.3 既定の `single_click=false` のため単クリックは選択のみ; レイヤー local y=45 付近) で対象アプリが起動することを確認。Atlas の `MISTY_LAUNCHER` 差し替え経由でも起動 |
| fuzzel 1.15.0 | ランチャー / wlr-layer-shell | **PASS (起動/Esc/終了/候補起動)** | `client-compat-check.sh` で `namespace=launcher`, `layer=overlay`, `keyboard=exclusive` の layer surface を確認。forwarded Escape key で layer を閉じ、終了で消えることを確認。一時 `.desktop` 2 件を置いた隔離検証で、`Down` (keycode 116) + `Enter` が2件目だけを起動して layer が消えること、`--anchor=top-left --x-margin=80 --y-margin=80 --lines=1 --hide-prompt` の候補クリックが対象アプリを起動することを確認 |
| Firefox 157.0.1 | ブラウザ / xdg-shell, Wayland, text-input-v3 | **PASS (host 10/0 + 通常 text-input IME)** | misty-web host から dashboard URL を起動。HDMI 出力固定、fullscreen、Ctrl+W 消費、閉じた後の自動再起動、host 終了時の child 停止を確認。dashboard の bridge 接続とテーマ変更 API は外部ページ側 JS。通常 Wayland text-input-v3 経路は fcitx5 + mozc で確認 (IME 行参照) |
| fcitx5 5.1.23 + mozc | IME / text-input-v3, input-method-v2, virtual-keyboard | **PASS (overlay 6/0 + kitty/GTK/Firefox 3/0)** | `MISTY_IME_CLIENTS` に実 ELF (`/nix/store/iwsqpszillk2zaaw4458gvs35kj0gxkp-fcitx5-5.1.23/bin/fcitx5`) を指定し、実体 wrapper `/run/current-system/sw/bin/fcitx5` を隔離 `XDG_CONFIG_HOME` + private `dbus-run-session` で起動。overlay `<input>` focus で `overlayIme.active=true`, `server.activeTextInput=overlay`, `keyboard_grabbed=true`、English tap 1 文字、mozc Japanese tap +3 UTF-8 bytes。実アプリ 3 種の通常 text-input-v3 (`GTK_IM_MODULE` / `QT_IM_MODULE` / `XMODIFIERS` を unset): kitty 0.49.2 は `a` の後 mozc `あ` + Enter で子プロセス stdin に `b'\xe3\x81\x82\n'` (Enter 2回: preedit commit と改行)、GTK entry (zenity 4.2.2) は `あ\n` 出力、Firefox 157.0.1 は `WAYLAND_DEBUG=1` ログで `commit_string("あ")` と `set_surrounding_text("aあ", 4, 4)` を確認 (document.title は入力値を反映しなかったため DOM title ではなく protocol ログで判定) |
| swaybg | 壁紙 / wlr-layer-shell background | **PASS (起動/終了)** | 実機 2 出力で `namespace=wallpaper`, `layer=background`, 1920x1080 の surface を確認し、終了で除去されることを確認。`client-compat-check.sh` の一時 PNG 経路は grim 必須 |
| swaylock (swaylock-effects 1.7.0.0) | セッションロック / ext-session-lock | **部分検証 (実 DRM 手動確認待ち)** | 実クライアントは `/etc/profiles/per-user/luke/bin/swaylock` が解決する `/nix/store/1kkjijzp05zfm2kiqd5k7vai0rds2sw8-swaylock-effects-1.7.0.0/bin/swaylock`。隔離 winit + `MISTY_SESSION_LOCK_CLIENTS` に実 ELF + 検証専用 PAM mock (`LD_PRELOAD`) で `lock` 要求 → `get_lock_surface` → `configure(1280,800)` → ack/attach/commit まで進むことを確認したが、Misty の winit locked render は物理 present evidence を追加しない設計のため 2 秒 deadline で `finished` になり `session_locked=true` まで確定しない。隔離 headless は描画・present がなく、swaylock-effects が lock 前に `zwlr_screencopy_manager_v1.capture_output` を待つため lock 要求まで到達しない。現行 Ly DRM session は `/etc/nixos/configuration.nix` に `MISTY_SESSION_LOCK_CLIENTS` が無く session-lock global が fail-closed で無効のため、ユーザーセッションを守る目的でロックしていない。実ロック/解除は DRM session で allowlist と実パスワード入力を使う手動確認が必要 (手順は [device-testing.md](device-testing.md) と `client-compat-check.sh` の `MISTY_COMPAT_SWAYLOCK_MANUAL=1` を参照) |
| swayidle | アイドル / ext-idle-notify, idle-inhibit | **PASS (常駐確認)** | `client-compat-check.sh` で `swayidle -w timeout 3600` が ext-idle-notify 接続後も常駐することを確認。実際の idle timeout 発火は未検証 |
| grim 1.5 | スクリーンショット / wlr-screencopy | **PASS** | DRM 実機で eDP/HDMI の `grim -o` が 1920x1080 PNG / PPM を取得。`client-compat-check.sh` でも両出力のサイズ一致を確認。headless backend は描画出力なしのため SKIP |
| slurp | 領域選択 / wlr-screencopy + layer overlay | SKIP (自動化対象外) | 実機に導入済み。対話的な領域選択は自動チェックしない |
| wl-clipboard (wl-copy/wl-paste) 2.3.0 | クリップボード / wl_data_device | **PASS (grid セッション)** | `client-compat-check.sh` で `wl-copy --foreground` → `wl-paste` の round-trip を確認 (前後に既存クリップボードを保存/復元)。wl-clipboard 2.3 は focus 取得用に補助 toplevel を作るため、全 window を隠すメニュー専用レイアウトでは `set_selection` が focus を得られず失敗する |
| Xwayland | X11 互換 / xwm | **PASS (capability + 既存実機検証)** | `client-compat-check.sh` で binary と `xwayland` capability を確認。既存の実機 `xeyes` / HiDPI / Wayland↔X selection 検証記録あり |
| wlogout | セッション UI / wlr-layer-shell | 未導入 | 外部から借用可能。core に同梱しない |

## この評価で確認したこと

- `mako`、`wofi`、`fuzzel`、`foot`、`kitty`、`fcitx5`、`Firefox` は Misty の設定・
  標準プロトコル・bridge だけで動作した。クライアント固有の core hack は追加していない。
- `Waybar` で見つかった exclusive zone の動的反映漏れ・`Misty.outputs()[].usableX` の
  global 座標・layout hook の usable 未伝達は修正済み (`81f3a19`)。fake-layer-shell と
  headless E2E の回帰テストに加え、実機の Waybar v0.15.0 で 2 画面・commit/destroy・
  窓の再レイアウト・click を **PASS=9 / FAIL=0** で確認した。追加で 2026-12-20 に
  実クライアントの tooltip/context menu popup、複数出力設定/margin、fractional scale
  (隔離 headless `MISTY_SCALE=1.5`)、`keyboard_interactivity=none` の動作を確認した。
- Waybar の workspaces module (`ext/workspaces`) 向けに標準プロトコル
  `ext-workspace-v1` を実装し、実 Waybar 0.15.0 が workspace 一覧を受信して
  ボタンクリックで Misty の workspace を切り替えられることを確認した。
- ランチャーは wofi 1.5.3 の `Enter` / ダブルクリックと fuzzel 1.15.0 の `Down+Enter` /
  クリック選択から実際の `.desktop` 起動まで動作した。Wayland フォーカス取得は
  `795ac34` の `keyboard_interactivity=exclusive` 修正が前提になる。
- 実アプリ IME は fcitx5 5.1.23 実 ELF + mozc を隔離 `XDG_CONFIG_HOME` と private DBus で
  起動し、kitty / GTK entry (zenity) / Firefox の通常 text-input-v3 で日本語確定を確認した。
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
   - fractional scale の隔離確認は `MISTY_BIN` (実 compositor binary) を指定すると実行される。
   - 実アプリ IME は隔離 session (2 出力、`MISTY_IME_CLIENTS` に fcitx5 の実 ELF) で
     `MISTY_COMPAT_IME=1` を付ける。GTK entry 検証には `MISTY_ZENITY` で binary path を
     指定できる (PATH に zenity が無い環境向け)。
   - swaylock の実クライアント manual check は、DRM session で
     `MISTY_SESSION_LOCK_CLIENTS` に実 swaylock 実行ファイルを設定したうえで
     `MISTY_COMPAT_SWAYLOCK_MANUAL=1` を付け、パスワード入力で解除する
     (`MISTY_COMPAT_SWAYLOCK_TIMEOUT` で解除待ち秒数を変更可能)。
3. `/api/layers`、`/api/outputs` (`usable*`)、`/api/windows`、`/api/errors`、`grim -o`、
   クライアント側のクリック/入力結果を記録する。
4. 結果をこの表に追記する。PASS / FAIL / SKIP と、実機・ビルド・日時・制限を明記する。
   2026-12-20 の検証: 実機 headless 2 出力の新 binary (`795ac34`) + 実クライアントで
   **PASS=22 / FAIL=0 / SKIP=6** (grim/swaybg は headless のため SKIP)。実機 DRM
   セッションでは grim/swaybg を含む PASS を確認した。同日の追加検証 (隔離 headless
   2 出力 1920x1080、system profile binary、private `dbus-run-session`) では
   **PASS=36 / FAIL=0 / SKIP=4** (SKIP は grim/swaybg の headless 描画なし、swaylock
   の実 DRM 手動確認、slurp 対話操作)。`/api/errors` 0、終了後 windows/layers 0。
