# 内蔵オーバーレイの IME / テキスト入力 — スコープ判断

対象: 内蔵HTMLオーバーレイ (Blitz) 上の `<input>` / `<textarea>` への入力。
クライアントアプリ (GTK/Qt等) のIMEは既存の text-input-v3 + input-method-v2
経路 (`src/ime.rs`) でそのまま機能しており、本書の対象外。

## 結論 (スコープ)

入力方式が性質の異なる2段階に分かれるため、**Tier 1 / Tier 2** に分割する。

| | Tier 1: 直接キーボード入力 | Tier 2: 外部IME (変換) |
|---|---|---|
| 内容 | Latin文字と編集キー (矢印/Backspace/Home/End/Tab/Enter 等) | fcitx5/ibus による日本語等の変換入力 |
| 対象文字 | ASCII/ラテン | 任意 (IME依存) |
| 状態 | **実装済み** | **実装済み・実機検証済み** (fcitx5 + mozc) |
| 依存 | なし | `wayland-client` (in-process text-input client) + `zwp_virtual_keyboard_manager_v1` |

理由: Tier 1 は Blitz が持つ編集モデル (`TextInputData`) へキーを渡すだけで完結し、
自己完結・テスト可能でした。Tier 2 は smithay のプロトコル配線の制約により、
オーバーレイを「本物の text-input-v3 クライアント」にしないと変換結果を
受け取れないため、in-process clientで実装しています。Tier 1 は Tier 2 の土台
(フォーカス判定・キー配送・描画) でもあります。

## Tier 1: 直接キーボード入力 (実装済み)

- 使い方: `<input data-misty="query">` を置く。クリックでフォーカスし、
  以降のキーはオーバーレイへ配送される (下のウィンドウへは流れない)。
- 実装:
  - `UiEngine::wants_keyboard()` … **registry全体でglobal focusを持つsceneの、
    focusedかつenabledな `<input>`/`<textarea>` だけ**がキーを要求する。
  - `UiEngine::handle_key(&UiKey)` … `BlitzKeyEvent` に翻訳し
    `Document::handle_ui_event(UiEvent::KeyDown)` へ渡す。
  - `src/input.rs` … キーボード転送 (`keyboard.input`) のフィルタで、
    オーバーレイがテキスト入力を要求していれば `FilterResult::Intercept` して
    クライアントへ流さない。keysym は `ui_key_from_keysym()` で `UiKey` 化
    (修飾付きショートカットは修飾前のラテン文字を採用)。
- focus lifecycle:
  - DOM/editor stateはscene-localですが、keyboard/IME recipientはregistry全体で
    **一つだけ**です。別sceneへfocusを移すと旧sceneの値は保持されますが、
    blurred sceneはキーやIME deliveryのrecipientにはなりません。
  - focused inputをDOM mutationで削除・置換した場合や、focused inputへ
    `disabled` を追加した場合は、global focusを解除し、IME targetを無効化し、
    変換中のcompositionも破棄します。
- 制限:
  - Latinate のみ (IME無し)。日本語等の変換入力は不可。
  - IME候補ウィンドウは出ない (Tier 2)。
  - `data-misty` は **入力要素自身** に付ける (祖先に付けるとフォーカスが
    その祖先になり `wants_keyboard` が false になる)。

## Tier 2: 外部IME連携 (実装済み)

### 制約 (調査結果)

smithay 0.7 の input-method-v2 実装は、IMEの `commit_string` /
`set_preedit_string` / `delete_surrounding_text` を **フォーカス中の
text-input-v3 プロトコルリソースへ直接転送** する:

- `ZwpInputMethodV2::CommitString` 等は `TextInputHandle::with_active_text_input`
  で `ZwpTextInputV3` リソースへ `commit_string()` するだけ
  (`wayland/input_method/input_method_handle.rs`)。
- コンポジタが実装する `InputMethodHandler` は **popup のみ** のフックで、
  commit/preedit は観測できない。
- `TextInputHandle` は実クライアントの `ZwpTextInputV3` リソースと `WlSurface`
  に対してのみ動作し、コンポジタ内部の仮想 text-input を登録するAPIは無い。

