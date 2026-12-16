# Nexus Compositor (仮称) — 分割方針決定前の詳細リファレンス

> **アーカイブ**: この文書は「コアをタイル配置＋タイル内容のカスタマイズに純化し、
> バー・通知・外部ブラウザを外部プロジェクトへ移行する」方針を決める**前**の
> 詳細リファレンスです。現行の方針はルートの [README.md](../../README.md) を参照。
> 環境変数・ビルド・機能一覧などの詳細は引き続きこの文書が正です。

Web-Driven, Visual-Art Wayland Compositor powered by Rust & Web Technologies

デスクトップ全体を一つのインタラクティブなキャンバスとして、HTML/CSS/JSで
操作感やデザイン自体をプログラミングできるWaylandコンポジタ。
JS単一言語で配置・アニメ・装飾・UIを即時リロードし、失敗時は内蔵フォールバックで安全に動く。

## ドキュメント

- [テンプレート](../../docs/templates.md) — 作品単位の作り方・選び方・探索順
- [ロードマップ (統合版)](../../docs/roadmap.md) — 優先順位・依存関係・マイルストーン・状態一覧
- [実機入力検証手順](../../docs/input-verification.md) — 未検証の入力経路 (absolute device / grab / popup / layer-shell / IME候補窓)
- [HTML/CSS の使い方](../../docs/html-css.md) — 内蔵(Blitz: 本物CSS) と 外部ブラウザ(フルHTML/CSS/JS)
- [Atlas (既定テンプレート)](../../templates/atlas/README.md) — 白黒ダッシュボード/ワークスペース/タイルの操作
- [Standard (最小テンプレート)](../../templates/standard/README.md)
- [JS API リファレンス](../../docs/js-api.md)
- [Atlas タイルウィンドウ設計](../../docs/atlas-tile-window.md)

## 起動方法

```bash
# 開発環境 (Rust / Wayland / Mesa / weston・foot・alacritty・swaybg等)
nix develop

# 起動 (親Wayland上に実画面大で開く。ソケット: wayland-nexus-0)
# 既定テンプレートは Atlas (templates/atlas/README.md)。設定が無くても内蔵。
cargo run

# テンプレート/サンプルの指定
NEXUS_TEMPLATE=standard cargo run            # 最小タイリング + 外部ランチャー
nexus-compositor --template atlas            # CLI でも指定可
NEXUS_CONFIG=examples/grid.js cargo run      # 単発の機能サンプル

# 別ターミナルでクライアントを出す
WAYLAND_DISPLAY=wayland-nexus-0 foot
WAYLAND_DISPLAY=wayland-nexus-0 swaybg -c 202830   # layer-shell背景
```

ネスト実行時は親コンポジタがSuper系を横取りするため、Nexusウィンドウに
フォーカスを当てて **Ctrl+Alt+?** を使う。実機直起動 (Phase 5) ではSuper系が使える。

### 環境変数

| 変数 | 用途 |
|---|---|
| `NEXUS_CONFIG` | JS設定ファイルのパス (既定の解決順より優先) |
| `NEXUS_TEMPLATE` | 使用テンプレート名 (既定 `atlas`)。`--template` でも指定可 |
| `NEXUS_TEMPLATE_DIR` | テンプレート探索ディレクトリ (コロン区切りで複数可) |
| `NEXUS_CONFIG_WATCH` | `1` で設定ファイルを自動リロード (既定 `1`) |
| `NEXUS_SOCKET` | Waylandソケット名 (既定 `wayland-nexus-0`。e2eの並列実行用) |
| `NEXUS_BRIDGE_PORT` | HTTPブリッジのポート (既定3939) |
| `NEXUS_BRIDGE_SOCK` | HTTPブリッジのunix socket (既定 `$XDG_RUNTIME_DIR/nexus-bridge.sock`) |
| `NEXUS_BRIDGE_TOKEN` | 設定時は **全 `/api/*` と `/events`** に `X-Nexus-Token` / `Authorization: Bearer` 必須 (未設定なら自動生成) |
| `NEXUS_BRIDGE_INSECURE` | `1` で認証を無効化 (テスト専用) |
| `NEXUS_NO_FULLSCREEN` | `1` で起動時フルスクリーン要求を無効化 |
| `NEXUS_NO_XWAYLAND` | `1` でXWayland起動を無効化 (既定は `Xwayland` がPATHにあれば有効) |
| `NEXUS_XWAYLAND_HIDPI` | XWayland HiDPI scaling のポリシー: `auto` (既定) / `on` / `off`。`auto`/`on` は X11 client space を logical × scale (mutter と同じ Model B、client scale = `ceil(max 出力scale)`) にし、scale 1 では従来と不変。`off` は常に無効 |
| `NEXUS_SCALE` | 出力のフラクショナルスケール (既定 `1.0`、0.5〜4.0)。入力座標も自動変換 |
| `NEXUS_OUTPUT` | DRM: 使用する出力 (カンマ区切りの名前/コネクタid/接続順index)。未設定で全出力 |
| `NEXUS_REFRESH` | winit: 出力リフレッシュレートHz (既定 `60`)。DRM: 優先するモードのHz |
| `NEXUS_BACKEND` | `winit` / `drm` / `headless` / `auto` (既定 `auto`)。`auto`は親ディスプレイ無し+`/dev/dri/card*`と`/dev/dri/renderD*`の両方があればDRM |
| `NEXUS_HEADLESS_SIZE` | `headless`: 仮想出力サイズ `WxH` (既定 `1280x800`)。描画は行わない |
| `NEXUS_HEADLESS_OUTPUTS` | `headless`: 仮想出力の個数 (既定1、最大8)。マルチ出力検証用 |
| `NEXUS_HEADLESS_HOTPLUG_CONTROL` | `headless` 専用: ファイルへ仮想出力数 (0〜8) を書き、runtime hotplugを再現する回帰用hook。未設定なら無効 |
| `NEXUS_HEADLESS_RESIZE_CONTROL` | `headless` 専用: ファイルへ `WxH` を書き、output-management外のresize通知を再現する回帰用hook。未設定なら無効 |
| `NEXUS_HEADLESS_SESSION_LOCK_SIMULATE_PRESENT` | `headless` 専用・回帰test opt-in: `1`でsession-lockのvirtual presentをsimulate。physical presentの証拠ではなく、既定は無効 |
| `NEXUS_DRM_DEVICE` | DRMバックエンドで使う `/dev/dri/cardN` を明示 (既定: udevのprimary GPU) |
| `NEXUS_SEAT` | DRM: seat名 (既定 `seat0`)。`NEXUS_DRM_NO_SEAT=1` 時の直接openでも seat garture に使う |
| `NEXUS_DRM_NO_SEAT` | `1` で seat 無しでも `/dev/dri/*` を直接 open する (SSH起動用。VT切替/pause通知は使えない) |
| `NEXUS_DRM_HARDWARE_MODESET` | `1` で `wlr-output-management-v1` の mode変更を **DRM hardware modeset** (kernel atomic commit) する。既定は無効で、その場合のmode変更は `failed` (software fallback)。失敗・timeout時は旧modeへ戻す |
| `NEXUS_DRM_PHYSICAL_OUTPUT_DISABLE` | `1` で `wlr-output-management-v1` の output disable を **connector の物理停止** (kernel atomic commit) する。既定は無効で、その場合のdisable/enableの `Apply` は `failed` (誤ったsuccessを返さない)。headless/winitは常にsoftware相当で成功 |
| `NEXUS_DRM_HARDWARE_TRANSFORM` | `1` で `wlr-output-management-v1` の monitor transform変更を **実出力へ適用** する (180度はprimary planeの `rotation` property、90/270度はrenderer側の回転。primary planeが `rotation` property を持たない場合は180度もrenderer側へ落ちる)。既定は無効で、その場合のtransform変更の `Apply` は `failed` (誤ったsuccessを返さない)。headless/winitは常にsoftware相当で成功 |
| `NEXUS_DPMS_TIMEOUT` | DRM: 無操作で画面を消すまでの秒数 (既定 `300`、`0`で無効)。入力で復帰 |
| `NEXUS_XKB_LAYOUT` / `_VARIANT` / `_OPTIONS` / `_MODEL` / `_RULES` | 起動時のXKB設定。未設定は `XKB_DEFAULT_*` に委ねる |
| `NEXUS_KEY_REPEAT_DELAY` / `_RATE` | キーリピートの開始ms (既定200) と周波数Hz (既定25) |
| `NEXUS_ALLOW_EVAL` | `1` で `/api/eval` を許可 (既定は無効。任意JS実行のため本番では有効化しない) |
| `NEXUS_INSPECT` | `1` でテンプレート開発用インスペクタ HUD を表示 (窓/marks/エラー等) |
| `NEXUS_REDUCE_MOTION` | `1` で `Nexus.reducedMotion()` が true (テンプレートがアニメを抑制) |
| `NEXUS_IME_CLIENTS` | 外部IMEとして許可する実行ファイル (カンマ区切り。項目はPATH上の名前 or 絶対パス)。既定 `fcitx5,fcitx,ibus-daemon,ibus`。canonical path + device/inode + metadataを起動時に固定。空でIME無効 |
| `NEXUS_DATA_CONTROL_CLIENTS` | data-control (クリップボード非フォーカス読取) を許可する実行ファイル (カンマ区切り。PATH上の名前 or 絶対パス)。canonical path + device/inode + metadataを起動時に固定。**未設定なら誰も使えない** (fail-closed) |
| `NEXUS_SESSION_LOCK_CLIENTS` | session-lock を許可する実行ファイル (カンマ区切り。PATH検索名 or 絶対path。`./foo`等の相対path不可)。canonical path + device/inode + metadata (size/mode/owner/ctime) を照合。**未設定なら誰も使えない** (fail-closed) |
| `NEXUS_SESSION_LOCK_RECOVERY_CLIENTS` | 死亡したsession-lock ownerを **引き継ぐ (takeover)** ことを許可する実行ファイル (カンマ区切り。形式は `NEXUS_SESSION_LOCK_CLIENTS` と同じ)。`NEXUS_SESSION_LOCK_CLIENTS` とは別allowlist (画面を奪う操作のため独立に認可)。**未設定なら誰も引き継げない** (fail-closed) |
| `NEXUS_TRUST_CWD` | `1` で作業ディレクトリ相対の設定 (`./nexus.js` 等) を無条件に読込 (既定は自分所有or root所有かつgroup/other書込不可なら読込、他は無視) |
| `NEXUS_JS_TEST` | `1` でJS→foot起動の非同期往復テスト |
| `NEXUS_SESSION_RESTORE` | `1` でセッション復元を有効化 (起動argv/フラグを自動保存、次回起動時に再実行) |
| `NEXUS_SESSION_FILE` | セッションJSONの保存先 (既定 `$XDG_STATE_HOME/nexus/session.json`) |
| `NEXUS_UI_TEST` / `NEXUS_UI_TEST_HTML` | 内蔵HTMLレンダラのPNG出力テスト |
| `RUST_LOG` | ログレベル (例: `RUST_LOG=warn cargo run`) |
| `XCURSOR_THEME` / `XCURSOR_SIZE` | 名前付きカーソルのテーマ・サイズ |

privileged global (IME / data-control / session-lock) の許可項目は、起動時に
PATH検索名または絶対pathからcanonical pathへ解決し、device/inodeと
size/mode/owner/ctimeのmetadata stampへ固定する。各項目は独立して解決され、
1項目の解決失敗で他の項目を無効化しない。global bind時はconnection credentialのPIDを
`/proc/<pid>/exe` で再確認し、同じ全項目を照合する。basenameだけの比較は
行わず、相対path・相対/空のPATH directory・group/other書込可能file・root/current
user以外が所有するfileを拒否する。確実に分離したい実行fileは絶対pathで指定できる。

この許可リストには次の実行境界がある。

- `exec`はconnection credentialのPIDを変えない。global bind前に別binaryへ`exec`すると
  `/proc/<pid>/exe`は新binaryを示し、そのbinaryがallowlistedでなければ拒否される。
  global bind後に`exec`した場合、その接続が既に得たglobal権限は維持される。
- 接続済みのWayland socket/fdを別processへ委譲すると、委譲先も同じconnection権限を
  得る。allowlistは接続単位の判定であり、委譲されたprocessを個別に再判定できない。
  したがって権限を委譲しないhelperだけをallowlistへ追加する。
- PIDは接続credentialから取得し、global bind時に`/proc`で参照する。通常の接続後
  PID再利用は拒否されるが、bind直前にprocessが終了して同じPIDが別processへ
  再利用される短いraceは残る。
- `LD_PRELOAD`、起動前のsame-userによる実行file改変、起動後のprocess内メモリ改変は
  pathname/device/inode方式では判別できない。allowlistは起動時snapshotであり、
  非改変性・コード完全性を証明する境界ではない。

## P0監査と修正状況 (2026-11)

Wayland core・描画・運用を5観点で監査し、優先度付きのP0修正を実装済みです。
自動回帰テストはdebug buildで実行し、実機2画面のDRM/vblank確認は遠隔検証と
ユーザー実操作で別途実施しました。