したがってupstreamの単純なfocus routingだけでは「IMEの変換結果」を取得できず、
破棄されます。Mistyは下記のin-process text-input-v3 clientでこれを回避します。

### 採用方式: プロセス内 text-input-v3 クライアント

`src/ime_overlay.rs` に実装済みです。Compositorがsocketpairで自分自身の
Displayへ接続し、`wayland-client`で `zwp_text_input_manager_v3` をbindする
in-process client (「ダミー」surfaceも内部clientが所有) を使います。

- 起動時に `MistyState::new` がsocketpairを作り、片端を
  `DisplayHandle::insert_client`で自分自身へ接続、もう片端を
  `wayland_client::Connection::from_socket`でclient化します。
- `wl_registry` → `wl_compositor` / `wl_seat` /
  `zwp_text_input_manager_v3`をbindし、dummy `wl_surface`と
  `zwp_text_input_v3`を作ります。
- メインループ (`backend.rs::run_loop`) が毎周 `ImeOverlay::pump()` を
  非ブロッキング (poll(0) + `dispatch_pending`) で呼び、
  `commit_string` / `preedit_string` / `delete_surrounding_text` を
  `UiImeEvent`として扱い、受信時のtargetを付けて配送します。
- `MistyState::sync_overlay_ime()` が、現在のglobal focusから
  `(sceneId, generation)` targetを派生します。server-side text-input focusを
  internal clientへ切り替えた後、clientが実際の`enter`を受けた時にだけ
  `enable` + `set_cursor_rectangle` + `commit`を送ります。IME (fcitx5等) が
  変換結果を返します。
- overlay IMEを無効化する時は、keyboard focusを持つapplication surfaceへ
  text-input focusを戻します。keyboard focusそのものはinternal overlayへ
  移さず、text-input routingだけを切り替えます。

### focus targetとtransaction fencing

- IME targetは`sceneId`だけで識別しません。同一scene内で別のinputへfocusを
  移した場合も古いeventを誤って新しいinputへ適用しないよう、
  `(sceneId, generation)`の組で表します。`generation`はfocused DOM要素が
  変わるたびに更新されます。
- 受信eventは「受信時点のtarget」を保持します。配送時には現在targetを
  再付記せず、focus切替後に届いた古いeventも元のtargetのままdropします。
- clientが発行したcommit request serialをtarget epochへ記録し、`done`の
  serialが既知なら、そのepochのtargetとpayload受信targetを照合します。
  既知epochのtargetが現在targetと異なるtransactionだけを、古いfocus
  sessionの残骸としてdropします。
- text-input-v3仕様どおり、`done.serial=0`または履歴外のunknown serialでも
  受信済みpayloadは通常の順序で評価・適用します。serial mismatchは
  text-input objectのcurrent state更新だけを保留する意味であり、commit
  payloadのdrop根拠ではありません。
- target切替後の既知epochの空`done`も新しいfocus sessionの境界として記録します。
  そのsession内のserial 0/unknown payloadは新targetへ適用できます。
- payloadのtargetは受信時に固定し、配送時に現在targetで再taggingしません。
  receipt targetが現在のglobal focus targetでなくなった場合もdropします。
- text-input-v3の確定順は「旧preedit clear → surrounding text削除 →
  commit → 新しいpreedit」です。commitだけで旧preeditを残しません。

### server-side text-input focusのordered protocol transition

同梱Smithayのlocal patchで、text-input focusの切替をatomicではなく順序付き
protocol transitionとして実行します。旧clientから新clientへ移る順序は次の通りです。

1. 旧text-input focusがあり接続中のIMEがあればdeactivateする。
2. `enter`を受けた全text-input objectへ`leave`を送り、active text-input objectを
   clearしてpending/queued requestを破棄する。
3. server-side text-input focusを新しいsurfaceへ設定し、focus generationを進める。
4. 接続中のIMEがあれば新しいfocusのclientへ`enter`を送る。

`TextInputSeat::set_text_input_focus_with_enter_leave()`は同一seatのtext-input/
input-method handleだけを取得するため、別seatのhandleを混在させません。surface
identityだけでなくfocus generationでsessionを追跡するため、同じsurfaceへの
再focusも別sessionとして扱います。callbackからの再入ではtransitionを重複実行
しません。

internal clientは`enter`受信後にだけ`enable`するため、server focusと
clientのenabled stateが分離しません。`set_keyboard_focus_override()`は通常の
keyboard-focus pathだけを停止し、明示的なtext-input focus transitionは順序付き
で実行します。このordered transitionはkeyboard focusとは独立しており、
application surfaceのkeyboard focusを維持したままinternal overlay clientへ
text-inputだけをrouteできます。

### cleanup semantics

- focus移動時はtargetの`generation`を更新する前に旧editorのcompositionをclearします。
- target変更は旧targetをdisableし、partial/queued transaction、composition、
  cursor/surrounding cacheを破棄してから新targetをenableします。
- focused inputの削除・置換、`disabled`属性追加はglobal focusを解除し、
  server/clientのtext-input recipientも無効化します。overlay source/viewportの
  document差し替えでは、そのsceneがglobal focus所持中なら同様に解除します。
  global focus所持中のoutputをunplugした場合もglobal focusを解除します。
- `Misty.configure({overlay:false})`は全sceneのDOM focusを解除し、overlay IMEを
  disableしてtransactionを破棄し、animation bookkeepingも停止します。
  `overlay:true`へ戻してもfocusは自動復元されません。

### fcitx5 / 実IME の初期化 (`zwp_virtual_keyboard_manager_v1`)