| 優先度 | 項目 | 実装内容 | 回帰確認 | 残課題 |
|---|---|---|---|---|
| P0 | session-lock | `Idle → Pending → RecoveryPending → Locked` 状態機械。通常描画・通常入力はpending中から停止し、pending中はlock surfaceではなくopaque blackだけを表示。全出力のlock-only frameがpresent境界を越えた後だけ`locked` eventを送り、その次frameからlock surfaceを表示。DRMはvblankだけをphysical present境界として使う。Winitはscan-out通知がないため期限で`finished`、headlessは明示opt-inのprotocol simulatorでありphysical evidenceではない。全出力のblack frameが2秒以内にpresentできなければrequestは`finished`で終了。lock surface未作成やunderlying `wl_surface`破棄、`ext_session_lock_surface_v1` resource単独破棄はopaque black fallback。subsurface descendantの所属とcontent epochを保持し、古いcontentのframe callbackを進めない。source-only viewport寸法とsurface resource単位のconfigure/ackを検証し、denied lock objectのsurface/destroy/disconnectをactive sessionから隔離。pending中のlock destroy/切断はrequestを破棄して再試行可能。locked中の切断はprotocol仕様どおりunlockせずblack fallbackでlocked維持。lock中のscreencopy requestはunlockまで保留せず現在のlock frameを即時返す。DRMはlock scene textureから直接copyし、Winitはlock frameをoffscreen textureへ描画してcopy後、同じtextureをwindowへblitする。**secure recovery (D-4)**: `ext-session-lock-v1` に`authenticate` requestは無い (wayland-protocols 0.32) なので認証はclient責務・成功の合図は`unlock_and_destroy`のみ。Compositorは「死亡したownerを別allowlist `NEXUS_SESSION_LOCK_RECOVERY_CLIENTS` のrecovery clientへ引き継ぐ (takeover)」policyを実装。owner生存中の二重lockは`finished`で拒否、allowlist未設定はfail-closed。引き継ぎ失敗 (deadline超過・切断) はsessionを **lockedのまま** 維持しunlockしない。`lock_resource` identity照合で現owner以外の`unlock_and_destroy`は`invalid_unlock`。`/api/stats/frame`に`session_lock_owner`/`session_lock_owner_generation`/`session_lock_recovery_available`を公開 | 状態/scale/90度回転/descendant/content epoch/source viewport/configure-ackの単体テスト、2出力protocol client e2e、pending再試行/denied object/resource destroy/frame callback/unlock/切断e2e、pending中black frameのWinit E2E、実DRM全出力lock capture、recovery takeoverの単体テスト5件＋example unit 4件 (keymap fdのoffset共有＋evdev→xkbの+8変換＋修飾キー保持)＋headless E2E 7項目 (死亡ownerの引き継ぎ可/owner=recovery/切断後もlocked維持/誤tokenでlocked維持/正tokenでunlock/対話モードのkeymap受信/**virtual keyboardでtokenを入力してunlock**)＋実機 DRM 客观計測 (`scripts/device-verify/session-lock-recovery-check.sh` の判定6項目) ＋実機目視確認スクリプト (`scripts/device-verify/session-lock-recovery-manual.sh`、1コマンドで3ステップ自動進行) | 実2画面のlock画面・page-flip視認はPASS。実機の takeover 6項目も客観計測済み (2026-12-07, 2画面 DRM)。hotplugとrecovery UIの実機目視確認は残。PAM等のOS認証backend連携は未実装 (production側の課題) |
| P0 | output-management | 全headをちょうど一度ずつenable/disableするconfiguration state machineを実装。duplicate/omitted head、test/apply後のrequest、property重複、foreign-head modeをprotocol error化。古いserialは`cancelled`、未接続/未対応hardware modeは`failed`にして誤ったsuccessを返さない。apply成功後はhead変更・layer-shell再配置と新しい`manager.done`を通知。live output set変更時はremoved headへ`finished`、added headを再広告してserialを進め、古いconfigurationを`cancelled`にする。custom modeは寸法positive/refresh非負、`refresh=0` (unspecified)を許容。共通scale範囲は0.5〜4.0、0/負数は`invalid_scale`、未対応の正のscaleはconfiguration `failed`。切断callbackでmanager recordを回収し、1clientあたり8件・全体64件へ制限。manager上限超過や`manager.stop`ではmanagerへ`finished`を送ってserver resourceを無効化するが、`manager.stop`はmonitorのunplugを意味せず、残存head/modeへ`finished`は送らない。**DRM hardware mode切替は opt-in** (`NEXUS_DRM_HARDWARE_MODESET=1`): connectorの全modeを広告し、apply時はkernelのatomic commit (modeset) 完了まで応答を保留して` succeeded`を返す。opt-in無し・connectorに無いmode・custom mode・commit失敗・5秒timeoutはいずれも`failed`で、旧modeへrevertする。**physical output disable (D-2) も実装**: disable/enable要求はbackend固有処理が必要なためqueue経由でbackendが実行する。`Test`は適用可否の検査のみで`succeeded`、`Apply`はbackendが物理切替完了まで保留し、成功で`succeeded`、失敗/timeout (5秒) で`failed`。headless/winitはsoftware相当 (Space unmap/map ＋ `wl_output` globalの破棄/再生成)、DRMは **opt-in** (`NEXUS_DRM_PHYSICAL_OUTPUT_DISABLE=1`) のときだけconnectorをatomic commitで物理停止 (connectorの`CRTC_ID=None`、CRTCの`ACTIVE=false`/`MODE_ID=0`、planeの`FB_ID=0`/`CRTC_ID=0`)。opt-in無し・commit失敗・atomic非対応は`failed`。disable済み出力はheadをretireせず`enabled(0)`で広告継続し、再enableできる。再enable時は出力の並びもdisable前へ戻す。**monitor transform変更 (D-3) も実装**: transform変更要求もbackend固有処理が必要なためqueue経由でbackendが実行する。`Test`は適用可否の検査のみで`succeeded`、`Apply`はbackendが適用完了まで保留し、成功で`succeeded`、失敗/timeout (5秒) で`failed`。headless/winitはsoftware相当 (出力のtransform stateを書き換えるだけ)、DRMは **opt-in** (`NEXUS_DRM_HARDWARE_TRANSFORM=1`) のときだけ成功し、opt-in無しは`failed` (誤ったsuccessは返さない)。transform変更とmode変更 / enable・disable の併用は`failed` (kernel commitの境界が衝突するため)。座標系は`wl_output.transform`=monitor transform、Wayland logical space=post-transform、scene (窓・layer・cursor)=display space、overlay DOM=source space (mode.size) のまま焼く | custom mode/transform/scale/`refresh=0`/manager上限の単体テスト、terminal event・protocol error・切断再bind・hotplug・manager stop/capacityのE2E、mode変更が`failed`で出力サイズ不変であるE2E、disable/enableのtoggle要求・mode変更併用拒否・known outputs・出力並びの単体テスト9件、disableでWaylandと`/api/outputs`から消え再enableで復帰するE2E 6件、transform変更のbackend委譲・opt-in無し拒否・mode/toggle併用拒否・disabled出力拒否の単体テスト7件、display sizeの90/270入れ替えとtexture destの90度入れ替えの単体テスト、transform変更でheadのtransformと出力サイズが更新されるE2E 2件 | DRM hardware mode切替は実機 (2画面 DRM) で客観計測済み (mode identity 変化・出力サイズの変化・元modeへの復元・opt-in無しのfailed)。physical output disableも実機 (2画面 DRM) で客観計測済み (connector停止・`wl_output`消滅・`/api/outputs`からの消滅・再enableで復活・出力集合の復元・opt-in無しのfailed)。eDP/HDMI の両出力で目視確認も済み (対象画面が消灯し、再enableで復帰)。monitor transform変更も実機 (2画面 DRM) で客観計測済み (eDP/HDMI × 90/180/270度 の全6組み合わせで Test/Apply が `succeeded`・headのtransform更新・post-transformのlogical size・元transformへの復元・opt-in無しの `failed`)。目視確認も eDP/HDMI の両出力で完了 (画面全体の回転・BAR/DOCK/窓・overlay が画面外へ出ない・ポインタの向きが反転しない・IMEキャレットが入力位置と一致・復元後に元へ戻る) |
| P0 | pointer-constraints | 要求直後の即時activeを廃止。現在のpointer focusとcommitted underlying `wl_surface` bounds/input region/constraint regionの交差条件成立後にactive化。XDG window geometryのsurface-local offsetは光学ズーム倍率でscaleせず、global→surface-local変換へ正しく戻す。focus/hit-testはXDG subsurface/popupの実際のleaf surfaceを対象とし、constraintもleaf-localのcommitted bounds/input region/constraint regionで判定する。lockedはabsolute motionを抑止し、absolute入力から算出したdeltaもrelative-pointer eventとして維持する。confinedも領域外ではabsolute位置を保持してmotionを抑止するが、clipping前のrelative motionはdropせず、別surfaceのhit targetでbypassしない。target破棄/unmap時に解除 | activation/motion policy/座標変換の単体テスト、XDG geometry offset＋非1倍光学ズームの回帰テスト、subsurface leaf focus/leaf-local motion、locked/confinedのabsolute→relative保持を含むprotocol client e2e | 実機mouseのconstraint motion停止と解除後の復帰はPASS。absolute deviceとclick grab併用は未検証。tablet-tool pen eventsは対象外 |
| P0 | privileged allowlist | basename照合を廃止。許可項目をcanonical path + device/inode + size/mode/owner/ctimeへ固定し、global bind clientの`/proc/<pid>/exe`と全項目を照合。root/current user所有とgroup/other非書込を要求し、PATH検索名（PATH directoryは絶対directoryのみ）または絶対pathのみ許可。allowlist未設定はfail-closed | identity/metadata更新検知/owner/書込権限/相対path/basename衝突の単体テスト、許可済みsession-lock clientと未設定fail-closedのE2E | pathname/device/inode方式は`LD_PRELOAD`や起動前のsame-user改変を認証できない。security境界にはcompositor-launched helperのinherited fd/token等が必要 |
| P0 | multi-output座標 | window/Marks/cursor/IME/layer-shell hit-testをglobal↔output-localへ統一。IME候補windowのparent originはxdg toplevel/popup、layer-shell root/popup、X11関連surface、subsurface親鎖から解決。scene cacheも出力名別に分離し、frame callback/present対象を出力限定。出力の論理サイズはtransform→scale→ceilで計算し、headless出力位置も論理幅で連結 | output-local変換/layer hit-test/IME popup origin/cache origin keyの単体テスト、headless 2出力e2e | 実画面の通常窓・cursor境界移動とlock画面はPASS。layer-shell/IME popupの実操作とfractional-scaleの最大1px差は残課題 |

### 残存P0監査 F1〜F5 (2026-11-23)

前段のP0修正後に残った入力・描画・cleanup差分を再監査しました。F1〜F4は
debug buildの自動回帰テストまで追加済みです。F5はapplication側だけで直せない
Smithay内部の丸め順差として既知制限に残します。

自動回帰は、構造的な順序・変換・状態遷移を検証する **unit coverage** と、
実compositorを起動してprotocol・実ピクセルを検証する **integration/pixel
coverage** を分けて記録します。X11のgroup反転はX11-shaped fixtureのunit testであり、
実X11 protocol E2Eではありません。

| ID | 判定 | 根拠commit | 修正・調査結果 | 回帰確認 | 残課題 |
|---|---|---|---|---|---|
| F1 | 修正済み | `2ed5350` | DRM/libinputのabsolute pointer/touch deviceをkernel connector (`eDP-1`, `HDMI-A-1`等)単位の出力へ関連付け。`Device::output_name()`の一致を優先し、未指定・不一致時は先頭mapped outputへfallback。関連付けはDeviceRemovedまで変更せず、device sampleはtransform→scale→ceilのlogical寸法とSpace originからglobal座標へ変換 | output別origin/transform/logical寸法のunit test、DRM device関連付けとdevice別履歴のunit test | 実機には対象外のtablet-tool pen以外にabsolute pointer/touch deviceがなく、実absolute入力は未検証。relative mouse/touchpadの境界移動はPASS |
| F2 | 修正済み | `e4685d9`（初回）<br>`280e071`（拡張） | Smithay 0.7のsurface treeはtop-firstで返るため、Nexus固有のbottom-to-top描画規約へgroup内で正規化。XDG/X11のroot・popup・subsurfaceは完全なwindow groupを境界で一度だけ反転し、IME popupは挿入順、session-lock surface treeとDRM cursorもbottom-to-topへ正規化。closing windowは破棄時のgeometry・output・stack slotを保持し、append-only serialでlive windowと統合・欠落/重複keyを順序保存修復します。activationはraiseから分離してActivated configureを明示送信し、dead roleのactivationではclosing windowを再focusしません。window間・layer間・popup間の既存z-orderは維持 | complete group reverse/X11 fixture、IME挿入順、DRM front-to-back境界、live/closing stack統合・重複/欠落key修復のunit test、X11 map transaction test、root/child/overlay・closing slot・activation configure/topmostの実ピクセルE2E | closing stackの実画面slot保持はPASS。XDG popup親子menuの実操作は残課題。closing fadeのcontentは`wl_surface`生存中のみ取得可能 |
| F3 | 修正済み | `2ed5350` | absolute motion履歴をphysical deviceの`Device::sysname()`単位へ分離し、synthetic入力は別namespaceで保持。各deviceの初回sampleはdelta 0とし、device間の前回位置を混用しない | device別履歴・初回delta・synthetic分離のunit test | 複数physical absolute pointer/touch deviceを同時使用する構成は未検証。tablet-tool pen eventsは対象外 |
| F4 | 修正済み | `c37a08d` | focus対象surfaceのunmap/destroy cleanupで、active pointer grabの開始surface (`GrabStartData.focus`) が対象surfaceと一致する場合だけgrabを解除。別surface開始・開始focusなしのgrabは維持。session-lockのglobal grab isolationは意図を維持し変更しない | matching/other/noneのdecision-matrix unit test | pointer-constraintsの実mouse motion停止/解除はPASS。click grabとclient DnD併用は別途未検証 |
| F5 | 既知制限 | なし（fix commit未作成） | Smithay 0.7.0の`LayerMap`はscale→round→transform、Wayland `Space`はtransform→scale→ceilで丸めます。`LayerMap`のzone/output rectangleはprivateで、application側だけで両者の順序を一致させるAPIがありません | fractional-scaleの1px差を許容する実機checkへ反映 | 最大1pxのずれが残るため、修正には同梱Smithayへの追加local patch (順序統一またはpublic geometry API)が必要。同梱のrole validation / ordered text-input focus patchとは独立 |

### session-lock中のscreencopy修正 (2026-11-23)

`0a6fae6`で、session-lock中のscreencopy requestがunlockまで保留され、解除後の
通常画面を返していた不具合を修正しました。DRMはlock-only scene textureから
直接copyし、Winitはlock frameをoffscreen textureへ描画してcopyし、同じtextureを
windowへblitします。Winit E2Eではpending中のopaque black frameを取得できることを確認
し、実DRM専用回帰 `tests/drm-session-lock-screencopy.sh`は **1 passed / 0 failed**
（全2出力成功）で、lock中の`grim`が即時完了し、black lock frameを返すことを
確認しました。`31ac899`のtest変更は、client終了後は
compositor APIが `session_locked=false`, `session_lock_confirmed=false`,
`session_lock_fallback_outputs=0` になるまでポーリングし、両出力の通常captureが
baselineと完全一致することまで検証しています。実画面の視認確認は下記の
ユーザー実操作でPASSを確認しました。

### ユーザー実操作結果 (2026-11-23)

ユーザー実施の実2画面チェックは提示した5項目すべて **PASS** です。

| 実操作 | 結果 |
|---|---|
| multi-output境界 | 通常窓とcursorを左右出力境界で移動し、飛ばないことを確認 |
| session-lock | 両画面が同時に通常contentを隠した黒lock画面へ切り替わり、unlock後に復帰 |
| closing stack | A(青)→B(緑)→C(赤)のB close中もBのslotがAより前・Cより後を保持し、終了後にBが消滅 |
| pointer-constraints | constraint中のmouse motion停止と解除後の通常motion復帰を確認 |
| page-flip/tearing | 動画/高速スクロール相当の実画面でtearingなしを確認 |

現実機には対象外の`ydotoold`以外にabsolute pointer/touch deviceがなく、F1/F3の
実absolute入力と複数device切替は未検証です。F4のclick grabとclient DnD併用、
XDG popup親子menu、layer-shell/IME popupの実操作も別途未検証として残します。

### ユーザー実操作結果 (2026-11-28, external IME)

実機 (release build) でのexternal IME入力をユーザーが実キーボードで操作して
確認しました。**日本語入力 (mozc) は正常に動作**し、1入力が複数文字に化ける
現象・releaseの漏出も再現していません。

| 実操作 | 結果 |
|---|---|
| 日本語 (mozc) の入力・変換・commit | `Commit("あいう")` が入1回につき1回だけで、preedit/clear/commitの順序も正常 |
| 文字編集 (Backspace) | sceneのtext inputで Backspace が有効に動作 |
| scene focus への排他route | 物理キーはfocused sceneへrouteされ、対応releaseはapplication listenerへ漏れない |

- compositor log (`overlay IME apply`) で `Preedit("あ")` → `Preedit("あｂ")` →
  `Commit("あいう")` を確認。1入力で複数文字に化けていません。
- application listener (`fake-keyboard-listener`) は keyPresses=0 / keyReleases=0。
- 自動検証 (`scripts/ime-verify.sh`) は **3 passed / 0 failed**
  (English tap +1文字、長押し1.2秒で27文字、Japanese tap +3 bytes)。
- HDMI unplug/replug の実操作は 2026-11-28 に完了しました (下の節)。

### ユーザー実操作結果 (2026-11-28, HDMI unplug/replug)

ユーザーが実機でHDMIケーブルを抜き (約10秒) 、差し直しました。**修正前の
「 replug 後に赤い `config error` バナーが出る」現象は再現しません**。

| 実操作 | 結果 |
|---|---|
| HDMI unplug | `ui scene detached: output=nexus-drm-HDMIA-1 scene=3`。ERROR/panic 0件 |
| unplug中のsource policy | `overlay source policy: retaining per-output sources for detached outputs: nexus-drm-HDMIA-1` (専用overlayのsourceは消えない) |
| HDMI replug | 新しい `wl_output` を作り、scene IDは 3 → 4 へ再採番 |
| replug後の画面 | HDMI画面は専用overlay (`PANEL 2 · nexus-drm-HDMIA-1`) のまま。`config error` バナーなし |
| 設定エラー状態 | `GET /api/errors` は count=0 / current=0 |

- 原因: (1) 設定エラーが履歴リングのみで保持され、再読込成功後も既定overlayの
  `config error` バナーに残っていた (2) connector切断時にper-outputのoverlay
  source policyを捨て、replug後に既定overlayへfallbackしていた。
- 修正: `82a429b` (現在の設定エラーだけをバナー表示) と `55124ab` (detachでも
  per-output source policyを保持)。自動回帰は unit 3件 + E2E 5件、CIもgreen。

実機debug buildログのRust warning summaryはdefault 5件、DRM 7件で、**すべて同梱
`third_party/smithay` 0.7.0由来**です（unused import、function item cast）。
DRM buildにはこれに加え、SmithayのGBM testで`_FORTIFY_SOURCE`のC warningも
出ます。Nexus自身の`src/`由来warningはなく、default/DRM双方の
`cargo clippy --all-targets --locked -- -D warnings`は成功しています。warningは
test failureではなくvendored dependencyの既知警告です。

### Smithay 0.7.0 local patch

xdg-shellのrole validationと、overlay IME用のordered text-input focus transitionを
严格执行するため、crates.ioのSmithay 0.7.0 sourceを`third_party/smithay/`へ
同梱し、rootの`[patch.crates-io]`で参照します。upstream archiveのSHA-256、
commit、ライセンス、同梱範囲、local差分は
[`third_party/smithay/README.NEXUS.md`](../../third_party/smithay/README.NEXUS.md)を
参照してください。

- roleを持つ`wl_surface`への`xdg_wm_base.get_xdg_surface`は
  `xdg_wm_base.error.role`で拒否します。
- 同じ`xdg_surface`のlive roleを二重生成する`get_toplevel`/`get_popup`は
  `xdg_surface.error.already_constructed`で拒否します。
- 旧role object破棄後の同一role再生成は許可し、Nexus側のwindow metadata cleanupは
  `xdg_toplevel().id()`の世代単位で分離します。
- seat-bound API `TextInputSeat::set_text_input_focus_with_enter_leave()`は、
  同一seatのtext-input/input-method handleだけを使って、旧IMEのdeactivate →
  全text-input objectへの`leave`/active object clear → 新focus設定 →
  新clientへの`enter`の順にserver-side text-input focusを切り替えます。
  surface identityだけでなくfocus generationでsessionを追跡するため、同じsurface
  への再focusも別sessionとして扱います。別seatのhandleを混在させません。
- `TextInputSeat::set_keyboard_focus_override()`は、overlay active中の通常の
  keyboard-focus pathを停止し、application surfaceのkeyboard focusを維持したまま
  text-inputだけをinternal clientへrouteできます。明示的なtext-input focus
  transitionは順序付きで実行されます。
- text-input objectの`leave`/`enter`、pending requestの破棄、request-after-leave
  拒否を全object単位で管理します。接続済みの第2IMEは`unavailable`かつinertとなり、
  そのkeyboard-grab resourceはactive IMEのgrabと分離されます。grabの解除は現在の
  resource owner identityが一致するものだけが実行できます。
- `zwp_virtual_keyboard_v1`のkey eventは、raw evdev code、XKB keycode
  (`evdev + 8`)、keymap更新後に解決したkeysym/modifier、press/releaseを
  `SeatHandler::handle_virtual_keyboard_key`へ渡します。既存利用者 için
  default methodで追加し、hookが`true`を返すと通常のapplication
  `wl_keyboard`配送を抑止します。protocol timestamp付きの
  `handle_virtual_keyboard_key_with_timestamp`もdefault methodで追加し、
  defaultは既存hookへ委譲するためsource compatibilityを維持します。
- このfocus transitionはatomicではなく、順序付きprotocol transitionです。
  keyboard focusとは独立したcontractです。
- これらのpatchはF5の`LayerMap`丸め順を修正しません。F5は最大1pxの既知制限の
  ままです。

### 既知の制限と残タスク

- session-lockのlock/lock-surface request dispatchはNexus側へ実装し、
  `ext_session_lock_surface_v1` resource単独のdestroyもfallbackへ反映します。
  ただしlock中のhotplugによる出力再広告とrecovery UIのclient実装は未実装です。
- physical presentを保証できるsession-lock backendはDRMのvblankだけです。Winitは
  swap submitしか得られずscan-out通知がないため、requestはdeadlineで`finished`に
  なります。headlessの`NEXUS_HEADLESS_SESSION_LOCK_SIMULATE_PRESENT=1`は
  protocol状態機械の回帰用simulatorで、conformance/physical evidenceではありません。
- locked event送信後にlock clientが切断された場合、protocol仕様によりunlockは
  できません。compositorはopaque black fallbackでsessionをlockedのまま維持します。
  ただし **takeover (引き継ぎ)** で復帰できます: 现任ownerの死亡をcompositorが
  検知し、別allowlist `NEXUS_SESSION_LOCK_RECOVERY_CLIENTS` に含まれるrecovery
  clientが `ext_session_lock_v1` を引き継いでunlock責任を果たします。
  allowlistは空/未設定なら誰も引き継げないfail-closedで、owner生存中の二重lockは
  `finished` で拒否されます。引き継ぎに失敗してもsessionは **lockedのまま** 維持
  されます (Compositor再起動は不要です)。
  `ext-session-lock-v1` に `authenticate` requestは無い (wayland-protocols 0.32)
  ため、認証は **client責務** で、成功の合図は `unlock_and_destroy` のみです。
  recovery UIはlock surfaceへSHMで描画するclient実装で、参照実装は
  `examples/fake-session-lock-recovery.rs` です。tokenは定数時間比較し
  (`NEXUS_RECOVERY_TOKEN` / `NEXUS_RECOVERY_TOKEN_FILE`、既定
  `~/.config/nexus/recovery.token`)、**PAM等のOS認証backend連携は未実装**
  (production側の課題) です。
- privileged allowlistのpathname/device/inode + metadata照合は、`LD_PRELOAD` や
  compositor起動前のsame-userによる実行file改変をspoof-proofには区別できません。
  真正的境界には、compositorが起動するhelperがinherited fd/tokenを引き継ぐ方式が
  必要です。
- output-managementのphysical output disableは **opt-in**
  (`NEXUS_DRM_PHYSICAL_OUTPUT_DISABLE=1`) で実装済みです。disable/enableの
  `Apply` はbackendがconnectorの物理停止 (kernel atomic commit) 完了まで応答を
  保留し、成功で `succeeded`、opt-in無し・commit失敗・atomic非対応・timeoutは
  `failed` です (誤ったsuccessは返しません)。headless/winitはsoftware相当で
  成功します。DRM hardware mode切替も **opt-in**
  (`NEXUS_DRM_HARDWARE_MODESET=1`) で実装済みで、kernelのmodeset commit完了まで
  応答を保留して `succeeded` を返します。opt-in無し・connectorに無いmode・custom
  mode・commit失敗・timeoutはいずれも `failed` で、旧modeへrevertします。hotplug時の
  head再広告とstale configuration cancellationは実装済みですが、raw wireで未知の
  transform enumを送るのはgenerated clientでは表現できないため、unknown transform
  拒否はhelperの単体テスト境界です。monitor transform変更 (D-3) も **opt-in**
  (`NEXUS_DRM_HARDWARE_TRANSFORM=1`) で実装済みで、backendが適用 (kernel atomic
  commit) を完了するまで応答を保留して `succeeded` を返します。opt-in無し・
  commit失敗・timeoutはいずれも `failed` で、旧transformへrevertします。
  transform変更とmode変更 / enable・disable の併用は `failed` (kernel commitの
  境界が衝突するため) です。座標系は `wl_output.transform` = monitor transform、
  Wayland logical space = post-transform、scene (窓・layer・cursor) = display space、
  overlay DOM = source space (mode.size) のまま焼く、です。実機客観計測は
  `scripts/device-verify/transform-check.sh`、目視確認は
  `scripts/device-verify/transform-manual.sh` を使います。実機客観計測は
  eDP/HDMI × 90/180/270度 の全6組み合わせで済み、目視確認も eDP/HDMI の
  両出力で完了しています。
- pointer-constraintsの座標判定はXDG toplevelとXDG subsurface/popup leaf、および
  layer-shellのroot/childを、committed surface-local bounds/input region/constraint
  regionで行うように統一済みです。実機mouseのconstraint motion停止と解除後の復帰は
  PASSしましたが、absolute deviceとclick grab併用は未検証です。tablet-tool pen
  eventsは対象外です。
- closing windowのfade中は破棄時のgeometry・output・stack slotをsnapshotして元の
  z-orderを保持します。ただしrendererから取得できるcontentはunderlying
  `wl_surface`が生きている間だけです。clientがrole破棄後にsurfaceも破棄すると
  fade contentは取得できず、compositor所有のtexture snapshotを実装するまでは
  欠落します。
- fractional-scaleのlayer-shell geometryは、Smithay 0.7.0の`LayerMap`が
  scale→round→transform、Wayland `Space`がtransform→scale→ceilで丸めるため、
  最大1pxのずれが残る既知制限です。`LayerMap`のzone/output rectangleはprivateで
  application側からは順序を統一できないため、修正には同梱Smithayへの**追加**
  local patch (丸め順の統一またはpublic geometry API)が必要です。同梱のrole
  validation / ordered text-input focus patchはF5を修正しません。
- 内蔵Blitzのoverlay UIは出力別`UiScene`で分離済みです。DOM/hover/focus/
  scroll/text input/texture/render stateはscene-localで、keyboard/IMEのglobal
  focusだけがregistry全体で一つです。focused inputの削除・置換、`disabled`追加は
  global focus/IME recipientを解除します。source/viewport差し替えでも、そのsceneが
  global focus所持中なら解除します。global focus所持中のoutputをunplugした場合も
  global focusを解除します。
  `Nexus.configure({overlay:false})`は全focus/IME transactionを破棄してanimation
  bookkeepingも停止し、再有効化してもfocusは復元しません。出力別layer/window
  sceneは未実装です。
- external IMEのvirtual-keyboard keyは、focused sceneのtext inputが受け付けた
  場合だけ排他的にsceneへ配送し、対応releaseもapplicationへ漏らしません。
  logical inputの境界はpress/releaseの対で判定するため、protocol timestampが
  同じrelease/press対も別入力として扱います (Fcitx 5.1.23のauto-repeatは
  同じtimestampのrelease→press対を送るので、長押し1回で複数文字が入ります)。
  対応するpressが無いrelease (IMEがkeyを消費した経路) はapplicationへ
  漏らしません。sceneが処理しないkeyまたはfocused sceneがないvirtual keyは
  通常のapplication keyboard focusへfallbackし、logical inputごとに
  press/releaseを各1回だけ配送します。
- 実機のexternal IME検証 (入力・auto-repeatの視認) は **release build** で行って
  ください。debug buildのCPU scene render (1920x1080で110-144ms) により
  physical keyのreleaseがfcitx5へ約616ms遅延し、IME内部auto-repeatが11回
  発火して「1入力が複数文字」と誤診します。自動回帰 (unit/E2E) はdebug buildの
  ままで問題ありません。実機 (release build) 用の自動検証スクリプトは
  [`scripts/ime-verify.sh`](../../scripts/ime-verify.sh) です
  (English 1入力=1文字、長押し=複数文字、Japanese 1入力=1文字)。
- 実機では compositor と外部IMEの **許可リストと起動順** に注意してください。
  `NEXUS_IME_CLIENTS` にはWaylandへ実際に接続するprocessの
  `/proc/<pid>/exe` と一致するpathを書き込みます (Nix の `fcitx5-with-addons` の
  `bin/fcitx5` はCラッパーで実体binaryをexecするため、ラッパー側を指定すると
  `ime global denied` になり日本語入力がdeadになります)。
  `NEXUS_SESSION_LOCK_CLIENTS` も省略しません (fail-closedで無効化されます)。
  compositor がglobalを広告し終えてからIMEを接続させてください。
  [`scripts/run-nexus-release.sh`](../../scripts/run-nexus-release.sh) はこの
  手順をまとめた起動スクリプトです。詳細は
  [`docs/ime.md`](../../docs/ime.md) を参照してください。
- sceneの`data-nexus`要素 (interactive要素) へのclickはdesktopの背景clickでは
  ありません。`blurOnBackgroundClick`が有効でもapplication windowをblurしない
  ため、scene focusとapplication keyboard focusは独立に保たれ、focus解除後の
  fallback先が残ります。
- DRM present判定はqueue受理ではなく`DrmCompositor::frame_submitted()`のvblank完了を
  境界にします。window/layerのframe callbackとpresentation feedbackもvblank完了
  まで保留し、queue失敗時はcallback復元・feedback discardとします。実機2画面の
  page-flip/tearing視認はPASSしましたが、定量timing計測とhotplug検証は残ります。
- CI相当の自動回帰はdebug build/check/testで実行し、加えてdefault/DRMの
  release buildもbaselineとして確認します。実機の画面・page-flip検証は
  別途実施します。

Atlas固有 (`NEXUS_TILES_ONLY` / `NEXUS_TILE_TERM` / `NEXUS_SUPER`) は
[Atlas README](../../templates/atlas/README.md) を参照。

### 設定ファイルの解決順

`$NEXUS_CONFIG` > `$NEXUS_TEMPLATE`(既定 `atlas`) > `./nexus.js` >
`~/.config/nexus/compositor.js` > `./templates/atlas/config.js` > 内蔵 Atlas。
テンプレートは `templates/<name>/config.js` を探索する (詳細は
[`docs/templates.md`](../../docs/templates.md))。
`NEXUS_CONFIG` を明示した場合は他へフォールバックしない (存在しなければ警告して
**内蔵 Atlas** で起動する。自動リロードはファイルが一時的に消失しても
前回の設定を維持し、内蔵 Atlas へ戻さない)。
`Super/Ctrl+Alt+R` で再読み込み (購読と `__nexus_on_layout` はリセットされる)。

### 設定ファイルの信頼チェック

読み込んで実行するJS (テンプレート設定・`./nexus.js`・
`~/.config/nexus/compositor.js`・`//@nexus-import` で読み込むJS) は、
**所有者が本人か root** かつ **group/other が書き込めない** 場合だけ
読み込む。他ユーザーが改変できるファイルは実行しない。
`NEXUS_TRUST_CWD=1` を付けると CWD 相対のファイル (と import) は
無条件に読み込む。

## キーバインド (内蔵既定)

| キー | 動作 |
|---|---|
| Super+T / Ctrl+Alt+T | footを起動 |
| Super+Enter / Ctrl+Alt+Enter | alacrittyを起動 |
| Super+Q / Ctrl+Alt+Q | 操作中ウィンドウを閉じる |
| Super+J/K / Ctrl+Alt+J/K | フォーカスを次 / 前へ巡回 |
| Super+R / Ctrl+Alt+R | JS設定ファイルを再読み込み |
| Super+Esc / Ctrl+Alt+Esc | コンポジタ終了 (単押しEscはクライアントへ転送) |

`Nexus.setKeybinds([...])` で宣言表を定義すると優先される (空配列で既定に戻る)。
アクションは `spawn:<cmd>` / `close` / `focus-next` / `focus-prev` / `reload` /
`quit` / `emit:<name>`。XKBコードは押下時の `hotkey candidate: code=N` ログで実測できる。

> Atlas は独自のキーバインド表で置き換える。詳細は
> [Atlas README](../../templates/atlas/README.md#キーバインド) を参照。
> DRMバックエンドでは `Ctrl+Alt+F1..F12` でVT切替できる。

## JS設定の要点

```js
// レイアウト: 配列 (v1) または {placements, remove} (v2) を返す
globalThis.__nexus_on_layout = (windows, output) => ({
  placements: windows.map((w) => ({
    id: w.id, x: 0, y: 0, w: output.w, h: output.h,
    minW: 320, minH: 200, // v2: タイル窓の表示サイズ制約
  })),
  remove: [],
});

// 窓ごとの見た目
globalThis.__nexus_on_style = (win) => ({ effects: { radius: 10 }, window: {} });

Nexus.setInputPolicy({ clickToFocus: true, raiseOnClick: true, dragMods: ["ctrl","alt"] });
Nexus.on("window-opened", (e) => console.log(e.id));

// 宣言的ウィンドウルール (条件は appId/title/cmd の部分一致。後勝ち)
Nexus.setWindowRules([
  { appId: "pavucontrol", floating: true, alwaysOnTop: true },
  { title: "Picture-in-Picture", floating: { x: 40, y: 40, w: 480, h: 270 } },
]);
```

- 同期スナップショット: `Nexus.windows()` / `Nexus.output()` / `Nexus.outputs()`
- Promise操作: `spawn`/`focus`/`closeActive`/`configure`/`setKeybinds`/`setOverlay`/
  `relayout`/`setMarks`/`sleep`/`setInterval`/`apps.launch` ほか
- イベント: `window-opened`/`window-updated`/`window-closed`/`key`/`mark`/`window-drag-drop`
- 生入力: `Nexus.setInputCapture({pointer,keyboard,axis,grabPointer,grabKeyboard})`
  ＋ `__nexus_on_input(ev)` (`{handled:true}` で消費 / `{pass:true}` で通常処理)、
  `Nexus.hitTest(x,y)`
- `capabilities()`: 下記「実装状態」の機能一覧を返す
- 詳細は [`docs/js-api.md`](../../docs/js-api.md)

### 描画機能の設定 (`Nexus.configure`)

省略時は現状維持、未知キーは無視 (将来互換)。ただし未知キー (タイポ) は
警告ログに出ます。HTTP 経路 (`POST /api/configure`) は同じ受理キーを持つが、
未知キーは `400` で拒否します (詳細は [docs/js-api.md](../../docs/js-api.md)
「JS API と HTTP API の入力契約 (parity)」。

```js
Nexus.configure({ cursor: false });
Nexus.configure({ animations: { duration: 220, easing: "cubic-out" } });
Nexus.configure({ effects: { shadows: true, borderWidth: 3, borderColor: "#ff5555" } });
Nexus.configure({ layout: { gap: 12, margin: 16, preset: "master" } });
Nexus.configure({ grid: { show: true, step: 240, color: "#ffffff", alpha: 0.08 } });
Nexus.configure({ window: { titlebar: true, margin: 8 } });
```

| キー | 説明 |
|---|---|
| `cursor` | クライアントカーソル面を描画 |
| `overlay` | 内蔵HTMLオーバーレイを描画 |
| `animations.*` | スライド+フェード、拡大縮小 `zoom`、カメラ移動品質 `marks: low/medium/high` |
| `effects.*` | シャドウ、ディム、角丸 `radius`、選択縁 |
| `layout.*` | 内蔵レイアウトの `gap`/`margin`/`preset` (`grid`/`columns`/`rows`/`master`) |
| `window.*` | 窓余白 `margin`、名前欄 `titlebar` |
| `grid.*` | 方眼グリッド `show/step/color/alpha` |

### 画面注釈 (`Nexus.setMarks`)

```js
await Nexus.setMarks([{ x: 100, y: 200, w: 300, h: 200, border: "#00cc66", name: "ws:0" }]);
```

`border`付きは縁、`fill`付きは全窓背後の塗り、`radius`付きは角丸。
`name`付きはクリックで `mark` イベントを配送 (上限64件)。

## 最小構成 (`templates/standard/config.js`)

任意の最小構成 (`NEXUS_TEMPLATE=standard`)。**Compositorは最小限**で、
ランチャー等は外部クライアントに委譲する (バーは搭載しない)。開いた窓は正方形に
近い格子へ自動タイル配置される。既定は Atlas (`atlas.js`)。

| キー (実機Super) | 動作 |
|---|---|
| Super+Enter | 端末 (foot) を起動 |
| Super+D | ランチャー (wofi `--show drun`) を起動 |
| Super+Q | アクティブ窓を閉じる |
| Super+H/J/K/L | フォーカス移動 |
| Super+R | 設定リロード |
| Super+Shift+Q | 終了 |

- ネスト実行時は親コンポジタがSuperを横取りするため、`standard.js` の `mods` を
  `["ctrl","alt"]` に置き換えて試す。
- ランチャーの見た目・キー操作は wofi 側の設定 (`~/.config/wofi/`) で完結し、
  Compositorの設定とは独立。
- `~/.config/nexus/compositor.js` に置けば、任意のディレクトリからでも既定になる。

## テンプレート (`templates/`) と機能サンプル (`examples/`)

`templates/<name>/config.js` がログイン時に選べる「作品」の単位。

- `templates/atlas/`: 既定テンプレート (ゲームメニュー風ワークスペース)。`README.md` 同梱
- `templates/standard/`: 最小タイリング + 外部ランチャー
- `templates/_shared/`: 全テンプレート共有のブラウザUI資産 (`taskbar`/`launcher`、
  `nexus-bridge.js`、`mock-nexus.js`)
- `examples/`: 機能単位のサンプル (`grid`/`stack`/`cascade`/`effects-example`/
  `style-input-example`/`input-example`/`keybinds-example`/`transition-example`)

選び方:

```sh
nexus-compositor --template atlas      # または NEXUS_TEMPLATE=standard
NEXUS_CONFIG=examples/grid.js cargo run  # 単発のサンプルを試す
```

`GET /api/templates` で利用可能な一覧を取得できる。NixOS では
`programs.nexus.templates` に列挙すると、ログイン画面 (Ly/greetd) に
テンプレートごとのセッションが並ぶ。詳細は [`docs/templates.md`](../../docs/templates.md)。

ブラウザプレビュー: `firefox templates/_shared/taskbar/taskbar.html`
(`mock-nexus.js` が `Nexus` APIを模倣、`nexus-bridge.js` は実機ブリッジ接続)。

## 開発者向け機能 (テンプレート制作)

テンプレート作者のための足場・部品・表現手段。詳細は
[`docs/templates.md`](../../docs/templates.md) と [`docs/js-api.md`](../../docs/js-api.md)。

### アニメーション (フレーム)

- `Nexus.onFrame(cb)` … 毎フレーム `cb(now)`。購読中は連続描画。解除関数を返す。
- `Nexus.ease(name|fn)` … `linear`/`easeInOut`/`cubicOut`/`sineInOut`/`backOut` 等。
- `Nexus.tween(from,to,ms,{easing,onUpdate,onComplete})` … 時間ベース補間 (Promise)。

```js
Nexus.tween(0, 1, 300, { easing: "cubicOut", onUpdate: v => Nexus.setOverlay(card(v)) });
```

### 内蔵UIエンジン (Blitz)

内蔵オーバーレイは **Blitz** (`src/ui/blitz.rs`) に置き換えました
(html5ever→Stylo(CSS)→Taffy(layout)→Parley(text)→vello_cpu(CPU描画))。

- `Nexus.setOverlay(html)` と テンプレートの `templates/<name>/ui/index.html` を
  **本物のHTML/CSS** で描画 (`<style>`/class/CSS変数/`@media`/grid/絶対配置/
  グラデ/影/`@keyframes` 等)。
- 資産は `/ui/` とテンプレートの `ui/` 配下のみ (`<img>`/`<link>`。外部URLは拒否)。
- `<script>` は実行しない。挙動は `config.js` (deno) の `Nexus.*` で。
  DOM操作は `Nexus.dom.setStyle/setText/setHtml`ほか (最後のoptional引数で出力名)。
  `setText`はliteral textとして1個のtext nodeへ置換し、markup生成は`setHtml`が
  担当します。構造DOM mutationは適用の瞬間にBlitz layout/paint treeを再build
  するため、要素差し替え後のhit-testも新しいtreeを安全に使えます。
  要素クリックは `data-nexus` + `__nexus_on_element` (eventに`output`/`sceneId`あり)。
  ホバー/フォーカス/スクロール/テキスト入力 (Tier 1) と外部IME (Tier 2)に対応。
  複数出力ではoverlay DOM/input/texture sceneを分離し、keyboard/IMEはregistry
  全体で一つのglobal focused sceneへだけ配送する。動画/WebGL は外部ブラウザ
  or 将来のWPE。
- 旧 `src/webui.rs` (独自サブセット) は削除。失敗時はオーバーレイをスキップし
  Compositorは継続 (Blitzはbetaのためpanic隔離あり)。

### 部品集 `Nexus.ui`

`Nexus.ui` (`templates/_shared/ui/ui.js`、boot.jsに同梱) が
`col/row/text/button/panel/bar/menu/spacer/progress/theme/style` を提供。
単一実装をブラウザプレビュー (`templates/_shared/ui/demo.html`) と共有。

```js
const { col, row, text, button } = Nexus.ui;
Nexus.setOverlay(col([ text("Hi"), row([ button("OK") ]) ]));
```

### テンプレートの雛形

```sh
nexus-compositor --new-template my-theme   # templates/my-theme/ を生成
```

`template.json` (name/displayName/description/author/version) を持ち、
`GET /api/templates` の `items` に載る。

## 表現力の拡張計画 (Web UI / Canvas / アニメーション)

> 状態: **一部実装済み**。内蔵Blitz (HTML/CSS) はCPU full-rasterとして維持する。
> 2026-11監査で、Canvas/WebGL/Three.jsをdeno_core内へ直接追加する方針は
> 中止し、**外部browser/WPE processをWayland clientとして描画する**方針に
> 確定した。GPU (wgpu/Vello) は部分overlayの追加ではなく、renderer全体の
> migrationとして扱う。

### 目的

- メニュー・バー・装飾・背景・カスタムタイルを、設定JSからHTML/CSSで表現する。
- Canvas 2D / WebGL / Three.js のような高表現力コンテンツは、ブラウザ/WPE
  processをWayland clientとして起動し、通常のsurfaceとして合成する。
- 動的なアニメーションと、静かで落ち着いたデザインの両方を同じ基盤で実現する。
- Rustを再ビルドせず、ユーザー（開発者）が設定とJSだけで拡張できるようにする。
- 「コンポジタは最小・UIはJS」という既存方針を維持する。

### 技術境界 (2026-11監査)

1. **内蔵UI: Blitz/Stylo/Taffy/Parley → anyrender/vello_cpu**
   - 本物のHTML/CSS、レイアウト、transition/animation、画像を扱う。
   - CPU full-rasterを基本とする。Blitzはbetaのためpanic隔離とtexture cacheを持つ。
   - overlay DOM engineは出力別`UiScene`で分離済み。DOM/hover/focus/scroll/
     text input/texture/render stateはscene-localで、keyboard/IMEはglobalな
     focused scene 1つだけへ配送する。startup時にlive outputへ正のunique
     `sceneId`を割り当て、unplug/replugは新ID、resizeはID維持ですがdocumentを
     差し替えてDOM stateを破棄します。そのsceneがglobal focus所持中なら
     global focus/IMEも解除します。HUD/titlebarはinteractive DOMから分離。
2. **Canvas/WebGL/Three.js: 外部process**
   - 外部browser (Chromium/Firefox) またはWPEをlayer-shell/xdg-shell clientとして
     起動し、Blitz内にCanvas命令を実装しない。
   - Three.jsをdeno_coreのJS設定へ直接追加しても、WebGL contextやCanvas APIは
     用意されない。ブラウザprocess境界を前提とする。
   - compositor側は surface合成・focus・座標・screencopyだけを担当する。
3. **GPU描画: renderer migration**
   - `wgpu` + Vello/任意のGPU rasterizerへの一括移行を候補とする。
   - 既存CPU sceneを一部だけGPU overlay化する hybridは、座標・damage・present
     順序を二重管理するため採らない。
4. **安全側のデフォルト**
   - 内蔵Blitzの外部URL・network読込は禁止。assetは`/ui/`配下に限定する。
   - 外部browser/WPEは別process・別sandbox이며、privileged globalとは分離する。
   - 解析/描画失敗時はそのsurface/UIだけを隔離し、コンポジタ全体を落とさない。

### 現状のベースライン (2026-10)

| 項目 | 現状 (Blitz移行後) |
|---|---|
| オーバーレイHTML | `Nexus.setOverlay(html)` / `templates/<name>/ui/index.html`。ほぼフルHTML |
| CSS | **本物のCSS (Stylo)**: `<style>`/class/CSS変数/`@media`/grid/flex/絶対配置/グラデ/影 |
| 画像/SVG | `/ui/` 配下の画像 (PNG/GIF/JPEG/WebP/SVG)。プロセス共有LRUキャッシュ＋scene-local decode cache。サイズ/ピクセル上限つき |
| 動画 | 無し (外部ブラウザ or 将来のWPE) |
| opacity/border/transform | 対応 |
| アニメーション | CSS `animation`/`transition`/`@keyframes` を自動で連続描画 |
| 入力 | `data-nexus` 要素のクリック/ホバー/フォーカス/スクロールを `__nexus_on_element` へ (eventに`output`/`sceneId`あり)。`<input data-nexus>` は直接入力 (Tier 1) と外部IME (Tier 2) に対応。keyboard/IMEはglobal focused sceneへ配送 |
| 配置 | 全画面overlay ＋ 出力固定layer (`Nexus.setLayer`/`setLayerFor`)。出力別`UiScene`としてoverlay/layerとも独立 |
| プログラムからのDOM操作 | `Nexus.dom.setStyle/setText/setHtml`ほか。最後のoptional引数で出力名を指定でき、省略時はfocused scene→active output。`setText`=literal text、`setHtml`=markup。構造mutationはlayout/paint treeを即時再build |

### 出力transformのcontract

Waylandへ広告する`wl_output.transform`は実際のmonitor transformであり、
pointer→DOM routingとlogical size、IME cursor座標でも同じ値を使います。
WinitのOpenGL Y反転補正はrenderer-onlyで、
`output.current_transform() + Transform::Flipped180`として合成時にだけ適用します。
このrenderer補正を広告するoutput transformへ混在させないことで、DOM/
pointer routingが180度反転するのを防ぎます。

overlay sceneはtransform前のmode物理サイズをcanonical viewportとし、DRMの
scene transform、DOM hit-test、IME caretの逆変換/順変換を同じcoordinate contract
へ揃えます。DRM hardware mode切替は **opt-in** (`NEXUS_DRM_HARDWARE_MODESET=1`) で
実装済みで、実機 (2画面 DRM / eDP + HDMI) で客観計測済みです (mode identity の
変化・出力サイズの変化・元modeへの復元・opt-in無しなら `failed`)。physical
output disableも **opt-in** (`NEXUS_DRM_PHYSICAL_OUTPUT_DISABLE=1`) で実装済みで
(headlessではsoftware相当)、実機 (2画面 DRM / eDP + HDMI) で客観計測済みです
(connector停止・`wl_output`消滅・`/api/outputs`からの消滅・再enableで復活・
出力集合の復元・opt-in無しなら `failed`)。eDP/HDMI の両出力で目視確認も済み
(対象画面が消灯し、再enableで復帰)。
monitor transform変更 (D-3) も **opt-in** (`NEXUS_DRM_HARDWARE_TRANSFORM=1`) で
実装済みで、headlessではsoftware相当 (出力のtransform stateを書き換えるだけ) です。
座標系は `wl_output.transform` = monitor transform、Wayland logical space =
post-transform、scene (窓・layer・cursor) = display space、overlay DOM =
source space (mode.size) のまま焼く、です。実機客観計測は
`scripts/device-verify/transform-check.sh`、目視確認は
`scripts/device-verify/transform-manual.sh` を使います。実機客観計測は
eDP/HDMI × 90/180/270度 の全6組み合わせで済み (Test/Apply の `succeeded`・
headのtransform更新・post-transformのlogical size・元transformへの復元・
opt-in無しの `failed`)、目視確認も eDP/HDMI の両出力で完了しています。

### アーキテクチャ

```
内蔵UI                                      外部Web process
設定JS (Nexus.*)                            browser/WPE
   │ JsRequest                                  │ Canvas/WebGL/Three.js
   ▼                                            ▼
Blitz: HTML/CSS                         Wayland surface (xdg/layer-shell)
   ├─ html5ever → DOM                        │
   ├─ Stylo     → CSS                        │
   ├─ taffy     → レイアウト                  │
   ├─ parley    → テキスト整形                │
   └─ vello_cpu → CPU raster                  │
   │                                            │
   ▼                                            │
Pixmap ──> GL texture                         │
   │                                            │
   └──────────────┬─────────────────────────────┘
                  ▼
render.rs: background → window → layer → overlay → IME/cursor
```

追加/拡張するモジュール (予定):

| モジュール | 役割 |
|---|---|
| `src/ui/blitz.rs` | Blitz(本物CSS) UIエンジン、`/ui/`資産ローダ |
| `src/image_cache.rs` (候補) | PNG/JPEG/WebP/SVGのdecode/cache。Blitz対応範囲を確認する |
| `src/ui/scene.rs` | 出力別overlay DOM/input/texture scene、global focus/IME routing、hotplug lifecycle |
| `src/web_surface.rs` (候補) | 外部browser/WPEのprocess起動とWayland surface管理 |
| `src/render.rs` | レイヤ合成、damage、テクスチャ再利用 |
| `src/boot.js` | 新APIと`frame`イベント。Canvas命令は内蔵しない |
| `docs/js-api.md` | APIリファレンス |

### 対象要素とAPI草案

```js
// 1) 全画面オーバーレイ (実装済み)
await Nexus.setOverlay(`<div style="...">...</div>`);

// 2) 出力バー/パネル (候補API)
await Nexus.setLayer("bar", {
  output: "eDP-1", anchor: "top", height: 34,
  html: `<div style="...">...</div>`,
  input: true,
});

// 3) 窓・タイル装飾 (候補API)
globalThis.__nexus_on_decoration = (win) => ({
  html: `<div class="frame" style="...">...</div>`,
  inset: 6,
});

// 4) 外部Canvas/WebGL/Three.js
// 新しいcompositor APIは作らず、browser/WPEを通常のWayland clientとして
// 起動する。clientはxdg-shellまたはlayer-shellで全画面/出力固定にする。
```

外部browserはたとえば次のような別processで起動でき、Three.js/Canvas APIは
browser内で完結する。

```sh
WAYLAND_DISPLAY=wayland-nexus-0 chromium \
  --ozone-platform=wayland --app=file:///home/me/three-demo/index.html
```

- 候補の`input: true` layerはHTML hit-testと`html-click`/`html-hover`配送を行う。
- `__nexus_on_decoration`は窓ごとに結果をcacheする。
- 外部browser contentはcompositorのBlitz engineを経由せず、通常のWayland
  surfaceとしてfocus/damage/screencopy処理へ参加する。

### 実装フェーズ

| フェーズ | 内容 | 主なAPI/方式 | ロードマップID | 優先度 |
|---|---|---|---|---|
| A | CSS表現力 + damage/再描画 | 既存 `setOverlay`、`on("frame")` | — | 実装済み |
| UiScene | 出力別overlay UiScene | DOM/input/texture scene分離、global focus/IME、hotplug lifecycle | E-1 (基盤) | 実装済み |
| B2 | 出力別layer/window scene | layer/windowのscene化とz順・入力 | E-1a (layer) / E-1b, E-1c | P1 (layer と window decoration は **実装済**、tile は未着手) |
| B | 画像・SVG/背景 | `<img src>`、`background-image`、`/ui/` アセット | E-2 | P1 (**実装済**) |
| C | 外部browser content | browser/WPEをWayland clientとして起動 | E-9 | P1 |
| E | GPU renderer migration | wgpu + Vello/rasterizerへの一括移行 | R-2 | P2 |
| F | 任意WPE/WebKitGTK連携 | 任意feature、外部process境界 | X-4 | P3 |

> 優先順位・依存関係・各項目の完了条件は [ロードマップ (統合版)](../../docs/roadmap.md) を参照。

#### Phase A: CSS表現力と再描画効率

- `linear-gradient`/`radial-gradient`, `box-shadow`, `opacity`, `border`,
  `transform` (translate/scale/rotate), `overflow:hidden`, `position:absolute`,
  `z-index`, `background-image`, `letter-spacing`, `line-height`, `text-align`。
- オーバーレイを**dirty矩形のみ**再描画し、内容ハッシュで静的UIの再生成を抑える。
- 目標: 静的メニュー/バーで毎フレーム再描画しない。

#### Phase B: 画像・SVG・背景

- `<img src>` と `background-image`。ローカルは `file:` のみ許可
  (`http(s)`/`data:` は拒否)。PNG/GIF/JPEG/WebP/SVGに対応。
- デコード結果をLRUキャッシュ (サイズ上限付き)。背景は `cover/contain/tile`。
- 目標: 壁紙・アイコン・ロゴを設定だけで表示。
- **実装済み (E-2)**: `/ui/` 名前空間とテンプレートの相対URLからPNG/GIF/JPEG/
  WebP/SVGを読み込みます。読み込みバイトはプロセス共有LRUキャッシュ
  (1ファイル8MiB・全体32MiB・128エントリ)、decode済み画像はscene-local cache。
  ヘッダ寸法で16Mpx超の画像は拒否し、壊れた画像ではsceneが落ちません。
  `/api/state` の `uiScenes[].images` と `assetCache` で観測できます。
  詳細は [JS API](../../docs/js-api.md#画像-svg-アセット-img--background-image--ui)。

#### Phase B2: レイヤ/アンカー (出力別layer/window scene)

- `overlay` (全画面) に加え、`layer` (出力別バー) と `window/tile` (装飾・タイル) を
  シーンとして管理。z順は background → decoration → window → layer → overlay。
- 出力ごとの排他ゾーン (`usable`) と連動し、バーが窓を隠さない。
- 目標: 出力別バー、窓枠/影/ラベル、カスタムタイル (HTML/CSS) を実現。
- **実装済み (E-1a)**: `Nexus.setLayer(id, spec)` / `Nexus.setLayerFor(output, id, spec)`
  で出力固定のHTML/CSS layerを定義できる (`anchor` 4方向、`size`、`input`、`z`)。
  layer sceneはoverlayとは別のsceneで、DOM/hover/focus/text input/IMEはscene-local、
  global keyboard focusはregistry全体で1つ。source policyはdetachで消えず、
  replugで再適用される。詳細は [JS API](../../docs/js-api.md#nexussetlayerid-spec--nexussetlayerforoutputname-id-spec)。
- **実装済み (E-1b)**: `__nexus_on_decoration(win)` が窓ごとに
  `{html, inset, input}` を返すと、窓の周囲に敷くHTML/CSS frame scene
  (`SceneSlot::Decoration`) として生成される。z順は window より背面
  (`background → decoration → window → layer → overlay`)、viewport は
  「窓 + inset*2」。装飾を持つ窓は server-side の dim/titlebar/border が無効化
  (shadow は server-side が残る)。`input` 既定 false (client へ素通し)、true の
  ときだけ pointer routing へ参加し、窓本体は client 所有領域として除外する。
  focus/hover/title/レイアウト変化で再解決し、窓を閉じると scene も破棄する。
  `Nexus.dom.request({..., decoration: winId})` と
  `Nexus.timeline({tracks:[{decoration: winId}]})` で装飾 scene を操作できる。
  詳細は [JS API](../../docs/js-api.md#nexus_onc_decorationwin---html-inset-input--null)。
  custom tile は未着手。

#### Phase C: 外部browserによるCanvas/WebGL/Three.js

- Canvas 2D/WebGL/WebGPU/Three.jsはbrowser process内で実行する。
- compositorはbrowserをxdg-shellまたはlayer-shell clientとして起動し、surface
  focus、damage、screencopy、座標変換だけを共通経路へ載せる。
- `Nexus.on("frame")`は内蔵CSS UIの更新通知として残す。browser側の描画loopは
  browser compositorが担当し、deno_coreへCanvas命令を移植しない。
- 目標: 既存ブラウザ資産とThree.jsエコシステムをCompositorのWayland surfaceとして
  再利用し、Compositor側にWeb engine依存を増やさない。

#### Phase E: GPU renderer migration

- `wgpu` + Vello/任意のGPU rasterizerへ、scene生成からpresentまでを一括移行する。
- CPU版はfallback/比較用として維持できるが、CPU/GPUを同じsceneへ部分mixする
  hybridは採らない。
- easing/timeline、`reduceMotion`連動、frame budget (例: 8ms)、動的品質
  (アニメ中はshadowを簡略化)もrendererと 함께設計する。
- 目標: 60fpsの滑らかなアニメと大画面での軽量描画。

#### Phase F: WPE/WebKitGTK (任意・非コア)

- WebKitGTK/WPE連携を任意featureまたは外部processとして検討する。
- フルHTML5/動画/フォームが必要な場合の逃げ道。コアの必須依存にはしない。

### 性能目標

- 静的UI: アイドル時にオーバーレイ再描画0回/秒。
- アニメ: 1920x1080で60fps、1フレーム8ms以内 (CPUは30fps目標)。
- 内蔵UIは変更時のみtexture転送。外部browser contentは通常のWayland surface
  としてdamage/presentする。

### セキュリティと安定性

- 内蔵UIの外部リソースは許可リスト制。`data:`/`file://`はサイズ上限。
- HTML深さ (既存256) と画像最大辺・総ピクセルに上限を設ける。
- 外部browser/WPEは別process・別sandbox。privileged global権限を渡さない。
- 失敗はlayer/surface単位で隔離 (parse/decode/render errorで全体を落とさない)。
- `Nexus.setOverlay`等は信頼済み設定からのみ呼ばれる前提を維持。

### テスト計画

- 単体: CSS parser/layout、画像decode、hit-test、座標変換、literal `setText` /
  markup `setHtml`、構造mutation後のlayout/paint tree再build。
- `UiScene`: startup scene ID、scene-local DOM/editor state、registry-wide focus 1個、
  `(sceneId, generation)` IME target、commit serial epoch fencing、focused input
  削除・`disabled`、overlay disable cleanup。
- 出力lifecycle: DRM/headless hotplug・resize reconcileとscene registry同期が
  後続input routingより前に行われること、unplug/replugのscene ID、resize後の
  viewport更新。
- ピクセル: 既存 `NEXUS_UI_TEST` を拡張 (グラデ/影/画像のgolden)。
- e2e: layer/装飾/タイル描画、`html-click`、`frame`アニメ、出力別bar。
- browser/WPEは任意profileで、surface合成・focus・座標・screencopyを検証。
- 性能: `damage_area`/`last_frame_ms`で静的時の再描画0を検証。

### 非目標

- 汎用browser engineの再実装、任意の `<script>` 実行、ネットワーク既定許可。
  3D/Canvascontentは外部processに委譲する。
- Rustプラグイン機構 (JS/HTMLで足りる範囲を優先)。

### マイルストーン (目安)

- **M1 完了**: 内蔵UIをBlitzへ移行 (本物のCSS/画像/transform/transition)。
- **M2 完了**: `/ui/` 資産ローダ (画像/CSSをファイル限定で許可)。
- **M3 完了**: CSSアニメの連続描画、`Nexus.dom.*` (setStyle/setText/setHtml/
  setAttribute/removeAttribute/addClass/removeClass/toggleClass/focus/scrollBy)、
  `data-nexus` 要素の click/enter/leave/focus/blur (`__nexus_on_element`)、
  `:hover`/`:focus` の反映、`overflow:auto` のホイールスクロール、
  オーバーレイ `<input>` へのキーボード入力 (Tier 1、ラテン文字+編集キー)。
  `setText`はliteral text、`setHtml`はmarkupとして区別し、構造DOM mutationは
  layout/paint treeを即時再buildします。DOM/editor stateはscene-local、keyboard/
  IME recipientはregistry全体で一つのglobal focusです。部分再描画の設計調査は
  [`docs/partial-redraw.md`](../../docs/partial-redraw.md)、IME統合のスコープ判断と実装は
  [`docs/ime.md`](../../docs/ime.md) (Tier 2 = プロセス内 text-input-v3 クライアントで
  外部IME連携。候補位置追従とtarget/serial fencingまで実装し、実機 fcitx5 + mozc
  で変換・確定を検証済み)。
- **M4 完了**: `templates/<name>/ui/index.html` をUIとして読み込み。
- **M5 一部完了 (描画性能)**: Blitz のラスタライズを
  `anyrender_vello_cpu/multithreading` で並列化し、描画先(`VelloCpuImageRenderer`)を
  サイズ変更時のみ作り直す (画像キャッシュ維持・毎フレームの確保を削減)。
  `painter.finish()` は multithreading 時に `flush()` を要求するため
  `anyrender::ImageRenderer` 経由に変更。`/api/stats/frame` に `overlay_ms` /
  `overlay_renders` / `overlay_animating` を追加。
  1080p のアニメ継続で **デバッグ 278ms→約70ms (約4倍)、リリース約1.8ms/フレーム**。
  残: GPU renderer (`wgpu` + Vello等) への一括migration、dirty領域のみの再描画。
- M6 未 (任意): 外部browser/WPE連携。Canvas/WebGL/Three.jsは内蔵せず、
  Wayland clientとして合成する。

## HTTPブリッジ

compositorは `http://127.0.0.1:3939/` でローカルHTTPブリッジを出す。
**`/api/*` と `/events` は読み取りも含めてトークン必須** (loopbackは他ユーザからも
到達できるため)。トークンは起動時に生成され
`$XDG_RUNTIME_DIR/nexus-bridge-token` (0600) に書かれる。ブラウザをキオスク起動
するときはURLフラグメントで渡す (フラグメントはサーバへ送信されない):

```bash
TOKEN=$(cat "${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/nexus-bridge-token")
env -u LD_LIBRARY_PATH WAYLAND_DISPLAY=wayland-nexus-0 firefox \
  --kiosk --no-remote --profile /tmp/nexus-ui \
  "http://127.0.0.1:3939/ui/taskbar/taskbar.html#token=$TOKEN"
```

- `GET`: `/api/windows /api/output /api/outputs /api/version /api/capabilities
  /api/apps /api/theme /api/stats/cpu /api/stats/memory
  /api/stats/battery /api/stats/network /api/stats/frame
  /api/state /api/config /api/errors /api/debug /api/ime /api/layers
  /api/marks /api/templates /api/xwayland /events(SSE) /ui/<path>`
- `POST`: `/api/spawn /api/focus /api/close /api/relayout
  /api/launch /api/keybinds /api/overlay /api/overlay-for /api/configure /api/marks /api/input
  /api/hit-test /api/emit /api/eval /api/config/validate /api/errors/clear
  /api/window/flags /api/window/rules /api/workspace`
- 127.0.0.1のみバインド。外部Originは403。CORSはローカルOriginのみエコー。
  同時64接続＋レート制限 (認証通過後のみ課金)。接続処理は固定ワーカープール
  (接続毎にOSスレッドを作らない)。トークンはヘッダ
  (`X-Nexus-Token` / `Authorization: Bearer`) で渡す (`?token=` は不可)。
  読み取り系GETと`/events`はCookie (`nexus_token`) も許容 (EventSource用)。
  `/ui/<path>` の静的配信はトークン不要。ヘッダ各行8KiB・合計64KiB、
  本文1MiB (超過は413)。SSEは同時16接続まで (超過は503)。
  `$XDG_RUNTIME_DIR/nexus-bridge.sock` (unix, 0600) も提供。親ディレクトリが
  本人専用 (0700相当) ならunix接続はトークン省略で信頼する。
  `NEXUS_BRIDGE_INSECURE=1` でトークン不要 (開発専用)。トークンを生成できない
  場合 (乱数源異常) はTCPを起動しない。

## 実機DRMバックエンド (マルチ出力)

`--features drm` で libseat + udev + GBM/GLES + libinput の実機バックエンドを
ビルドできる。**TTYから起動すること** (Waylandセッション上で起動するとGPUの
DRM masterを奪い合うため動かない)。既定ビルド (winit) には影響しない。
`NEXUS_BACKEND=auto` (既定) は親Wayland/X11が無く `/dev/dri/card*` があれば
DRM、それ以外はwinitを選ぶ。

```bash
# P0検証はdebug buildのみを使う
nix develop --command cargo build --locked --features drm --bin nexus-compositor

# TTY (Ctrl+Alt+F3等) に切り替えてから
NEXUS_BACKEND=drm ./target/debug/nexus-compositor
# デバイス/モードを明示する例 (vkms・第2GPU・120Hz優先モード)
NEXUS_BACKEND=drm NEXUS_DRM_DEVICE=/dev/dri/card1 NEXUS_REFRESH=120 \
  NEXUS_SUPER=1 ./target/debug/nexus-compositor
```

前提:

- libseat が使えること (seatd または systemd-logind)。seatd の例:
  `sudo systemctl enable --now seatd`。ユーザーは `video` グループに所属。
- 接続済みコネクタをすべて駆動し、左から右へ並べる。挿抜は udev イベントで即時、
  加えて2秒間隔でも再走査する。`NEXUS_OUTPUT` で使用出力を絞れる。
- XWayland を使う場合は TTY 側でも `Xwayland` が PATH にあること。

### VM / vkms で先に試す (推奨)

実機前に **vkms (仮想KMS)** や **QEMU + virtio-gpu** で先に検証できる。
`scripts/drm-smoke.sh` はDRM起動〜ブリッジAPI (出力/クライアント起動/ヒット
テスト/疑似入力/フレーム統計) までを自動確認する。

```bash
sudo modprobe vkms                       # /dev/dri/cardN が増える
NEXUS_DRM_DEVICE=/dev/dri/cardN ./scripts/drm-smoke.sh
# DRM不可でも失敗扱いにする場合
NEXUS_DRM_REQUIRE=1 ./scripts/drm-smoke.sh
```

- vkms は入力を持たないため、確認はブリッジAPIの疑似入力で行う。
- 目視確認は QEMU (`-device virtio-gpu-pci`) か実機TTYで行う。
- 先に `weston --backend=drm-backend.so` 等が動くか確認すると切り分けやすい。
- `scripts/drm-smoke.sh` は親Wayland上での誤爆を防ぐため、TTY外では
  `NEXUS_DRM_DEVICE` 未指定だと実行を拒否する。

### 実機検証結果 (Fujitsu FMVWE3U27 / i915 / NixOS)

2026-10時点で確認できたこと (commit `626470a`):

- `scripts/drm-smoke.sh` 6/6 (起動・出力・foot spawn・hit-test・疑似入力・frame統計)
- 目視: 全画面描画・入力・アニメーション (ネストより滑らか)
- Atlas (既定config) と standard.js の両方で起動
- `Ctrl+Alt+F1..F12` のVT切替と復帰 (libinput suspend/resume + DRM activate)
- 終了 (`Ctrl+Alt+Esc`) でTTYコンソールへ復帰
- `nix develop .#runtime` による実行用closure配布 (rustc/cargoなし)
- Ly (`services.displayManager.sessionPackages`) の一覧に表示され、
  起動・ログアウトできる (Niriと併存)
- XWayland: `xeyes` が `x11:true` / `XEyes` としてマップ・描画
- dmabuf: GLクライアント `es2gears_wayland` がdmabuf経由で描画
- screencopy: `grim` で1920x1080 PNGを取得 (xeyes/gearsが写る)
- 権限: `video`グループ無しでも `/dev/dri/card1` に `user:luke:rw-` (uaccess ACL)

2026-10-30 追加で確認 (入力設定):

- `Nexus.configure({keyboard:{layout:"jp",variant:"kana",repeatDelay,repeatRate}})`
  で実行時にXKB切替・リピート変更が反映される (`/api/state` の `keyboard` で確認)。
- `Nexus.configure({input:{...}})` でタッチパッド (`06CB:CE2B`, `event7`) へ
  タップ/タップドラッグ/自然スクロール/加速/加速プロファイルが適用される。
  非対応デバイス (キーボード等) は警告のみで継続する。
- 起動時点で既存デバイスを把握できるよう、libinput の初回 `dispatch` を追加
  (これが無いと最初の入力までデバイス設定が適用されなかった)。
- 修正: i915 で `gbm surface: AsDmabufError(UnsupportedBuffer)` となっていた
  問題を、smithay の `backend_gbm_has_fd_for_plane` 有効化で解消 (tiled/CCSの
  マルチプレーンdmabuf exportに対応)。

未検証: サスペンド/蓋、2画面実機、明示的なexplicit-sync/dmabuf feedbackの
ネゴシエーション (描画自体はGLクライアントで確認済み)。

`card0` が simpledrm、`card1` が i915 の構成では
`NEXUS_DRM_DEVICE=/dev/dri/card1` を明示する。`scripts/report-spec.sh` で
モデル/GPU/コネクタ/render nodeを確認できる。DRM起動中はコンポジタがTTYを占有し、
スモークの `PASS/FAIL` が見えなくなるため `> /tmp/nexus-smoke.out 2>&1` で
ファイルへ逃がす。

`fish` では `VAR=値 cmd` が使えないため `env VAR=値 cmd` か
`set -x VAR 値` を使う。`nix develop` 内はNix storeの `systemctl` がPATH先頭に
来ることがある。DM操作はシェルを抜けるか `/run/current-system/sw/bin/systemctl` を使う。

`WARN Unable to become drm master, assuming unprivileged mode` が出る場合は、
停止したDMの旧セッションが残っている。`loginctl list-sessions` で確認し
`loginctl terminate-session <ID>` で終了してから再実行する。

### NixOS (`programs.nexus`)

flake は `packages` / `apps` / `overlays` / `nixosModules` を同梱する。
モジュール名は既存の Sonatype Nexus (`services.nexus`) と衝突するため
`programs.nexus` にしている。

```nix
# flake 入力
inputs.nexus.url = "github:krluke/Compositor";
inputs.nexus.inputs.nixpkgs.follows = "nixpkgs";

# configuration.nix
{ inputs, ... }: {
  imports = [ inputs.nexus.nixosModules.default ];
  programs.nexus = {
    enable = true;
    user = "luke";                 # 既存ユーザー。DRM/input は logind 経由。
    template = "atlas";            # autoStart サービスが使うテンプレート
    templates = [ "atlas" "standard" ];  # ログイン画面に並べるテンプレート
    # configFile = "/home/luke/nexus.js";
    # settings.NEXUS_DPMS_TIMEOUT = "600";
    # autoStart = false;           # Ly/greetd から起動する場合は false
  };
}
```

- `enable = true` は tty1 上に systemd サービスとして起動し、終了/クラッシュ時に
  `Restart=always` で自動再起動する (`programs.nexus.autoRestart`)。
- display-manager から起動する場合は `autoStart = false;` にすると、
  `templates` ごとの `.desktop`（`Nexus (atlas)` / `Nexus (standard)` 等）を
  `services.displayManager.sessionPackages` に提供する。ログイン画面で選べる。
  詳細は [`docs/templates.md`](../../docs/templates.md)。
- suspend/蓋閉じは logind がセッションを pause → libseat 経由で DRM/input を
  解放し、復帰時に再取得する。lid の挙動は
  `services.logind.settings.Login.HandleLidSwitch = "suspend";` 等で設定する。

`nix run github:krluke/Compositor` でもDRMセッションとして起動できる。CLI:

```sh
nexus-compositor --backend drm --config ./nexus.js --scale 1.5
# --output / --refresh / --drm-device / --socket も同様 (NEXUS_* を上書き)
```

現時点の制限:

- 単一GPU。出力の挿抜は udev イベント＋2秒ポーリングで追従する。
- 描画は `DrmCompositor` 経由。シーンをオフスクリーンテクスチャに焼いて
  主面へ合成し、カーソルは **HWカーソルプレーン** へ載せる
  (名前付きカーソルはメモリ裏付け要素、クライアントのshmカーソルも対応)。
  カーソル面が使えない場合 (サイズ超過/HiDPI/非対応フォーマット) は
  主面へのソフトウェア描画へ自動フォールバックする。
- direct scanout は未対応。シーンを事前合成するため、全画面アプリも
  クライアントdmabufを直接scanoutせず合成する。
- explicit sync は未対応。linux-dmabuf feedback はDRMで対応
  (screencopy はDRM経路にも接続済みで `grim` が使える)。
- CIではコンパイル/lintのみ検証し、実機描画は検証しない
  (VM/vkmsの自動化はロードマップ Phase 6)。

## 動作確認

```bash
nix develop
./scripts/check.sh  # fmt/clippy/test/e2e を一括実行 (CHECK_E2E=0でe2e省略)
cargo test          # 単体テスト (golden画像回帰を含む)
UPDATE_GOLDEN=1 cargo test golden_  # CPU描画goldenを意図的に更新
UPDATE_GOLDEN=1 ./tests/e2e.sh      # 実フレームgoldenを意図的に更新
./tests/e2e.sh      # headless統合テスト (要: 親Wayland。weston --backend=headless)
                    # ソケット/ポートは自動で分離される (並列実行可)
cargo run
```

e2e は compositor を起動し、HTTPブリッジ経由で起動・spawn・装飾・API・
ブリッジ認証・idle-notify・IME・virtual-keyboard routing・layer-shell (swaybg)・拡張プロトコルのグローバル
広告 (pointer-constraints/ショートカット抑止/data-control/tearing-control/
session-lock)・フレーム統計・生入力/ヒットテスト・UI PNG・Atlasタイル/航行/
カメラアニメ・ウィンドウルール・レイアウト契約v2・セッション復元 (argv含む)・
XWayland (X11窓のマップ/close)・ログ衛生・golden画像一致 (CPU描画と実フレーム)・
出力別layer scene・画像/SVGアセット (読込・LRUキャッシュ・壊れた画像)・
アニメーションtimeline (scene横断・easing一括管理・reduceMotion・frame budget・
動的品質)・窓装飾scene (per-window HTML/CSS frame・focus/hover連動・closure時破棄)
を検証します。自動回帰の現時点のbaselineは構造的な **unit 523件**、
DRM feature込みの **unit 542件**、実compositor/pixelを含む
**integration E2E 467項目**と、実DRM session-lock screencopyの **1項目**です。
default unitは523 passed / 0 failed、DRM unitは542 passed / 0 failed、
full E2Eは467 passed / 0 failed、対象UiScene E2Eは27 passed / 0 failedを
確認済みです (CI runnerにはAlacrittyのdesktop entryが無く
「launch Alacritty via app id」1項目がSKIPされるため、CI側の集計は
465 passed / 0 failed / 1 skipped になります)。default/DRM release buildも
成功済みです。CIは
`.github/workflows/ci.yml` (fmt/clippy/test/e2e、`--features drm` のテスト含む)。
Cargo registryと `target/` は依存lock/rustc/nixpkgsをキーにした `actions/cache` で
再利用できる。

### ローカル e2e が起動直後に応答しなくなる (weston の DPMS sleep)

e2e は compositor を **winit の子ウインドウ** として起動するため、親の
Wayland コンポジタ (weston) がフレームを配信しないと応答できません。
weston は idle で DPMS off へ落ちると idle 出力の frame callback を
止め、e2e の compositor は最初のフレームを待つまま停止します (bridge の
`/api/eval` が `eval timed out` になり、wayland-info も応答しません)。

- 対処: e2e の前に weston (headless) を再起動する
  (`weston --backend=headless-backend.so --socket=wayland-1 --width=1920 --height=1080 --idle-time=0 &`)
- **防止**: `--idle-time=0` を付けると idle タイマーが切れたままなので
  DPMS off へ入らない。CI (`ci.yml`) も同じ指定をしている
- 判別: weston のログに `entering sleep mode: DPMS off` が出る
- 防止: e2e 内の `wayland-info` 呼び出しは timeout 付きなので、
  ハング時は CI ジョブの timeout を待たずに失敗として検出する
- 防止: compositor は SIGINT/SIGTERM を受けると猶予 10 秒の watchdog を
  起動し、メインループが block したままでも `setitimer` の期限で `_exit` する。
  テスト側 (`tests/e2e.sh`) の停止待ちも `stop_pid` / `wait_pid` で有界化
  してあり、`kill` 後の `wait` でハングしない

### 実機 (2画面) の客観計測

`scripts/device-verify/` に、DRM 実機で **客観的に** 判定できる計測ツールを
収録しています (点滅の背景色パッチ検出、ring 幾何、layer/装飾の DOM 反映、
SIGTERM 停止時間)。使い方は `scripts/device-verify/README.md` を参照。

2026-12-01 の実機計測 (nixos-btw / i915 / eDP-1 + HDMI-A-1、`deployed`=`7629d2d`)：

- **点滅なし**: 部分更新が起きている busy client 窓で clear ピクセル
  **0件 / 24フレーム** (上端 strip も 0/24)。差分 bbox は時刻テキスト領域のみ
- **ring は窓に隙間なく密着**: 内端 = 窓縁 (隙間 0)、ring 外端どうしに
  **80px の背景帯** (重なりなし)
- **layer DOM**: global 指定は両出力で同一 (126px)、`output` 指定は対象出力
  のみ変化 (95px)、復元成功
- **装飾 DOM**: 差し替え対象窓だけ変化、他窓は 0px (双方向に独立)、復元も完全一致
- **SIGTERM**: **567ms** で graceful 終了 (watchdog は保険)

なお `grim` 等の screencopy は compositor に全画面damageを強制するため、
スクリーンショットだけでは点滅の差分を**原理的に**検出できません。実判定は
部分damage中の目視で、計測スクリプトは補助です。詳細は
[`docs/two-screen-check.md`](../../docs/two-screen-check.md) を参照。

## トラブルシューティング

### `EGLCreateSurface(BadAlloc)` / `BAD_SURFACE` が毎フレーム出る

`render()` 内で `frame.finish()` 後に `renderer.wait(&sync)` を呼ぶと、
`wait()` 内の `make_current()` (サーフェスなし) がEGLウィンドウサーフェスを
壊し、直後の `eglSwapBuffers` が `BAD_SURFACE` になる。本コンポジタは
`wait()` を呼ばず `finish()` の `SyncPoint` を破棄する (単一GLESでは
swapが暗黙同期を提供)。

## 実装状態

プロトコル/機能の対応状況。`委譲` は smithay のハンドラを登録して実装。

### プロトコル

| 区分 | 対応 |
|---|---|
| コア | `wl_compositor` `wl_shm` `wl_seat` `wl_output` `wl_data_device` `primary-selection` |
| shell | `xdg_wm_base` (装飾=server-side固定) `xdg_popup` `xdg-activation` `xdg-decoration` `xdg-dialog` `xdg-toplevel-icon` `xdg-system-bell` `xdg-foreign-v2` `xdg-toplevel-tag` |
| 入力 | `wl_pointer/keyboard` `wl_touch` `relative-pointer` `pointer-constraints` (locked/confined) `keyboard-shortcuts-inhibit` `pointer-gestures` (疑似入力で発火可)。tablet protocol/eventは未実装・未広告 |
| IME | `zwp_text_input_manager_v3` `zwp_input_method_manager_v2` (候補ウィンドウ追従) `zwp_virtual_keyboard_manager_v1` (canonical path + device/inode + metadata許可リスト制、key routing hook) |
| 表示 | `wlr-layer-shell` `wp-tearing-control-v1` `fractional-scale` `viewporter` `presentation-time` `content-type` `alpha-modifier` `commit-timing` `fifo` `single-pixel-buffer` `cursor-shape` `wlr-output-management-v1` |
| dmabuf | `zwp_linux_dmabuf_v1` (explicit-sync/feedback は無) |
| 選択 | `wl_data_device` `primary-selection` `zwlr-data-control-v1` `ext-data-control-v1` (クリップボードマネージャ向け。許可リスト未設定なら非広告) |
| セッション | `idle-inhibit` `ext-idle-notify-v1` `ext-session-lock-v1` (許可リスト未設定なら非広告) |
| サンドボックス | `wp-security-context-v1` (専用ソケット経由で接続する隔離クライアント) |
| キャプチャ | `zwlr-screencopy-v1` (wl_shmのみ。grim等) |
| トップレベル | `ext-foreign-toplevel-list-v1` |
| X11 | `Xwayland` + `xwayland-shell-v1` (X11クライアントを通常窓として統合。クリップボード/Primaryを双方向ブリッジ) |
| 未実装 | `wl_subcompositor` `image-copy-capture` `drm-lease` `color-management` `ext-input-capture` |

### 入力・描画・WM

- **入力**: ポインタ座標は surface 原点基準、光学ズーム時は表示矩形でヒットテスト＋
  バッファ座標へ逆スケール。ホイール/タッチパッドのスクロール転送、キー自動繰り返し、
  Caps/Num/AltGr。生入力フック＋グラブ＋ヒットテスト。IME＝任意言語。layer-shell
  へのポインタ/キーボードフォーカス。pointer-constraints (locked/confined)、
  キーボードショートカット抑止、セッションロック中の入力隔離。pointer-gestures は
  疑似入力で発火できる (実入力は winit に無く、DRM/libinput 移行後)。
  **タッチは winit のイベントを座標下の面へ `wl_touch` として転送** (`touch`
  capability)。ポインタジェスチャは `/api/input` の疑似入力 (`gesture-swipe-*`/
  `gesture-pinch-*`/`gesture-hold-*`) で `PointerHandle` へ流せる。ペン/タブレットは無し。
- **クリップボード**: Waylandの選択 (クリップボード/Primary) をX11クライアントへ、
  X11の選択をWaylandクライアントへ、XWayland経由で双方向に提供する。
- **描画**: 変化検出で無変化時は描画スキップ (`/api/stats/frame` で FPS/所要ms/
  キャッシュ数/変化領域推定を観測可)。シャドウ/ディム/角丸/縁/方眼/タイトル/HTML
  オーバーレイ。ウィンドウ内容は commit で更新。**DRMはポインタ移動とクライアント
  commit の部分再描画に対応** (winit はスワップチェーンを保持しないため全面描画)。
  explicit-sync・GPUテキストは無し。
- **WM**: 配置はJS委託＋内蔵グリッド (排他ゾーン反映)。フォーカス巡回・click-to-focus・
  ドラッグ移動・最大化/フルスクリーン。`Nexus.setWindowFlags` でフロート
  (ドラッグ移動/右ドラッグリサイズを保持)/最小化/常に前面/所属ワークスペースを指定でき、
  `Nexus.setWorkspace` で表示集合を切り替える。

## 現状評価 (2026-11-28)

実測 (コード量・プロトコル面・テスト・実行ログ) とコード/設定レビューに基づく自己評価。
**位置づけ: Beta相当。Phase 2/5 完了、Phase 3 は HWカーソルまで、Phase 4 は
マルチ出力＋udevホットプラグ＋`wlr-output-management-v1` (configuration状態機械、
test/apply、apply後・hotplug時のmanager通知、opt-inのDRM hardware mode切替・
physical output disable・monitor transform変更) まで実装済み。基本的な2画面描画と
user実施のprotocol/page-flipチェックは完了し、実機monitorのmode切替 (D-1)・
physical output disable (D-2)・実monitor transform変更 (D-3) も,opt-in付きで
実機客観計測と目視確認まで完了しています。残る穴はphysical connector hotplug
とdirect scanout・explicit-sync・Phase 6 のDRM自動テスト、
および `main.rs` モノリス分割。**

| 観点 | 評価 | 根拠 |
|---|---|---|
| アーキテクチャ思想 | ◎ | JS/HTTP駆動設定＋HTTPブリッジで挙動を1ファイルに記述。ホットリロード＋失敗時フォールバック |
| プロトコル実装量 | ○ | Smithay delegate macro 39個。IME/layer-shell/pointer-constraints/ショートカット抑止/data-control/session-lock/tearing-control/screencopy/XWayland/xdg-toplevel-tag/XWayland-keyboard-grab/wlr-output-management 対応 |
| ウィンドウ管理 | ○ | 配置はJS委託＋排他ゾーン反映。フロート (移動/リサイズ)/最小化/常に前面/WS毎表示集合をネイティブ指定可 |
| 描画性能 | ○ | 無変化スキップ＋FPS観測＋シーン再利用＋refresh基準frame pacing。**DRMでDPMS・部分再描画・HWカーソルを実機検証済み**。dmabuf v4 feedbackも実装。occlusion短絡・direct scanout (事前合成のため)・explicit-sync・GPUテキストは未。UI(Blitz)のCPUラスタは `multithreading` で並列化 (1080pで約4倍) |
| 入力 | ○ | 生入力フック・IME・拘束/抑止/ロック・touch・疑似ジェスチャAPI対応。**XKBレイアウト/リピートを実行時設定可 (`Nexus.configure({keyboard})`)、libinputデバイス設定 (タップ/自然スクロール/加速/左右入替) 対応**。実ジェスチャ未配線・tablet protocol/eventは未実装・未広告 |
| 安定性/防御 | ○ | 非テストコードの `unwrap()` は0。xwayland の潜在panicも修正済み |
| セキュリティ | ○ | ブリッジは unix socket＋トークン+Origin検査で堅牢。`/api/eval` は既定無効 (`NEXUS_ALLOW_EVAL=1`)、設定JSの読込は所有権検査 (本人/root所有かつgroup/other書込不可)、CWD設定は `NEXUS_TRUST_CWD=1` 限定、privileged globalは canonical path + device/inode + metadata許可リスト、未設定なら **広告しない** (fail-closed)、screencopy保留は64件上限、接続処理は固定ワーカープool。残: `spawn`とLD_PRELOAD耐性を持つhelper token方式 |
| テスト | ○ | baselineは構造性unit 523 (golden/Blitz描画含む)/DRM feature込みunit 542＋実compositor/pixel integration E2E 467項目＋実DRM session-lock screencopy 1項目。default unit 523、DRM unit 542、full E2E 467はいずれもpassed / 0 failedを確認済み。default/DRM release buildも成功済み。CI (fmt/clippy/test/e2e、`--features drm` 含む) |
| 構造 | ○− | `main.rs` 2.4k行。共通コアループ (`backend::run_loop`)・描画要素 (`render`)・CLI (`cli`)・ポインタ/ヒットテスト (`pointer`)・全ハンドラ群 (`handlers`)・`NexusState` メソッド (`state`)・キーバインド型 (`keybinds`) は抽出済み。残るは `NexusState` struct 定義とプロトコル global 初期化 |

詳細な課題・セキュリティ所見・改善計画は「[総合レビューと改善計画](#総合レビューと改善計画-2026-10)」を参照。
Atlas固有の評価は [Atlas README](../../templates/atlas/README.md#評価-2026-10) を参照。

## ロードマップ (2026-11-28 統合版)

**正典は [docs/roadmap.md](../../docs/roadmap.md)** です。この章は優先順位の要約で、
详细仕様は旧章（[表現力の拡張計画](#表現力の拡張計画-web-ui--canvas--アニメーション) /
[開発ロードマップ](#開発ロードマップ-実機drm--daily-driver)）に残しています。

### 優先順位の要約

| 優先度 | テーマ | 主な項目 |
|---|---|---|
| **P0** | daily driver 化 | DRM hardware mode set (**実装済 / opt-in**) / physical output disable / 実 monitor transform、session-lock の secure recovery (**実装済 / 実機客観計測済・目視完了**)、XWayland HiDPI、入力経路の実機検証 (F1–F4)、複数 monitor 運用モデル |
| **P1** | 表現力の中核 | 統合 scene model (出力別layer / window decoration / custom tile)、画像・SVGアセット、テーマ、アニメ予算、通知/OSD、アクセシビリティ、外部browser content 連携 |
| **P2** | renderer / platform | overlay dirty 領域再描画、GPU renderer 一括移行、explicit-sync、direct scanout、GPUテキスト、occlusion 短絡 |
| **P1 (継続)** | 運用・検証 | `main.rs` 分割、DRM 自動 CI (vkms/VM)、fuzz、release/bisect 整備、観測 API 拡張 |
| **P3** | 外部連携 | notification daemon、screen sharing portal、DRM lease、WPE/WebKitGTK、multi-seat |

### wave (依存関係順)

1. **Wave 0 土台** — 実機入力検証の残手順、`NexusState` 分割、出力別layer scene、画像アセット、アニメ予算
2. **Wave 1 表現力** — window decoration → custom tile → テーマ → 通知/OSD
3. **Wave 2 daily driver** — DRM hardware control (mode/disable/transform、完了) → session-lock recovery (完了、実機客観計測済・目視完了) → XWayland HiDPI
4. **Wave 3 性能と検証** — dirty 領域再描画 → DRM 自動 CI → fuzz → explicit-sync
5. **Wave 4 GPU / a11y** — GPU renderer 一括移行 (CPU fallback 維持) → アクセシビリティ
6. **Wave 5 外部表現 (任意)** — 外部 browser content → portal/lease/WPE

各項目の完了条件・テスト戦略・リスク・状態一覧は [docs/roadmap.md](../../docs/roadmap.md) を参照。

## 総合レビューと改善計画 (2026-10)

コードベース全体をレビューした結果と、着手順の提案。

### A. アーキテクチャ / コード健全性

**良い点**

- 描画と入力はバックエンド非依存に共有済み (`prepare_scene`/`draw_main_scene`、
  `input::process_input_event`)。DRM部分再描画もこの共有経路に載った。
- エラー処理は良好: 本番コードの `unwrap()` は0、`expect()` は3のみ。レンダ失敗は
  連続カウント＋backoffで回復 (`backend_drm.rs` の render backoff)。
- `unsafe` は8箇所のみ (signal/getrandom/liveness/EGL/screencopy) で境界が明確。
- ブリッジ隔離が良い: HTTPスレッドは `NexusState` に触れず `JsBridge` 経由で
  キュー投入のみ。ポイズン回復も実装。

**改善すべき点 (優先度順)**

1. **`main.rs` モノリス** (`main.rs`: ハンドラ群 / ポインタ・ヒットテスト /
   バックエンド選択・ループが同居、`NexusState` 約52フィールド)。全モジュールが
   `use super::*` で密結合。→ `state.rs` / `handlers/` / `loop.rs` へ分割。
2. **winit/DRMループの重複 (~150–200行)**: session復元・hotkey repeat・config watch・
   snapshot・damage判定・エラーbackoff が両方に存在しドリフト中 (damage/DPMSはDRMのみ)。
   → Phase 2 の「共通コアループ抽出」を先に実施。
3. **潜在panic**: `xwayland.rs` の `expect("XwmHandler called without X11Wm")`。
   切断後コールバックで abort し得た。→ 修正済み。
4. **DRMゲートのテスト**: `render.rs` のdamageテストと `input.rs` のVTテストは
   `#[cfg(all(test, feature = "drm"))]`。CIに `cargo test --features drm` を追加済み。
5. **`/api/eval` がデバッグビルドで既定有効**: 任意JSをメインループ上で最大2秒実行。
   `spawn` は任意コマンド実行。トークン必須だが既定値の危険性を明示する。

### B. セキュリティ所見

**堅牢な点**: トークンは `getrandom`＋定数時間比較、TCPは `127.0.0.1` のみ、Origin厳格一致、
CORSは `*` にしない、接続上限 (64/16)、変更系の監査ログ、乱数源異常時はTCPを起動しない。

**注意点 (リスク順)**

| 重要度 | 事項 | 内容 |
|---|---|---|
| 高 (設計上) | `POST /api/spawn` | 認証済みなら任意プログラム実行。トークン漏洩＝セッション掌握 |
| ~~高~~ 低 | `POST /api/eval` | **既定無効**。`NEXUS_ALLOW_EVAL=1` のときのみ任意JS実行 (起動時に警告ログ) |
| ~~中~~ 低 | CWDの設定読込 | 自分所有or root所有かつgroup/other書込不可のときのみ読込。他は無視し警告。`NEXUS_TRUST_CWD=1` で強制可 |
| ~~中~~ 低 | data-control述語 | `NEXUS_DATA_CONTROL_CLIENTS` のcanonical path + device/inode + metadataで制限。**未設定なら誰も使えず、グローバルも広告しない** (fail-closed) |
| ~~低-中~~ 低 | session-lock | `NEXUS_SESSION_LOCK_CLIENTS` のcanonical path + device/inode + metadataで制限。**未設定なら誰も使えず、グローバルも広告しない** (fail-closed) |
| ~~高~~ 低 | input-method / virtual-keyboard | canonical path + device/inode + metadataの許可リストで制限 (`NEXUS_IME_CLIENTS`、既定 IME のみ) |
| ~~低~~ 低 | 資源枯渇 | screencopy pendingは64件上限、bridge接続は64件上限＋固定ワーカープール (接続毎にOSスレッドを作らない) |
| 低 | レート制限 | プロセス全体で1バケット (per-peerでない)。読み取りは対象外 |

### C. 機能・プロトコルの欠落 (daily driverを阻む順)

- **マルチ出力は部分対応**: 接続済みconnectorをすべて確保し、udevイベント＋
  2秒ポーリングで挿抜に追従。`wlr-output-management-v1` は読み出し＋構成 apply/test、
  apply後とhotplug時のbound manager通知まで実装 (DRM実モード切替はopt-inで実装済、
  physical output disableもopt-inで実装済。いずれも実機客観計測は完了済み)。
  出力別オーバーレイは `Nexus.setOverlayFor` で実装済み (描画状態も出力ごとに独立)。
  出力固定layer (バー/パネル) は `Nexus.setLayer` / `Nexus.setLayerFor` で実装済み。
  残: P0 protocol/vblankと実機monitorの物理mode/transform変更の検証。
- **explicit-sync 無し**: GPUアプリのカクつき/tearing (linux-dmabuf v4 feedback
  は実装済み)。
- **XWayland HiDPI scaling は実装済み** (mutter と同じ Model B: X11 client space =
  logical × scale、`NEXUS_XWAYLAND_HIDPI` で `auto`/`on`/`off`)。X11の
  interactive move/resizeは空実装。
- **パーム検出・感度カーブの細かい調整は未対応** (XKBレイアウト/リピートと
  libinputのタップ/自然スクロール/加速/左右入替は `Nexus.configure` で設定可)。
- **suspend/蓋は logind＋libseat で pause/activate に追従**。inhibitor は無し。
  **自動再起動/NixOS module は対応済み** (`programs.nexus`)。
- P1: 実タッチパッドジェスチャが捨てられている (`_ => {}`、疑似APIのみ) /
  screencopyはshmのみ / foreign-toplevelはtitle・app_idのみ /
  tablet protocol/eventは未実装・未広告。

> 2026-10-31 の追加: HWカーソル (DrmCompositor)、linux-dmabuf v4 feedback、
> udevホットプラグ、flake package/app/overlay、`programs.nexus` NixOS module
> (自動再起動つき)、CLI、`/api/eval`/CWD設定の既定無効化 を実装。

### D. すぐ効く改善 (実装済み)

1. `xwayland.rs` の潜在panic (`expect`) を除去。
2. CI に `cargo test --features drm` を追加 (DRMゲートのdamage/VTテストを実行)。
3. `/api/eval` をビルド種別に関わらず既定無効化 (`NEXUS_ALLOW_EVAL=1` で有効)。
4. CWD相対の設定読込を `NEXUS_TRUST_CWD=1` 限定に。
5. screencopy の保留要求を64件上限に。

Atlas固有の改善 (`passthrough` / `Nexus.setInterval`) は
[Atlas README](../../templates/atlas/README.md#改善履歴) を参照。

### E. ロードマップ補正

Phase 2 (ループ共通化＋headless) を Phase 3 の残りより先に置く。理由: winit/DRM
の重複を解消するとドリフトが止まり、headless バックエンドでDRMロジックを CI 検証
できるようになるため。以降は Phase 4 (マルチ出力) → Phase 5 (運用) → Phase 6 (CI/VM)。

## 残作業 (未完了)

| # | 項目 | 難度 | 状態 |
|---|---|---|---|
| 1 | explicit-sync | 高 | 未着手 (linux-dmabuf v4 feedback は完了) |
| 2 | マルチ出力 / DRMバックエンド実機 | 高 | 一部 (`--features drm` でマルチ出力＋udevイベント/2秒ポーリングの挿抜追従、HWカーソル、wlr-output-management の読み出し＋apply/test＋apply後/hotplug時のmanager通知、opt-inのDRM hardware mode切替。出力別オーバーレイ (`Nexus.setOverlayFor`) も実装済み。基本的な2画面描画とuser実施のprotocol/page-flipチェックまで確認済み。残: physical connector hotplug、実機monitorのmode切替、physical output disable、実monitor transform変更、direct scanout) |
| 3 | `main.rs` 分割 / `NexusState` サブステート化 | 高 | ほぼ完了 (stats/windows/caches/protocols/render要素/cli/pointer/handlers 群/`NexusState`メソッド を抽出。残: struct定義と global 初期化) |
| 4 | touch / pointer-gestures | 中 | 一部 (winit touch転送＋疑似ジェスチャAPI。実ジェスチャはDRM後) |
| 5 | 入力バインド拡張 (任意JSアクション / 条件 / ジェスチャ) | 中 | 一部 (`when` 条件＋疑似ジェスチャAPI。実ジェスチャはDRM後) |
| 6 | 出力ごとの状態へ分割 (マルチ出力/DRMの前提) | 高 | 一部 (フォーカス出力・出力別グリッド・出力別オーバーレイ描画状態。DRM実機はブロック) |
| 7 | frame pacing / GPUテキスト / 部分再描画 | 高 | 一部 (frame pacing＋DRM部分再描画＋DPMS＋HWカーソル＋dmabuf feedback。GPUテキスト・occlusion短絡・direct scanoutは未着手) |
| 8 | アクセシビリティ | 高 | 未着手 (フラクショナルスケールは完了) |
| 9 | `close(id)` / spawnオプション / `hiddenBy` / `window-moved` | 低 | 一部 |

## 開発ロードマップ (実機DRM → daily driver)

> この節はフェーズ別の進捗記録です。**優先順位・依存関係・wave 別の進行順**は
> [ロードマップ (統合版)](../../docs/roadmap.md) を参照してください。

方針: winit を開発/CI、DRM を実機の主軸にする。JS/HTTP駆動アーキテクチャは
不変。各フェーズで `./scripts/check.sh` を緑に保つ。対象は AMD/Intel (Mesa) を
第一とし、単一出力を固めたうえでマルチ出力を追加した。

### フェーズ

| フェーズ | 状態 | 主眼 | 主な項目 | 完了条件 |
|---|---|---|---|---|
| **1. 単一出力DRM安定化** | 完了 | 実機の穴を潰す | pause/activateのbuffer再構成、XWayland/dmabuf/screencopy実機検証、seatd/logind差 | `scripts/drm-smoke.sh` と実機チェックリストが緑 |
| **2. バックエンド抽象化＋ループ統合** | 完了 | 重複解消・テスト土台 | winit/DRMの共通コアループ抽出、`Backend` trait、headlessバックエンド新設 | winit/DRM/headless が同一コアを共有、回帰なし |
| **3. 描画性能** | 大部分完了 (DPMS・部分再描画・HWカーソル・dmabuf feedback) | 体感品質 | 部分再描画、HWカーソル(DRM)、direct scanout、explicit-sync、GPUテキスト | アイドル低負荷・スクロール滑らか |
| **4. マルチ出力/ホットプラグ** | 一部 | daily driverの必須要件 | 複数connector/CRTC同時駆動、udevイベント＋2秒ポーリングで挿抜追従、`NEXUS_OUTPUT`、`wlr-output-management-v1` (読み出し＋apply/test＋apply後/hotplug時のmanager通知、opt-inのDRM hardware mode切替・physical output disable・monitor transform変更)。出力別オーバーレイ (`Nexus.setOverlayFor`) も実装。基本的な2画面描画とuser実施のprotocol/page-flipチェックは完了。残: physical connector hotplug | 抜き差し・2画面が安定 |
| **5. セッション/運用** | 概ね完了 | 実運用 | NixOS module (`programs.nexus`)・flake app/package・自動再起動・CLI。残: DRM lease、`wp-security-context` | display-manager から起動可 |
| **6. 自動テスト/リリース** | 一部 (baseline: default unit 523 / DRM feature込みunit 542 / 実compositor・実ピクセルE2E 467項目 / 実DRM session-lock screencopy 1項目、flake app/package あり。default/DRM unitとfull E2Eはpassed / 0 failed、default/DRM release buildも確認済み) | 回帰防止・配布 | NixOS VMテスト (virtio-gpu) でDRM起動+ブリッジ+screencopy、CIでvkms、ファズ | CI/nightly でDRMスモークが緑 |

> 現況 (2026-11-28): Phase 1・2 完了。Phase 3 は DPMS・部分再描画・
> HWカーソル・linux-dmabuf v4 feedback を実機 (i915) 確認済み。Phase 4 は
> マルチ出力＋udevホットプラグまで。基本的な2画面描画とuser実施の
> protocol/page-flipチェックは完了しましたが、physical connector hotplug
> は未検証です。実機monitorのmode切替 (D-1)、physical output disable (D-2)、
> 実monitor transform変更 (D-3) は,opt-in付きで実機 (2画面 DRM) の客観計測と
> 目視確認まで完了しています。
> Phase 5 は `programs.nexus` モジュール・
> flake package/app・自動再起動・CLI を実装。`wlr-output-management-v1` は
> configuration状態機械、test/apply、apply後のmanager通知、opt-inのDRM hardware
> mode切替まで実装。
> 残る大物は direct scanout (要素ベース合成への移行)、explicit-sync、
> Phase 6 のDRM自動テスト。詳細は「総合レビューと改善計画 (2026-10)」。

### 「日常使いできる」の達成基準

- [x] ターミナル/エディタ/X11アプリが動く (実機i915で確認)
- [~] ネット・クリップボード・スクショ (screencopy→grim) は動く。音は対象外、
  画面共有は portal/xdg-desktop-portal 未対応
- [~] 蓋を閉じてスリープ→復帰は logind＋libseat で追従 (inhibitor は無し)
- [~] 外部モニタの挿抜は udev＋ポーリングで追従。基本的な2画面同時駆動とsession-lock/pointer-constraints/page-flip timingのuser実施チェックは完了。output-managementのsoftware lifecycleは自動/headless regressionの対象ですが、physical connector hotplugは未検証。実機monitorのmode切替 (D-1)・physical output disable (D-2)・実monitor transform変更 (D-3) は,opt-in付きで実機客観計測と目視確認まで完了。session-lock secure recovery (D-4) も自動検証 (unit＋headless E2E)、実機客観計測 (`scripts/device-verify/session-lock-recovery-check.sh` の判定6項目すべてPASS)、実機 objective の token 入力自動検証 (`scripts/device-verify/session-lock-recovery-vk-check.sh` の全項目PASS)、および **実機の目視確認 (recovery UI描画・token入力・unlock復帰) まで完了** (2026-12-12)。目視確認は `nix develop --command bash scripts/device-verify/session-lock-recovery-manual.sh` の1コマンドで3ステップ (lock→owner死亡→引き継ぎ→token入力) が自動進行し、操作は「実キーボードで token を打って Enter」だけ (2026-12-12 に実施し A/B/C 3点すべて PASS)
- [~] 2〜3時間の電池/ファンは部分再描画・DPMS・HWカーソルで改善 (連続計測は未)
- [x] クラッシュ時は `programs.nexus` の `Restart=always` で自動再起動
- [x] `programs.nexus.enable = true;` のように入れて更新できる (再現性)

### Phase 2: バックエンド抽象化＋ループ統合 (土台)

| 項目 | 何を実装するか | どう変わるか | 安定性への効果 |
|---|---|---|---|
| 共通コアループ抽出 | winit/DRMで重複したループを1つに | 挙動が両者で一致 | 片方だけ壊れる事故を防ぐ |
| `Backend` trait | 画面の出し方を差し替え可能に | 将来の新バックエンドが楽 | 変更の影響範囲を限定 |
| headlessバックエンド | 画面なしで起動するモード | CI/VMテストで自動検証可能 | 回帰を自動で検出 |

> 進捗: winit/DRM/headless の3バックエンドが `backend::Backend` trait を実装し、
> フレームペーシング・アイドル判定・描画エラー時のバックオフ・セッション保存を
> 含む毎周処理を `backend::run_loop` に一本化。バックエンド固有の「入力取り込み」と
> 「1フレーム描画」だけが trait 側に残る。headless (`NEXUS_BACKEND=headless`) は
> 仮想出力のみで描画せず、`scripts/headless-smoke.sh` をCIで実行する。

### Phase 3: 描画性能 (体感・省電力)

| 項目 | 何を実装するか | どう変わるか | 安定性への効果 |
|---|---|---|---|
| damage追跡→部分再描画 | 変わった矩形だけ描く | スクロールが滑らか、ファンが静か、電池が持つ | 発熱・電力問題を根本から軽減 |
| アイドル時スキップ/DPMS | 変化が無ければ描かない・画面を消す | 待機時の消費が激減 | バッテリー駆動時間が伸びる |
| HWカーソル | カーソルをGPUプレーンで描く | カーソルが軽い・遅延が減る | ちらつき/取りこぼしを減らす |
| direct scanout | 全画面アプリを合成せず直送 | 動画/ゲームが滑らか・低遅延 | 全画面時の負荷を削減 |
| explicit-sync / dmabuf feedback | GPU同期とバッファ形式を正確に取決め | カクつき/tearingが減る | ドライバ差の不具合を回避 |
| GPUテキスト | 文字描画をGPUで | 端末/UIの文字が軽く大量表示でも滑らか | CPU負荷を削減 |

> 進捗: 変化が無いフレームのスキップ、DRM の DPMS 消灯/入力復帰
> (`NEXUS_DPMS_TIMEOUT`、実入力/疑似入力ベース)、クライアント内容 (commit) の
> サーフェス単位部分再描画、linux-dmabuf v4 feedback (DRM、レンダーノードと
> 対応フォーマットを広告。失敗時はv3へフォールバック) を実装。
>
> DRM経路は `DrmCompositor` へ移行し、**HWカーソルプレーン** を実装
> (名前付きカーソルはメモリ裏付け要素、クライアントshmカーソルも対応。
> 実機i915でカーソル面割当を確認)。direct scanout は未対応: シーンを
> オフスクリーンテクスチャへ事前合成する構成のため、クライアントdmabufの
> 直接scanoutには要素単位の合成 (グリッド/オーバーレイ/Marksの要素化) が
> 追加で必要。explicit-sync・GPUテキストも未着手。

### Phase 4: マルチ出力/ホットプラグ (必須要件)

| 項目 | 何を実装するか | どう変わるか | 安定性への効果 |
|---|---|---|---|
| 複数出力構造 | `Vec<DrmOutput>` でconnector/CRTC/サーフェスを保持 | 2画面が使える | 出力まわりの作り直しを一度で済ませる |
| 挿抜追従 | udevイベント＋2秒間隔の再走査で出力を増減 | HDMI/USB-Cモニタを挿すだけで認識 | 抜き差しでクラッシュしない |
| 出力別 layout/overlay | 画面ごとに配置・UIを分ける | ノート+外部モニタが自然に使える | 出力ごとの破綻を防ぐ |
| `wlr-output-management-v1` | `wlr-randr` 等から解像度/配置/回転を変更 | GUIツールで画面設定 | 設定変更で壊れない |
| `NEXUS_OUTPUT` | 環境変数で使用出力を指定 | テスト/特殊構成が楽 | 誤爆を防ぐ |

> 進捗: DRMを `Vec<DrmOutput>` 構造へ移行し、接続済みconnectorをすべて左から右へ
> 並べて同時描画する。udevのDRMイベントで即時再走査し、2秒ポーリングを保険として
> 残す。`NEXUS_OUTPUT` で名前/コネクタid/接続順indexにより出力を絞れる。
> `wlr-output-management-v1` は全headをちょうど一度ずつ設定するconfiguration
> 状態機械、test/apply、apply後とhotplug時のbound manager通知まで実装
> (DRM実モード切替はopt-inで実装済み、physical disableもopt-inで実装済み、
> monitor transform変更もopt-inで実装済み)。
> 出力別オーバーレイ
> (`Nexus.setOverlayFor`) は実装済み。基本的な2画面描画とuser実施の
> protocol/page-flipチェックはPASS。実機monitorのmode切替 (D-1)・
> physical output disable (D-2)・hardware transform変更 (D-3) は,opt-in付きで
> 実機客観計測と目視確認まで完了済みで、physical hotplug実操作のみ未検証です
> (手順は
> [2画面 実機検証チェックリスト](../../docs/two-screen-check.md))。

### Phase 5: 運用・セッション (実運用)

| 項目 | 何を実装するか | どう変わるか | 安定性への効果 |
|---|---|---|---|
| NixOS module | `programs.nexus` を提供 | `configuration.nix` 数行で導入/更新 | 手作業ミスと再現性問題を解消 |
| flake `app`/`package` | `nix run` / `nix build` と overlay | インストール/起動が簡単 | 配布と更新が安全 |
| 自動再起動 | クラッシュ時にsystemdで復帰 (`Restart=always`) | 固まっても自動で戻る | 可用性が大きく向上 |
| suspend/lid/DPMS | logind＋libseat の pause/activate に追従。lidはlogind設定 | ノートPCとして普通に使える | 復帰不能の回避 |
| CLI | `--config`/`--backend`/`--scale` 等 | 起動方法を柔軟に | 設定ミスの切分けが容易 |
| DRM lease / security-context | 特殊用途 (VR等) / サンドボックス | 高度な用途に対応 | 優先度は低め |

> 進捗: `programs.nexus` モジュール (tty1 systemdサービス＋`Restart=always`＋PAM
> ログインセッション、`autoStart=false` で display-manager からも起動可)、
> flake の `packages`/`apps`/`overlays`/`nixosModules`、CLI を実装。suspend/蓋は
> logind がセッションを pause → libseat 経由で追従する。DRM lease と
> `wp-security-context` は未着手。

### Phase 6: 自動テスト/リリース (回帰防止)

| 項目 | 何を実装するか | どう変わるか | 安定性への効果 |
|---|---|---|---|
| NixOS VMテスト (virtio-gpu) | 仮想GPUでDRM起動〜描画を自動検証 | 変更ごとに壊れていないか確認 | 手元で気付かない回帰を防ぐ |
| CIヘッドレススモーク (vkms) | `scripts/drm-smoke.sh` をCIで実行 | マージ前にDRM経路を検証 | 実機に行く前に落とせる |
| 実機チェックリストのスクリプト化 | `scripts/report-spec.sh` を拡張 | 機種ごとの結果を記録 | 環境差の切り分けが速い |
| fuzz/ドキュメント | 入力パーサ/設定の堅牢化 | 異常入力で落ちにくい | 攻撃・破損への耐性 |

### マイルストーン (目安)

- **短期 (まず動くもの)**: 完了 (Phase 1: XWayland/dmabuf/screencopyを実機確認)。
- **中期 (毎日使える)**: ほぼ完了 (Phase 3: 部分再描画・DPMS・HWカーソル・dmabuf feedback)。
- **中期 (環境が広がる)**: ほぼ完了 (Phase 4: マルチ出力・udevホットプラグ。基本的な2画面描画とuser実施のprotocol/page-flipチェックまで完了。physical hotplug/mode/transform変更は残)。
- **長期 (安心して使える)**: 概ね完了 (Phase 5: `programs.nexus`・自動再起動・CLI・suspend追従)。残は Phase 6 のCI/VMテスト。

設計は引き続き「JS/HTTP駆動・Compositorは最小」を維持する。

### 実機ブリングアップ runbook (Phase 1)

1. 健全性: 対象機で `weston --backend=drm-backend.so` 等の既知DRMコンポジタが動くか確認。
2. 依存: libdrm/libgbm/libEGL/libGLESv2/libinput/libudev/seatd。ユーザーは `video` グループ。
3. `XDG_RUNTIME_DIR` を設定し、TTYで `NEXUS_BACKEND=drm RUST_LOG=info` 起動。
4. 別TTY/SSHから `curl` (トークン: `$XDG_RUNTIME_DIR/nexus-bridge-token`) で観測・駆動。
5. 目視: 画面/カーソル/foot/XWayland/alacritty、VT切替復帰、終了で元の表示へ復帰。
6. 記録: `dmesg`/`journalctl -b`/GPUドライバ/ログ。失敗はバグ一覧化。
7. 復旧: SSH常時確保。別VT→`systemctl restart display-manager`。最終手段はSysRq。

### 開発用APIの位置づけ

- `POST /api/eval` はトークン必須かつ、ビルド種別に関わらず
  `NEXUS_ALLOW_EVAL=1` が無い限り無効 (開発時のみ有効化する)。
- 設定ファイルは既定で監視する。無効化は `NEXUS_CONFIG_WATCH=0`。
- 変更系APIは受付後に `appliedSeq` が増える。自動化は `/api/state` の
  `appliedSeq` を待つことで、固定sleepなしに適用完了を判定できる
  (設定ホットリロード完了時も増える)。

## 現時点では不要

- 3D/美麗エフェクト (blur等): CPU raster がボトルネックのため damage が先。
  ブラー/影のGPU描画は「表現力の拡張計画」Phase E で再検討する
- Rustプラグイン機構: JSで十分
- 汎用WMの完全再現: niri/Swayと競わず、JS駆動＋空間認知 (Atlas) に特化