fcitx5 は `zwp_input_method_manager_v2` だけでは input method を生成せず、
`zwp_virtual_keyboard_manager_v1` も広告されていないと初期化を中止する
(fcitx5 issue #260)。そのため `MistyState::new` では
`InputMethodManagerState` と `VirtualKeyboardManagerState` の両方を
`ime_global_filter` 付きで初期化する (`delegate_virtual_keyboard_manager!` も必要)。
この2つのglobalは、許可された実行fileのclientにだけ広告される。

許可されたfcitx5が `get_input_method` を呼び、フォーカス時に `activate` →
キーボード grab → 変換結果が `commit_string`/`preedit_string` で届く。
実機 (fcitx5 5.1.23 + mozc) で「にほんご」→ 変換 → `Commit("日本語")` を確認済み。

注意 (セキュリティ): これらのグローバルを任意クライアントへ広告すると、
input-method の keyboard grab による**キー入力の傍受**や virtual-keyboard に
よる**任意キー注入**を許してしまう。そのため実行fileの許可リストで制限する。

- 既定: `fcitx5,fcitx,ibus-daemon,ibus` をPATHから解決して許可。
- 変更: 環境変数 `MISTY_IME_CLIENTS` (カンマ区切り)。項目はPATH検索名または
  絶対path。空文字で全拒否。
- 起動時に各項目をcanonical path + device/inode + size/mode/owner/ctimeの
  metadata stampへ固定する。各項目は独立して解決され、1項目の失敗で他を
  無効化しない。global bind時はSO_PEERCREDのPIDから `/proc/<pid>/exe` を取り、
  許可項目と全項目を照合する。basenameだけの比較や相対pathは拒否する。
- global bind前に別binaryへ`exec`すると新binaryのidentityで判定される。
  一方、bind後に`exec`しても、その接続が既に得た権限は維持される。
  接続済みWayland fdを他processへ委譲した場合も、同一connectionの権限が委譲先へ
  移るため、allowlistは委譲先を個別に再判定できない。
- `LD_PRELOAD` やcompositor起動前のsame-userによる実行file改変は、この
  pathname/device/inode方式では判別できない。allowlistは起動時snapshotであり、
  非改変性・コード完全性を証明する境界ではない。

確実に分離したいIMEは絶対pathで指定し、許可processがWayland接続を委譲しない
運用とする。より強い境界が必要なら、compositorが起動するhelperが
inherited fd/tokenを引き継ぐ方式を検討する。

#### NixOS の C ラッパー (makeCWrapper) に注意

`MISTY_IME_CLIENTS` に指定するpathは、**実際に Wayland へ接続する process の
`/proc/<pid>/exe`** と一致する必要があります。Nix の `fcitx5-with-addons` の
`bin/fcitx5` は `makeCWrapper` で作られた **C ラッパー**で、実行時に
`FCITX_ADDON_DIRS` を設定してから別packageの実体binaryを `exec` します。
このとき:

- allowlist に指定したpath (ラッパー) と
- 接続processの `/proc/<pid>/exe` (ラッパーが exec した実体)

が別物になり、device/inode が一致しません。結果として
`ime global denied for client pid=...` となり、**日本語入力が一切できなく
なります** (キーだけがそのまま client へ届く)。

実体binaryのpathを指定してください。NixOS の fcitx5-with-addons の例:

```sh
# ラッパー (mozc addon を有効にするため起動に使う)
FCITX_WRAPPER=/nix/store/<hash>-fcitx5-with-addons-<ver>/bin/fcitx5
# 実体 (allowlist に指定する。ラッパーが exec する先)
readlink -f "$FCITX_WRAPPER/../.fcitx5-wrapped"
# -> /nix/store/<hash>-fcitx5-<ver>/bin/fcitx5
MISTY_IME_CLIENTS="$(readlink -f "$FCITX_WRAPPER/../.fcitx5-wrapped")"
```

判別方法: compositor 起動後に
`readlink -f /proc/$(pgrep -f 'fcitx5' | head -1)/exe` と同じ path を
`MISTY_IME_CLIENTS` に指定します。

#### 起動順

IME は compositor が global を広告し終えた後に接続させます。同時に起動すると
identity 判定が `exec` 途中の process を参照し、誤って deny されます
(`ime global denied`)。compositor の bridge が応答してから IME を
起動し、ログに `ime global denied for client pid=<ime の pid>` が無いことを
確認してください。残っていれば IME だけを再起動します。

実機の起動例 (`/home/luke/run-misty-release-e1b.sh` 相当):

```sh
# 1) compositor を起動 (許可リストを省略しない)
MISTY_IME_CLIENTS="$FCITX_REAL" \
MISTY_SESSION_LOCK_CLIENTS="$PWD/target/debug/examples/fake-session-lock" \
  ./target/release/misty-compositor &

# 2) bridge が応答するのを待ってから IME を起動
WAYLAND_DISPLAY=wayland-misty-0 "$FCITX_WRAPPER" -D --replace &

# 3) 確認: denied が無いこと
grep "ime global denied" /tmp/misty-device-compositor.log
```

`MISTY_SESSION_LOCK_CLIENTS` を省略すると session-lock global が
fail-closed で全面無効化されます (IME とは独立した許可リスト)。

### virtual-keyboard のキー配送

`zwp_virtual_keyboard_v1.key` は Linux evdev keycode (Aなら30) を渡します。
同梱Smithayのvirtual-keyboard handlerは、keymap stateを更新したうえで
XKB keycode (`evdev + 8`)、解決済みkeysym、modifier state、press/releaseを
`SeatHandler::handle_virtual_keyboard_key`へ渡します。既存hookはdefault method
なので、既存Smithay利用者は変更なしで利用できます。

さらに、protocolのtimestampを返す
`SeatHandler::handle_virtual_keyboard_key_with_timestamp`をdefault methodとして
追加しています。timestamp付きhookのdefault実装は既存hookへ委譲するため、
既存実装のsource compatibilityと「既存hookが引き続きイベントを受け取る」
というbehaviourを維持します。Mistyはtimestamp付きhookを実装します。

Mistyのroutingは次のcontractです。

- route stateはraw evdev keycodeごとに、**進行中のlogical input** (press済み・
  release未) の配送先 (focused scene / application fallback) と、その
  protocol timestampを保持します。
- logical inputの境界は **press/releaseの対** で判定します。protocol timestamp
  だけでは「1入力」と「auto-repeat」を区別できないためです。
- 進行中のlogical inputと同じraw keycode・同じtimestampのpressは重複として
  抑制します。
- release到来でlogical inputを閉じます。次のpressは新しいlogical input
  (auto-repeat) として扱い、scene/applicationへ配送します。
- 対応するpressが無いrelease (IMEがkeyを消費した経路のrepeat release等) は
  applicationへ漏らしません。
- focused sceneがpressを消費していたcaseでは、対応するreleaseもapplicationへ
  漏らしません。application fallbackでは、releaseを1回だけ配送し、
  その後の余分なreleaseも抑制します。
- focused sceneのtext inputがvirtual pressを受け付けた場合、そのpressは
  application `wl_keyboard`へ配送しません。scene focusが外れた後や、
  focused sceneがpressを処理しなかった場合にも、論理入力のpress/releaseは
  通常のapplication keyboard focusへ各1回だけfallbackします。
- hookの戻り値が`false`なら、Smithayは通常のapplication `wl_keyboard`配送へ
  進みます。Mistyはこのfallbackとsceneの排他routeを両立します。
- input-methodのkeyboard grabが受け取ったphysical keyをvirtual keyboardへ
  返す経路は、keyboard grabへ同じkeyを再入力しません。virtual keyは別の
  resourceとして扱います。
- keymapとmodifierはphysical keyboardと同じ解決順で更新するため、Shift等の
  modifier付きvirtual keyも解決済みkeysymとしてsceneへ渡されます。

#### scene focusとapplication keyboard focusの分離

fallback先を保つため、sceneのinputにfocusっている間もapplication surfaceの
keyboard focusは保持します。scene focusはglobal keyboard/IME focusであり、
applicationの`wl_keyboard` focusとは別軸です。

- sceneの`data-misty`要素 (interactive要素) へのpointer clickはdesktopの背景
  clickではありません。`blurOnBackgroundClick`が有効でもapplication windowを
  blurしないので、fallback先のkeyboard focusが残ります。
- 実機の2画面構成では、windowが存在しない出力のoverlay clickがbackground
  clickになるため、この区別が重要です。
- scene focusの解除はoverlay source差替で行います。background clickで解除すると
  application windowまでblurされ、fallback先が消えます。

#### Fcitx 5.1.23のauto-repeat根拠

fcitx5 5.1.23の`src/frontend/waylandim/waylandimserverv2.cpp`では、physical
key pressのcallbackで`repeatTime_ = time`を保存します。auto-repeat時の
`repeat()`は、元のphysical press時刻である`repeatTime_`を使って、virtual
keyboardへrelease → pressの対を送ります。physical keyの最終releaseは、その
release eventの時刻を使います。

このため、release/pressの対は同じraw keycode・同じtimestampで届きます。
**timestampが同じpressを1入力へ正規化するとauto-repeatが失われます。**
そこでlogical inputの境界はpress/releaseの対で判定します。

- 1入力 (通常tap): `press(t)` → `release(t')`。
- auto-repeat: 最初の `press(t)` の後、repeat tick毎に `release(t)` →
  `press(t)`。repeat tickは同じphysical pressのtimestamp `t`を使い回します。
- IMEがkeyを消費した経路 (日本語preedit中): virtual keyboardへは
  `release(t)` だけを送り、pressは送りません。

このcontractでは、repeat tickの`release(t)`でlogical inputを閉じ、直後の
`press(t)`を新しいlogical input (auto-repeat) としてsceneへ渡します。よって
長押し1回で複数文字が入り、releaseがapplication listenerへ漏れません。
消費経路のreleaseのみが孤立したreleaseなので、applicationへは漏らしません。

#### 実機IME検証はrelease buildで行う

debug buildのCPU scene renderは遅く、入力遅延がIMEの内部auto-repeatを
発火させます。実測 (1920x1080、Blitz CPU render) は次の通りです。

| build | scene render | content signature |
|---|---|---|
| debug | 110-144 ms | 17.6-22.4 ms |
| release | 0.6-16.6 ms | 6.87-6.88 ms |

2出力分の周回がdebugでは約300msに達し、physical keyのreleaseがfcitx5へ
約616ms遅延しました。fcitx5のauto-repeat設定 (delay 200ms / rate 25ms) より
遅いので、IME内部でrepeatが11回発火し、preedit「あ」が13文字commitされました。
debug buildで「1入力が複数文字になる」「auto-repeatが効かない」と判定された
症状の主因は、routingの重複判定ではなくこの入力遅延です。

そのため:

- 実機のIME/auto-repeat視認確認は **release build** を使います
  (`cargo build --locked --release --features drm`)。
- 自動回帰 (unit/E2E) はdebug buildのままで構いません。E2Eは入力遅延に
  依存しない deterministicなsynthetic inputとvirtual-keyboard sequenceを
  使います。
- release buildでも CPU scene renderのコストは残るので、検証panelは
  1920x1080のstatic HTMLに固定します。
- 実機 (release build) での自動検証スクリプトは `scripts/ime-verify.sh` です。
  English 1入力=1文字、長押し=複数文字、Japanese 1入力=1文字を合成キーで
  判定します。詳細は [`two-screen-check.md`](two-screen-check.md)の
  「実機IMEの自動検証」を参照してください。

### カーソル位置と候補ウィンドウ

- `UiEngine::caret_rect()` (Blitz実装) が、フォーカス中の入力欄の
  カーソル矩形を **transform前のsource-local CSS px** で返す。
  `document文字座標` + `content_box` + parleyの
  `cursor_geometry`/`scale` - `scroll_offset` から算出する。
- `overlay_rect_to_global()` がsource-local座標へoutput transformを適用し、
  focused outputのglobal originを加算してglobal logical座標へ変換する。
  90/270度回転では矩形幅高も交換する。pointer/DOM routingと同じ座標contractを
  使うため、候補windowはカーソル位置へ追従する。
- `ImeOverlay` が `set_cursor_rectangle` として送信し、
  `refresh_overlay_ime_cursor` が入力・変換のたびに再送する。
- 同じ矩形の再送は抑止する (`last_cursor`)。fcitx5 は `set_cursor_rectangle` を
  受けると preedit を再送出するため、無条件に再送すると 30ms 周期の
  preedit↔cursor ループになる。
- Winitのrenderer-only Y反転補正は Wayland output transformへ混ぜません。
  広告するoutput transformとpointer/DOM/IME routingのtransformを同一に保ちます。

### 外部IME候補windowのparent origin

外部IMEが `zwp_input_method_v2` 経由で作る候補window (`src/ime.rs`) は、
popupの相対locationへparent surfaceのglobal originを加算して配置します。
parent originのresolverは次のsurface種別を扱います。

- xdg toplevel root、およびそのxdg popup
- layer-shell root、およびそのpopup
- X11 windowへ関連付いたwl surface
- subsurfaceの親鎖 (rootまでの相対offsetを合成)

X11関連surfaceはwindowのSpace locationを基準にし、関連surface tree内の相対
offsetだけを加算します。global logical座標を求めた後、候補windowを含む各出力の
originへ変換して描画するため、2画面境界をまたぐ候補windowやlayer-shell popupも
monitor左上へ飛ばされません。
候補windowは挿入順を保持し、repositionでは順序を動かさず、dismiss後の再作成は
新しい前面要素として扱います。各候補のsurface tree内もbottom-to-topへ正規化します。
parent種別を判別できない場合は、protocol callbackが保持した親locationをfallbackへ
使います。

### 複雑スクリプト (CJK) の分節

`Cargo.toml` で `parley` の `complex-scripts` を有効化している。これにより
`parley_engine` が `WordSegmenter/LineSegmenter::new_dictionary` を使い、
ICU4X の同梱辞書 (`compiled_data`) で日本語・中国語の単語分割/改行を行う。
未設定だと `new_for_non_complex_scripts` になり
「No segmentation model for complex script」警告が出ていた。

### テスト

- `src/ime_overlay.rs` のunit testで、commit epochとreceipt/current targetの
  一致、既知epochのtarget不一致によるstale drop、`done.serial=0`とunknown
  serialでのpayload適用、既知epochの空`done`による新session確立、target変更時の
  partial/queued transaction破棄、commit前のpreedit clear、delete surroundingの
  順序を検証する。
- `src/ui/scene.rs` のunit testで、同一scene内のfocus世代変更、focus移動後の
  stale event drop、global focusRecipientの一意性を検証する。
- `src/ui/blitz.rs` のunit testで、focus loss、disabled input、composition clear、
  UTF-8 byte単位のdelete surroundingを検証する。
- `examples/fake-ime.rs`: 検証用の最小 IME (`zwp_input_method_v2` クライアント)。
  `activate`→`done` で確定文字列 (`FAKE_IME_COMMIT`、既定 `テスト`) を commit する。
  第2IMEの`unavailable`/inert grab isolationも検証します。virtual-keyboard modeでは
  input-method keyboard grab、runtime US keymap、English/Japanese mode、virtual
  press/release/commitも観測できます。`virtual-a-burst`はFcitx 5.1.23と同じ
  timestampのrelease/press burst、`virtual-a-multiple-release`は余分なrelease、
  `virtual-a-repeat`はtimestampが異なるrepeat press、
  `virtual-a-fcitx-repeat`はFcitx 5.1.23のauto-repeat実装
  (`press(t)` → `(release(t), press(t))` ×N → 最終release)、
  `virtual-a-ime-consumed`はpress無しのreleaseのみ (IME消費経路) を再現します。
- `examples/fake-keyboard-listener.rs`: XDG toplevelを作り、application
  `wl_keyboard`のenter/leaveとkey press/releaseを記録する回帰clientです。
- `examples/fake-text-input-lifecycle.rs`: 同一接続に2つのtext-input objectと
  2つのXDG toplevelを作る回帰clientです。全objectの`enter`/`leave`、leave後の
  pending surrounding text破棄、active object破棄後のreplacement遷移を観測します。
- `tests/e2e.sh` の "overlay IME" セクションが、オーバーレイの `<input>` を
  クリック → `fake-ime` が commit → compositor ログに
  `overlay IME apply: Commit(...)` が出ることを検証する (実IMEデーモン不要)。
- `tests/e2e.sh` の "text-input focus lifecycle" / "unavailable IME keyboard grab
  isolation" セクションが、server-side focus lifecycleと第2IMEのgrab isolationを
  検証します。
- `tests/e2e.sh` の "virtual keyboard routing" セクションが、English physical
  key、Shift modifier、Japanese commit/release、scene focus解除後のapplication
  fallbackを、external IMEの`surrounding_text`と`wl_keyboard`記録で検証します。
  logical input境界はpress/releaseの対なので、同一timestampのrelease/press対は
  1文字ずつ挿入し、releaseは漏らしません。Fcitx 5.1.23のauto-repeat
  (`virtual-a-fcitx-repeat`) はrepeat 1回につき1文字が入り、IME消費経路の
  孤立release (`virtual-a-ime-consumed`) はapplicationへ漏らしません。
  timestampが異なるrepeat pressは複数文字を維持し、余分なreleaseもapplicationへ
  漏らしません。focused sceneはvirtual keyを排他的に消費し、unfocused時は
  applicationへpress/releaseを各1回だけfallbackします。scene UI (interactive要素)
  のclickはbackground clickとしてwindowをblurせず、application keyboard focusを
  保持することも検証します。
- `tests/e2e.sh` の "UiScene (headless, 2 outputs)" セクションは、startup scene ID、
  scene-local DOM、global focus/IME切替、focused input削除・disable、overlay disable、
  hotplug/resize orderingを検証する。対象E2Eは **26 passed / 0 failed** を確認済み。
  2026-11-28のbaselineはdefault unit **308 passed / 0 failed**、DRM feature込みunit
  **324 passed / 0 failed**、full E2E **335 passed / 0 failed**です。
- `/api/input` の合成キーに `"forward": true` を付けると、実キーボードと
  同じ `KeyboardHandle::input` 経路へ流れる (`src/input.rs::synthetic_key`)。
  `"code"` は xkb/X keycode (evdev + 8)。これで fcitx5 を実キー無しで駆動できる。
  例: `{"type":"key","code":57,"pressed":true,"forward":true}` (n)。
  実fcitx5検証手順: 入力欄をクリック → (必要なら Ctrl+Space で mozc へ切替) →
  ローマ字を送る → space で変換 → enter で確定。ログの
  `overlay IME apply: Preedit/Commit` で確認する。

### 既知の制限

- virtual-keyboard key routingは、許可されたIME(globalのallowlist)だけが
  供給するkeyを対象とします。任意のclientによるkey injectionは未公開です。
- 対象グローバルはcanonical path + device/inode + metadataの許可リストで
  制限している (上記注意)。許可リストに無いIMEを使う場合は
  `MISTY_IME_CLIENTS` で絶対pathを指定する。
- 周辺テキスト (`set_surrounding_text`) はフォーカス中の入力値と
  カーソル/アンカー (バイト) を送る。変換中 (`composing`) は送らない。
